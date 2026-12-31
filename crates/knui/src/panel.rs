//! The right side of the window: the pages of the space, and the pull requests and issues of the
//! repository that the user works in.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use knui_core::{Activity, Page, PaneId, Panel as Saved, View, ViewId};
use rune::{Color, Cursor, Cx, El, Icon, ScrollSpec, Tx, Waker, col, el, icon, row, text};

use crate::changes::{self, Changes};
use crate::checkouts::Checkout;
use crate::github::{
    self, Answer, Checks, GitHub, Issue, Lists, Problem, Pull, PullState, Question,
};
use crate::icons;
use crate::look::{HEADING, Look, PLAIN, SAID, SMALL};
use crate::menu::{self, Menu, Pick as Choice};
use crate::shell::{self, State};
use crate::view::{self, GAP, LINE, Label, TOP, button, card, strip};
use crate::{page, sidebar, web};

const WIDTH: f32 = 540.0;
const LEAST: f32 = 360.0;
/// How wide the lines of an empty panel are.
const OFFER: f32 = 200.0;
/// How old lists get before they are read again.
const FRESH: Duration = Duration::from_secs(60);
/// The lists of how many repositories are kept.
const KEPT: usize = 8;
const NO_REPOSITORY: &str = "This folder is not in a git repository.";

pub(crate) struct Panel {
    width: f32,
    /// Whether a list was in sight.
    in_sight: bool,
    wake: Waker,
    /// None until a list is first in sight.
    github: Option<GitHub>,
    /// Whether GitHub is being asked.
    asked: bool,
    /// None without a space.
    place: Option<Place>,
    /// Of the last few repositories. The last answer is the last.
    read: Vec<Read>,
    /// The user wants the lists again.
    again: bool,
    pub(crate) changes: Changes,
}

/// Where the user works.
struct Place {
    /// The folder of the space that this is in.
    space: PathBuf,
    folder: PathBuf,
    /// The repository that the folder is in.
    root: Option<PathBuf>,
}

/// What is known of a repository.
struct Read {
    at: Instant,
    question: Question,
    /// Those of before if they can't be read now.
    lists: Option<Lists>,
    problem: Option<Problem>,
}

impl Panel {
    pub(crate) fn new(wake: Waker) -> Self {
        Self {
            width: WIDTH,
            in_sight: false,
            changes: Changes::new(wake.clone()),
            wake,
            github: None,
            asked: false,
            place: None,
            read: Vec::new(),
            again: false,
        }
    }

    /// The repository that the user works in.
    pub(crate) fn root(&self) -> Option<&Path> {
        self.place.as_ref()?.root.as_deref()
    }

    fn of(&self, root: &Path) -> Option<&Read> {
        self.read.iter().find(|read| read.question.root == root)
    }

    /// Those of the repository that the user works in.
    fn lists(&self) -> Option<&Lists> {
        self.of(self.root()?)?.lists.as_ref()
    }

    fn read_again(&mut self) {
        self.again = !self.asked;
        self.find_root();
    }

    /// The folder may have become a repository since.
    fn find_root(&mut self) {
        if let Some(place) = &mut self.place {
            place.root = root(&place.folder);
        }
    }

    /// Follows the user to a space, and there to the folder of the terminal that they used last: the lists
    /// stay while nothing runs in it. Returns whether the folder changed.
    pub(crate) fn follow(&mut self, space: &Path, terminal: Option<&Path>) -> bool {
        let stays = self.place.as_ref().is_some_and(|place| {
            place.space == space && terminal.is_none_or(|folder| place.folder == folder)
        });
        if !stays {
            let folder = terminal.unwrap_or(space);
            self.place = Some(Place {
                space: space.to_owned(),
                folder: folder.to_owned(),
                root: root(folder),
            });
        }
        !stays
    }

    /// The last space is closed. Returns whether there was one.
    pub(crate) fn leave(&mut self) -> bool {
        self.place.take().is_some()
    }

