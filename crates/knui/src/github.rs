//! The pull requests and issues of a folder's repository. The user's own `gh` reads them, with its
//! login, on a thread of its own.

use std::ffi::OsStr;
use std::fmt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde::Deserialize;

use crate::programs;
use crate::reader::Reader;

/// How many seconds GitHub may take.
const PATIENCE: &str = "20";
const QUERY: &str = "
query($owner: String!, $name: String!, $branch: String!, $on_branch: Boolean!, $mine: String!) {
  viewer { login }
  mine: search(type: ISSUE, query: $mine, first: 50) { issueCount nodes { ...Issue } }
  repository(owner: $owner, name: $name) {
    nameWithOwner
    defaultBranchRef { name }
    branch: pullRequests(headRefName: $branch, first: 10, orderBy: {field: UPDATED_AT, direction: DESC})
      @include(if: $on_branch) { totalCount nodes { ...Pull } }
    pulls: pullRequests(states: [OPEN], first: 50, orderBy: {field: UPDATED_AT, direction: DESC}) {
      totalCount nodes { ...Pull }
    }
    issues(states: [OPEN], first: 50, orderBy: {field: UPDATED_AT, direction: DESC}) {
      totalCount nodes { ...Issue }
    }
  }
}
fragment Issue on Issue { number title url author { login } }
fragment Pull on PullRequest {
  number title url state isDraft isCrossRepository headRefName baseRefName author { login }
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
}";

/// What a repository has, the last changed first.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Lists {
    /// Its owner and name.
    pub(crate) repository: String,
    /// The pull requests of the branch that was asked for, also those that are over. None if it can't have any.
    pub(crate) here: Option<Vec<Pull>>,
    /// The other open ones, and how many are open in all.
    pub(crate) pulls: Vec<Pull>,
    pub(crate) all_pulls: usize,
    /// The open ones of the user, the others, and how many of each there are.
    pub(crate) mine: Vec<Issue>,
    pub(crate) all_mine: usize,
    pub(crate) issues: Vec<Issue>,
    pub(crate) all_issues: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Pull {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) url: String,
    pub(crate) state: PullState,
    pub(crate) from: String,
    pub(crate) to: String,
    /// None without any.
    pub(crate) checks: Option<Checks>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PullState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Checks {
    Running,
    Passed,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Issue {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) url: String,
    /// None if the account is gone.
    pub(crate) author: Option<String>,
}

/// Why there are no lists.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    NoProgram,
    Slow,
    /// In the words of `gh`.
    Said(String),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoProgram => {
                "This needs GitHub's own program. Install gh, then run: gh auth login"
            }
            Self::Slow => "GitHub did not answer.",
            Self::Said(said) => said,
        })
    }
}

/// Which lists to read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Question {
    /// The folder of the repository.
    pub(crate) root: PathBuf,
    /// The branch that it is on, if any.
    pub(crate) branch: Option<String>,
}

pub(crate) struct Answer {
    pub(crate) question: Question,
    pub(crate) lists: Result<Lists, Problem>,
}

pub(crate) type GitHub = Reader<Question, Answer>;

pub(crate) fn read(question: Question) -> Answer {
    let lists = ask(&question, programs::path());
    Answer { question, lists }
}

fn ask(question: &Question, path: Option<&OsStr>) -> Result<Lists, Problem> {
    let branch = question.branch.as_deref();
    let mut gh = Command::new("timeout");
    gh.args([PATIENCE, "gh", "api", "graphql"])
        // It fills these in from the folder.
        .args(["-F", "owner={owner}", "-F", "name={repo}"])
        .args([
            "-F",
            "mine=repo:{owner}/{repo} is:issue is:open assignee:@me",
        ])
        .args(["-F", &format!("on_branch={}", branch.is_some())])
        .args(["-f", &format!("query={QUERY}")])
        .args(["-f", &format!("branch={}", branch.unwrap_or_default())])
        .current_dir(&question.root)
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null());
    if let Some(path) = path {
        gh.env("PATH", path);
    }
    let output = gh
        .output()
        .map_err(|error| Problem::Said(error.to_string()))?;
    understand(&output, branch)
}