    /// Keeps the lists up to date while one is `in_sight`. `branch` is the last known one of the
    /// repository. Returns whether something changed, and how long until this has to be called again.
    pub(crate) fn update(
        &mut self,
        branch: Option<&str>,
        in_sight: bool,
    ) -> (bool, Option<Duration>) {
        let answer = self.github.as_ref().and_then(GitHub::answer);
        let changed = answer.is_some();
        if let Some(answer) = answer {
            self.asked = false;
            self.keep(answer);
        }
        if in_sight && !self.in_sight {
            self.find_root();
        }
        self.in_sight = in_sight;
        let Some(root) = self.root().filter(|_| in_sight && !self.asked) else {
            return (changed, None);
        };
        let left = self.of(root).and_then(|read| {
            let asked = read.question.branch.as_deref();
            // What the caller knows can be older than the lists.
            let moved = branch != asked && branch_of(root).as_deref() != asked;
            FRESH
                .checked_sub(read.at.elapsed())
                .filter(|_| !moved && !self.again)
        });
        if left.is_some() {
            return (changed, left);
        }
        let question = Question {
            root: root.to_owned(),
            branch: branch_of(root),
        };
        let github = self
            .github
            .get_or_insert_with(|| GitHub::start(self.wake.clone(), github::read));
        self.asked = github.ask(question);
        self.again = false;
        (true, None)
    }

    /// Keeps the changes up to date while they are `in_sight`, as [`Panel::update`] does the lists.
    pub(crate) fn update_changes(&mut self, in_sight: bool) -> (bool, Option<Duration>) {
        if in_sight && (self.root().is_none() || !self.changes.is_in_sight()) {
            self.find_root();
        }
        let place = self.place.as_ref();
        let root = place.and_then(|place| place.root.as_deref());
        let (changed, left) = self.changes.update(root, in_sight);
        // The folder can become a repository at any time.
        let left = left.or_else(|| (in_sight && root.is_none()).then_some(changes::PAUSE));
        (changed, left)
    }

    fn keep(&mut self, Answer { question, lists }: Answer) {
        let mut read = self.read.iter();
        let before = read.position(|read| read.question.root == question.root);
        let before = before.map(|at| self.read.remove(at));
        let (lists, problem) = match lists {
            Ok(lists) => (Some(lists), None),
            Err(problem) => {
                // Those of another branch would be under the wrong name.
                let before = before.filter(|before| before.question.branch == question.branch);
                (before.and_then(|before| before.lists), Some(problem))
            }
        };
        if self.read.len() == KEPT {
            self.read.remove(0);
        }
        self.read.push(Read {
            at: Instant::now(),
            question,
            lists,
            problem,
        });
    }
}

fn branch_of(folder: &Path) -> Option<String> {
    Checkout::of(folder)?.branch
}

fn root(folder: &Path) -> Option<PathBuf> {
    let (root, _) = knui_core::repository(folder)?;
    Some(root.to_owned())
}

/// The panel, and before it the gap whose dragging makes it wider. It gets `room` at most, if it fits in
/// that.
pub(crate) fn panel(s: &State, cx: &Cx<State>, saved: &Saved, room: f32) -> [El; 2] {
    let most = room.max(LEAST);
    let width = s.panel.width.min(most);
    let gap = el()
        .key("panel-gap")
        .w(GAP)
        .h_full()
        .cursor(Cursor::ResizeColumn)
        .on_drag(move |s: &mut State, drag, _| {
            s.keyboard.set_pressed(drag.phase != rune::Phase::Up);
            if drag.phase == rune::Phase::Down {
                drag.data = width;
                return;
            }
            s.panel.width = (drag.data - drag.dx).clamp(LEAST, most);
        });
    let body = match saved.shown() {
        Some(View::Page(saved)) => page(s, saved),
        Some(View::Pulls) => list(s.look(), &s.panel, "panel-pulls", pulls),
        Some(View::Issues) => list(s.look(), &s.panel, "panel-issues", |look, lists, _| {
            issues(look, lists)
        }),
        Some(View::Changes) => self::changes(s.look(), &s.panel),
        None => offers(s.look()),
    };
    let panel = col()
        .w(width)
        .h_full()
        .border_sides([0.0, 0.0, 0.0, LINE], s.look().border)
        .child(head(s, saved, cx.chrome_insets().trailing))
        .child(body.w_full().grow(1.0).min_h(0.0));
    [gap, panel]
}