fn understand(output: &Output, branch: Option<&str>) -> Result<Lists, Problem> {
    match output.status.code() {
        Some(124) => return Err(Problem::Slow),
        Some(126 | 127) => return Err(Problem::NoProgram),
        _ => {}
    }
    // It also fails if GitHub keeps back something small, like the checks.
    let (viewer, mine, repository) = match serde_json::from_slice(&output.stdout) {
        Ok(Reply {
            data:
                Data {
                    viewer,
                    mine,
                    repository: Some(repository),
                },
        }) => (viewer, mine, repository),
        Err(error) if output.status.success() => {
            let said = format!("GitHub's answer makes no sense: {error}");
            return Err(Problem::Said(said));
        }
        Ok(_) | Err(_) => {
            let said = String::from_utf8_lossy(&output.stderr);
            let said = match said.trim() {
                "" => "gh failed and did not say why.",
                said => said,
            };
            return Err(Problem::Said(said.to_owned()));
        }
    };

    let default = repository.default_branch.as_ref();
    let is_default = branch.is_none() || branch == default.map(|it| it.name.as_str());
    let here = repository.branch.filter(|_| !is_default).map(|pulls| {
        let ours = pulls.nodes.into_iter().filter(|pull| {
            // A fork can have a branch of the same name.
            let by_user = pull
                .author
                .as_ref()
                .is_some_and(|it| it.login == viewer.login);
            !pull.from_fork || by_user
        });
        ours.map(Pull::from).collect::<Vec<_>>()
    });
    let is_here = |pull: &Pull| {
        let mut here = here.iter().flatten();
        here.any(|it| it.number == pull.number)
    };
    let pulls = repository.pulls.nodes.into_iter().map(Pull::from);
    let pulls = pulls.filter(|pull| !is_here(pull)).collect();
    let (mine, all_mine) = mine.map_or((Vec::new(), 0), |mine| (mine.nodes, mine.count));
    let is_mine = |issue: &GitHubIssue| mine.iter().any(|it| it.number == issue.number);
    let issues = repository.issues.nodes.into_iter();
    let issues = issues.filter(|issue| !is_mine(issue));
    let issues = issues.map(Issue::from).collect();
    Ok(Lists {
        repository: repository.name,
        here,
        pulls,
        all_pulls: repository.pulls.count,
        mine: mine.into_iter().map(Issue::from).collect(),
        all_mine,
        issues,
        all_issues: repository.issues.count,
    })
}

#[derive(Deserialize)]
struct Reply {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    viewer: Account,
    mine: Option<List<GitHubIssue>>,
    repository: Option<Repository>,
}

#[derive(Deserialize)]
struct Account {
    login: String,
}

#[derive(Deserialize)]
struct Repository {
    #[serde(rename = "nameWithOwner")]
    name: String,
    /// None before the first commit.
    #[serde(rename = "defaultBranchRef")]
    default_branch: Option<Branch>,
    /// None if it wasn't asked for.
    branch: Option<List<GitHubPull>>,
    pulls: List<GitHubPull>,
    issues: List<GitHubIssue>,
}

#[derive(Deserialize)]
struct Branch {
    name: String,
}

#[derive(Deserialize)]
struct List<T> {
    #[serde(rename = "totalCount", alias = "issueCount", default)]
    count: usize,
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitHubPull {
    number: u64,
    title: String,
    url: String,
    state: GitHubState,
    is_draft: bool,
    #[serde(rename = "isCrossRepository")]
    from_fork: bool,
    head_ref_name: String,
    base_ref_name: String,
    author: Option<Account>,
    commits: List<PullCommit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum GitHubState {
    Open,
    Merged,
    Closed,
}

#[derive(Deserialize)]
struct PullCommit {
    commit: Commit,
}

#[derive(Deserialize)]
struct Commit {
    #[serde(rename = "statusCheckRollup")]
    checks: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    state: GitHubChecks,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum GitHubChecks {
    Success,
    Failure,
    Error,
    Pending,
    Expected,
}

#[derive(Deserialize)]
struct GitHubIssue {
    number: u64,
    title: String,
    url: String,
    author: Option<Account>,
}

impl From<GitHubPull> for Pull {
    fn from(pull: GitHubPull) -> Self {
        let checks = pull.commits.nodes.first();
        let checks = checks.and_then(|last| last.commit.checks.as_ref());
        Self {
            number: pull.number,
            title: pull.title,
            url: pull.url,
            state: match pull.state {
                GitHubState::Merged => PullState::Merged,
                GitHubState::Closed => PullState::Closed,
                GitHubState::Open if pull.is_draft => PullState::Draft,
                GitHubState::Open => PullState::Open,
            },
            from: pull.head_ref_name,
            to: pull.base_ref_name,
            checks: checks.map(|checks| match checks.state {
                GitHubChecks::Success => Checks::Passed,
                GitHubChecks::Failure | GitHubChecks::Error => Checks::Failed,
                GitHubChecks::Pending | GitHubChecks::Expected => Checks::Running,
            }),
        }
    }
}

impl From<GitHubIssue> for Issue {
    fn from(issue: GitHubIssue) -> Self {
        Self {
            number: issue.number,
            title: issue.title,
            url: issue.url,
            author: issue.author.map(|author| author.login),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

    const ANSWER: &str = include_str!("../../../tests/github.json");

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    fn numbers(pulls: &[Pull]) -> Vec<u64> {
        pulls.iter().map(|pull| pull.number).collect()
    }

    #[test]
    fn the_branch_has_its_own_pull_requests_and_no_fork_does() {
        let lists = understand(&output(0, ANSWER, ""), Some("fix/tabs")).unwrap();
        assert_eq!(numbers(lists.here.as_deref().unwrap()), [12, 7]);
        assert_eq!(numbers(&lists.pulls), [15, 14]);
        assert_eq!(
            (lists.all_pulls, lists.all_issues, lists.all_mine),
            (3, 2, 2)
        );
        let first = &lists.here.as_ref().unwrap()[0];
        assert_eq!(
            (first.state, first.checks),
            (PullState::Open, Some(Checks::Failed))
        );
        assert_eq!(lists.here.as_ref().unwrap()[1].state, PullState::Merged);
        assert_eq!(
            (lists.pulls[0].state, lists.pulls[0].checks),
            (PullState::Draft, None)
        );
        let issues = |issues: &[Issue]| issues.iter().map(|it| it.number).collect::<Vec<_>>();
        assert_eq!(
            (issues(&lists.mine), issues(&lists.issues)),
            (vec![3, 1], vec![9])
        );
        assert_eq!(lists.issues[0].author, None);
    }

    #[test]
    fn the_default_branch_has_none() {
        let lists = understand(&output(0, ANSWER, ""), Some("main")).unwrap();
        assert_eq!(lists.here, None);
        assert_eq!(numbers(&lists.pulls), [15, 12, 14]);
    }

    #[test]
    fn what_went_wrong_is_said() {
        let said = |code, stderr| understand(&output(code, "", stderr), None).unwrap_err();
        assert_eq!(said(124, ""), Problem::Slow);
        assert_eq!(said(127, "timeout: no gh"), Problem::NoProgram);
        assert_eq!(
            said(4, "run: gh auth login\n"),
            Problem::Said("run: gh auth login".into())
        );
        let gone = r#"{"data": {"viewer": {"login": "me"}, "repository": null}}"#;
        let said = understand(&output(1, gone, "gh: no such repository"), None);
        assert_eq!(said, Err(Problem::Said("gh: no such repository".into())));
    }

    #[test]
    fn lists_show_although_gh_failed() {
        assert!(understand(&output(1, ANSWER, "gh: no checks for you"), None).is_ok());
    }
}