/// The tabs, and what belongs to the shown one. `buttons` is the room for the window's own.
fn head(s: &State, saved: &Saved, buttons: f32) -> El {
    let shown = saved.shown().map(View::id);
    let tabs = saved.views().iter();
    let tabs = tabs.map(|view| tab(s, view, shown == Some(view.id())));
    let is_list = matches!(shown, Some(ViewId::Pulls | ViewId::Issues));
    let again = is_list.then(|| {
        let again = button(
            s.look(),
            &icons::RELOAD,
            "Read the lists again",
            |s: &mut State, tx| {
                s.panel.read_again();
                tx.request_poll();
            },
        );
        if s.panel.asked {
            again.opacity(0.4)
        } else {
            again
        }
    });
    row()
        .w_full()
        .h(TOP)
        .pl(GAP)
        .pr(GAP + buttons)
        .gap(4.0)
        .center_y()
        .window_drag()
        .child(strip("views", tabs))
        .child(menu::plus(s.look(), Menu::Panel, "New page or list"))
        .child(el().grow(1.0))
        .children(again)
        .child(toggle(s.look()))
}

fn tab(s: &State, view: &View, shown: bool) -> El {
    let id = view.id();
    let list = |sign, title, count: fn(&Lists) -> usize| {
        let count = s.panel.lists().map(count);
        Label {
            key: tab_key(id),
            sign: icon(sign, 12.0).color(s.look().muted),
            title,
            typed: None,
            after: count.map(|count| tab_count(s.look(), count)),
        }
    };
    let label = match view {
        View::Page(page) => Label {
            key: tab_key(id),
            sign: s.pane_icon(page.id, 12.0),
            title: s.pane_title(page.id),
            typed: None,
            after: s
                .agents
                .question(page.id)
                .map(|_| sidebar::mark(s.look(), Activity::Blocked)),
        },
        View::Changes => {
            let count = s.panel.root().and_then(|root| s.panel.changes.count(root));
            Label {
                key: tab_key(id),
                sign: icon(&icons::CHANGES, 12.0).color(s.look().muted),
                title: "Changes",
                typed: None,
                after: count.map(|count| tab_count(s.look(), count)),
            }
        }
        View::Pulls => list(&icons::PULL, "Pulls", |lists| lists.all_pulls),
        View::Issues => list(&icons::ISSUE, "Issues", |lists| lists.all_issues),
    };
    label.tab(
        s.look(),
        shown,
        move |s, tx| match id {
            ViewId::Page(page) => s.go(page, tx),
            ViewId::Changes | ViewId::Pulls | ViewId::Issues => {
                s.change(tx, |layout| layout.show(id))
            }
        },
        move |s, tx| s.change(tx, |layout| layout.close_view(id)),
    )
}

fn tab_count(look: &Look, count: usize) -> El {
    text(count.to_string()).font(SMALL).color(look.dim)
}

pub(crate) fn tab_key(id: ViewId) -> String {
    match id {
        ViewId::Page(page) => format!("view-{}", page.0),
        ViewId::Changes => "view-changes".to_owned(),
        ViewId::Pulls => "view-pulls".to_owned(),
        ViewId::Issues => "view-issues".to_owned(),
    }
}

fn page(s: &State, saved: &Page) -> El {
    // None until the engine is told of it, a moment later.
    let page = s.web.page(shell::page(saved.id));
    let shown = page.map(|page| [page::head(s, saved.id, page), content(s, saved.id, page)]);
    let card = card(s.look())
        .w_full()
        .children(shown.into_iter().flatten());
    col().px(GAP).pb(GAP).child(card)
}

fn content(s: &State, id: PaneId, page: &web::Page) -> El {
    if !s.web.has_engine() {
        return view::waiting(
            s.look(),
            id,
            "The web engine stopped. If it never started, its sandbox isn't set up: see the README.",
            "Start again",
        );
    }
    if page.crashed {
        return view::waiting(s.look(), id, "This page crashed.", "Reload");
    }
    view::focusable(el().w_full().grow(1.0), id).native_view(&page.view)
}

/// What an empty panel can show.
fn offers(look: &Look) -> El {
    let offer = |choice: Choice| {
        row()
            .key(choice.name())
            .w(OFFER)
            .h(32.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .hover_fill(look.hovered())
            .child(menu::sign(look, choice.icon(look), 16.0))
            .child(text(choice.name()).font(PLAIN).color(look.text))
            .on_press(move |s: &mut State, tx: &mut Tx| s.pick(choice, tx))
    };
    let title = text("Open here").font(HEADING).color(look.dim);
    col()
        .center()
        .gap(4.0)
        .child(row().w(OFFER).px(12.0).child(title))
        .children(Menu::Panel.picks().into_iter().map(offer))
}

/// What changed, or why that isn't known.
fn changes(look: &Look, panel: &Panel) -> El {
    let why = match (&panel.place, panel.root()) {
        (_, Some(root)) => return changes::list(look, &panel.changes, root),
        (None, None) => "Open a space to see what changed in it.",
        (Some(_), None) => NO_REPOSITORY,
    };
    col().px(8.0).child(note(look, why.to_owned()))
}

/// The lines of a list, or why there are none.
fn list(
    look: &Look,
    panel: &Panel,
    key: &'static str,
    lines: fn(&Look, &Lists, Option<&str>) -> Vec<El>,
) -> El {
    let read = panel.root().and_then(|root| panel.of(root));
    let lists = panel.lists();
    let branch = read.and_then(|read| read.question.branch.as_deref());
    let problem = read.and_then(|read| read.problem.as_ref());
    let waits = match &panel.place {
        None => Some("Open a space to see its pull requests and issues."),
        Some(Place { root: None, .. }) => Some(NO_REPOSITORY),
        Some(_) => read.is_none().then_some("Asking GitHub…"),
    };
    col()
        .key(key)
        .px(8.0)
        .pb(8.0)
        .scroll(ScrollSpec::default())
        .children(problem.map(|problem| note(look, problem.to_string()).color(look.blocked)))
        .children(waits.map(|said| note(look, said.to_owned())))
        .children(
            lists
                .into_iter()
                .flat_map(|lists| lines(look, lists, branch)),
        )
}

pub(crate) fn toggle(look: &Look) -> El {
    button(
        look,
        &icons::PANEL_RIGHT,
        "Show or hide the panel",
        |s: &mut State, tx| s.toggle_panel(tx),
    )
}

/// `branch` is the one that the lists are for.
fn pulls(look: &Look, lists: &Lists, branch: Option<&str>) -> Vec<El> {
    let mut lines = Vec::new();
    if let (Some(here), Some(branch)) = (&lists.here, branch) {
        lines.push(heading(look, format!("From {branch}"), None));
        if here.is_empty() {
            lines.push(note(look, "No pull request yet.".to_owned()));
        }
        lines.extend(here.iter().map(|pull| pull_line(look, pull)));
    }
    lines.push(heading(
        look,
        format!("Open in {}", lists.repository),
        Some(lists.all_pulls),
    ));
    if lists.pulls.is_empty() {
        lines.push(note(look, "No other pull request is open.".to_owned()));
    }
    lines.extend(lists.pulls.iter().map(|pull| pull_line(look, pull)));
    lines
}

fn issues(look: &Look, lists: &Lists) -> Vec<El> {
    let mut lines = vec![heading(look, "Yours".to_owned(), Some(lists.all_mine))];
    if lists.mine.is_empty() {
        lines.push(note(look, "No open issue is yours.".to_owned()));
    }
    lines.extend(lists.mine.iter().map(|issue| issue_line(look, issue)));
    lines.push(heading(
        look,
        format!("Open in {}", lists.repository),
        Some(lists.all_issues),
    ));
    if lists.issues.is_empty() {
        lines.push(note(look, "No other issue is open.".to_owned()));
    }
    lines.extend(lists.issues.iter().map(|issue| issue_line(look, issue)));
    lines
}

pub(crate) fn heading(look: &Look, name: String, count: Option<usize>) -> El {
    let said = |said: String| text(said).font(HEADING).color(look.dim);
    row()
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .child(said(name).truncate().grow(1.0).min_w(0.0))
        .children(count.map(|count| said(count.to_string())))
}

pub(crate) fn note(look: &Look, said: String) -> El {
    text(said)
        .font(SMALL)
        .color(look.dim)
        .wrap()
        .w_full()
        .px(8.0)
        .py(8.0)
}

fn pull_line(look: &Look, pull: &Pull) -> El {
    let (sign, colour) = match pull.state {
        PullState::Open => (&icons::PULL, look.done),
        PullState::Draft => (&icons::PULL_DRAFT, look.dim),
        PullState::Merged => (&icons::MERGE, look.merged),
        PullState::Closed => (&icons::PULL_CLOSED, look.error),
    };
    let checks = pull.checks.map(|checks| {
        let (sign, colour, said) = match checks {
            Checks::Running => (&icons::DASHED, look.blocked, "Checks are running"),
            Checks::Passed => (&icons::CHECK, look.done, "Checks passed"),
            Checks::Failed => (&icons::CROSS, look.error, "Checks failed"),
        };
        icon(sign, 14.0).color(colour).label(said)
    });
    let way = format!("#{}  {} → {}", pull.number, pull.from, pull.to);
    line(look, sign, colour, &pull.title, way, &pull.url, checks).key(pull.number.to_string())
}

fn issue_line(look: &Look, issue: &Issue) -> El {
    let author = issue.author.as_deref().unwrap_or("ghost");
    let by = format!("#{}  {author}", issue.number);
    line(
        look,
        &icons::ISSUE,
        look.done,
        &issue.title,
        by,
        &issue.url,
        None,
    )
    .key(issue.number.to_string())
}

/// Opens its page.
fn line(
    look: &Look,
    sign: &'static Icon,
    colour: Color,
    title: &str,
    under: String,
    url: &str,
    mark: Option<El>,
) -> El {
    let url = url.to_owned();
    let title = text(title.to_owned()).font(SAID).color(look.text);
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(title.truncate())
        .child(text(under).font(SMALL).color(look.dim).truncate());
    row()
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .radius(6.0)
        .hover_fill(look.hovered())
        .child(icon(sign, 16.0).color(colour))
        .child(words)
        .children(mark)
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_link(&url, tx))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, SyncSender};
    use std::{env, fs, process};

    use super::*;

    struct Test {
        panel: Panel,
        questions: Receiver<Question>,
        answers: SyncSender<Answer>,
        root: PathBuf,
    }

    impl Test {
        /// A panel at a repository.
        fn new(name: &str) -> Self {
            let root = env::temp_dir().join(format!("knui-panel-{name}-{}", process::id()));
            fs::create_dir_all(root.join(".git")).unwrap();
            fs::create_dir_all(root.join("src")).unwrap();
            let (github, questions, answers) = GitHub::fake();
            let mut panel = Panel::new(Arc::new(|| {}));
            panel.github = Some(github);
            let mut test = Self {
                panel,
                questions,
                answers,
                root,
            };
            test.check_out("a");
            assert!(test.panel.follow(&test.root, None));
            test
        }

        fn check_out(&self, branch: &str) {
            let head = format!("ref: refs/heads/{branch}\n");
            fs::write(self.root.join(".git/HEAD"), head).unwrap();
        }

        /// What GitHub is asked if the caller believes in `branch`.
        fn asks(&mut self, branch: &str) -> Option<Question> {
            self.panel.update(Some(branch), true);
            self.questions.try_recv().ok()
        }

        fn answer(&self, question: Question, lists: Result<Lists, Problem>) {
            self.answers.send(Answer { question, lists }).unwrap();
        }

        fn read(&self) -> &Read {
            self.panel.of(&self.root).unwrap()
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }

    fn lists() -> Lists {
        Lists {
            repository: "acme/app".to_owned(),
            here: None,
            pulls: Vec::new(),
            all_pulls: 0,
            mine: Vec::new(),
            all_mine: 0,
            issues: Vec::new(),
            all_issues: 0,
        }
    }

    #[test]
    fn github_is_asked_once_for_each_branch() {
        let mut test = Test::new("branch");
        let question = test.asks("a").unwrap();
        assert_eq!(question.branch.as_deref(), Some("a"));
        assert_eq!(test.asks("a"), None);
        test.answer(question, Ok(lists()));
        assert_eq!(test.asks("a"), None);

        test.check_out("b");
        let question = test.asks("b").unwrap();
        test.answer(question, Ok(lists()));
        // The caller finds out about the branch later than the panel.
        assert_eq!(test.asks("a"), None);
        test.check_out("a");
        assert_eq!(test.asks("a").unwrap().branch.as_deref(), Some("a"));
    }

    #[test]
    fn lists_stay_when_they_cannot_be_read_again() {
        let mut test = Test::new("again");
        let question = test.asks("a").unwrap();
        test.answer(question, Ok(lists()));
        assert_eq!(test.asks("a"), None);
        test.panel.read_again();
        let question = test.asks("a").unwrap();
        test.answer(question, Err(Problem::Slow));
        assert_eq!(test.asks("a"), None);
        assert_eq!(test.read().lists, Some(lists()));
        assert_eq!(test.read().problem, Some(Problem::Slow));

        test.check_out("b");
        let question = test.asks("b").unwrap();
        test.answer(question, Err(Problem::Slow));
        assert_eq!(test.asks("b"), None);
        assert_eq!(test.read().lists, None);
    }

    #[test]
    fn the_place_stays_while_nothing_runs_in_the_terminal() {
        let mut test = Test::new("place");
        let (root, inside) = (test.root.clone(), test.root.join("src"));
        assert!(test.panel.follow(Path::new("/"), None));
        assert_eq!(test.panel.root(), None);
        assert!(test.panel.follow(Path::new("/"), Some(&inside)));
        assert_eq!(test.panel.root(), Some(&*root));
        assert!(!test.panel.follow(Path::new("/"), None));
        assert_eq!(test.panel.root(), Some(&*root));
        assert!(test.panel.follow(&inside, None));
    }

    #[test]
    fn lists_are_asked_for_once_one_is_in_sight() {
        let mut test = Test::new("sight");
        fs::remove_dir_all(test.root.join(".git")).unwrap();
        assert_eq!(test.panel.update(Some("a"), false), (false, None));
        assert!(test.questions.try_recv().is_err());
        assert_eq!(test.panel.update(None, true).1, None);
        // Perhaps that of a repository around it.
        assert_ne!(test.panel.root(), Some(&*test.root));
        test.panel.update(None, false);
        test.panel.asked = false;
        while test.questions.try_recv().is_ok() {}
        fs::create_dir(test.root.join(".git")).unwrap();
        test.check_out("a");
        assert!(test.asks("a").is_some(), "the folder is a repository now");
    }
}
