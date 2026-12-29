//! What is left of the plans that the coding agents run on, and the card that shows it. Each service is
//! asked with the sign-in that its agent keeps on this computer. A sign-in is only read, and is gone after
//! the one request: it is in no message, and no program gets it as an argument.

use std::env;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rune::{Color, El, Icon, ScrollSpec, Waker, col, el, icon, row, text};
use rustix::fs::OFlags;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::icons;
use crate::look::{HEADING, Look, SMALL};
use crate::reader::Reader;
use crate::shell::{Part, State};
use crate::sidebar::FOOT;
use crate::view::{LINE, button};

const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a service can keep Knui from asking again.
const LONGEST_WAIT: Duration = DAY;
/// How many seconds a service may take, and how many bytes it may say.
const PATIENCE: &str = "15";
const LONGEST_ANSWER: &str = "1000000";
/// The same for a sign-in.
const LONGEST_FILE: u64 = 1_000_000;

const WIDTH: f32 = 280.0;
const ROW: f32 = 20.0;
/// How wide the name of a limit is, and how much is left of it.
const NAME: f32 = 56.0;
const LEFT: f32 = 60.0;
const GAP: f32 = 12.0;

/// Whose limits these are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    Claude,
    Codex,
    /// The one that Pi's key is for.
    OpenCodeGo,
}

/// What is left until a time.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Limit {
    name: &'static str,
    /// In percent.
    left: u8,
    resets: Option<SystemTime>,
}

/// Why the limits are not known. It has nothing that a file or a service said, as that can be a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Problem {
    SignedOut,
    /// The sign-in is too old, or refused.
    Refused(Plan),
    /// It was asked too often, and wants to be left alone for so long.
    Busy(Duration),
    NoCurl,
    Unreachable,
    Status(u16),
    NoSense,
    NoLimits,
}

type Limits = Result<Vec<Limit>, Problem>;

struct Account {
    plan: Plan,
    service: Reader<Plan, Limits>,
    /// None until the first answer.
    limits: Option<Limits>,
    /// Since when it is left alone, and for how long. By the clock, as other times stand still while the
    /// computer sleeps.
    rest: Option<(SystemTime, Duration)>,
}

pub(crate) struct Usage {
    wake: Waker,
    /// None until the card first opens.
    accounts: Vec<Account>,
    /// When the open card was drawn.
    drawn: Option<SystemTime>,
}

impl Plan {
    const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::OpenCodeGo];

    /// The agent that runs on it.
    const fn agent(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCodeGo => "Pi",
        }
    }

    const fn icon(self) -> &'static Icon {
        match self {
            Self::Claude => &icons::CLAUDE,
            Self::Codex => &icons::CODEX,
            Self::OpenCodeGo => &icons::PI,
        }
    }

    const fn url(self) -> &'static str {
        match self {
            Self::Claude => "https://api.anthropic.com/api/oauth/usage",
            Self::Codex => "https://chatgpt.com/backend-api/wham/usage",
            Self::OpenCodeGo => "https://opencode.ai/inference/go/v1/usage",
        }
    }

    /// The file with the agent's sign-in.
    fn file(self) -> PathBuf {
        let (variable, folder, name) = match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude", ".credentials.json"),
            Self::Codex => ("CODEX_HOME", ".codex", "auth.json"),
            Self::OpenCodeGo => ("PI_CODING_AGENT_DIR", ".pi/agent", "auth.json"),
        };
        let own = env::var_os(variable).filter(|own| !own.is_empty());
        let folder = own.map_or_else(
            || env::home_dir().unwrap_or_default().join(folder),
            PathBuf::from,
        );
        folder.join(name)
    }

    /// The headers that a request needs, from the text of the file.
    fn headers(self, file: &[u8], now: SystemTime) -> Result<Headers, Problem> {
        match self {
            Self::Claude => {
                let ClaudeFile { login } = parse(file)?;
                let login = login.ok_or(Problem::SignedOut)?;
                let token = login.access_token.ok_or(Problem::SignedOut)?;
                let ends = login.expires_at.and_then(|ends| at(ends / 1000.0));
                if ends.is_some_and(|ends| ends < now) {
                    return Err(Problem::Refused(self));
                }
                Headers::new(&token, &[("anthropic-beta", "oauth-2025-04-20")])
            }
            Self::Codex => {
                // One who uses a key has no plan.
                let CodexFile { tokens } = parse(file)?;
                let tokens = tokens.ok_or(Problem::SignedOut)?;
                let token = tokens.access_token.ok_or(Problem::SignedOut)?;
                let account = tokens.account_id.as_deref();
                let account = account.map(|account| ("ChatGPT-Account-Id", account));
                Headers::new(&token, account.as_slice())
            }
            Self::OpenCodeGo => {
                let PiFile { login } = parse(file)?;
                let key = login.and_then(|login| login.key);
                Headers::new(&key.ok_or(Problem::SignedOut)?, &[])
            }
        }
    }

    /// What the service says is left.
    fn limits(self, said: &[u8]) -> Limits {
        let limits: Vec<_> = match self {
            Self::Claude => {
                let ClaudeSays {
                    five_hour,
                    seven_day,
                } = parse(said)?;
                let limit = |name, window: Option<ClaudeWindow>| {
                    let window = window?;
                    let resets = window.resets_at.as_deref().and_then(date);
                    Some(Limit::new(name, window.utilization?, resets))
                };
                let limits = [limit("Session", five_hour), limit("Weekly", seven_day)];
                limits.into_iter().flatten().collect()
            }
            Self::Codex => {
                let CodexSays { rate_limit } = parse(said)?;
                let limits = rate_limit.map(|of| {
                    let limit = |name, window: Option<CodexWindow>| {
                        let window = window?;
                        let seconds = window.limit_window_seconds.filter(|it| *it > 0.0);
                        let resets = window.reset_at.and_then(at);
                        let name = seconds.map_or(name, name_of);
                        Some(Limit::new(name, window.used_percent?, resets))
                    };
                    let first = limit("Session", of.primary_window);
                    [first, limit("Weekly", of.secondary_window)]
                });
                limits.into_iter().flatten().flatten().collect()
            }
            Self::OpenCodeGo => {
                let GoSays { usage } = parse(said)?;
                let limits = usage.map(|of| {
                    let limit = |name, meter: Option<GoMeter>| {
                        let meter = meter?;
                        let resets = meter.resets_at.as_deref().and_then(date);
                        Some(Limit::new(name, meter.percent?, resets))
                    };
                    let session = limit("Session", of.rolling);
                    let weekly = limit("Weekly", of.weekly);
                    [session, weekly, limit("Monthly", of.monthly)]
                });
                limits.into_iter().flatten().flatten().collect()
            }
        };
        match limits.is_empty() {
            true => Err(Problem::NoLimits),
            false => Ok(limits),
        }
    }
}

/// What a request says besides its address, one in a line. It holds a secret, so nothing prints it.
struct Headers(String);

impl Headers {
    fn new(token: &str, more: &[(&str, &str)]) -> Result<Self, Problem> {
        if token.is_empty() {
            return Err(Problem::SignedOut);
        }
        // Anything else could be a header of its own.
        let fits = |value: &str| value.bytes().all(|byte| byte.is_ascii_graphic());
        if !fits(token) || !more.iter().all(|(_, value)| fits(value)) {
            return Err(Problem::NoSense);
        }
        let mut lines = format!("Authorization: Bearer {token}\n");
        for (name, value) in more {
            lines.push_str(&format!("{name}: {value}\n"));
        }
        Ok(Self(lines))
    }
}

#[derive(Deserialize)]
struct ClaudeFile {
    #[serde(rename = "claudeAiOauth")]
    login: Option<ClaudeLogin>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeLogin {
    access_token: Option<String>,
    /// In milliseconds.
    expires_at: Option<f64>,
}

#[derive(Deserialize)]
struct CodexFile {
    tokens: Option<CodexTokens>,
}

#[derive(Deserialize)]
struct CodexTokens {
    access_token: Option<String>,
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct PiFile {
    #[serde(rename = "opencode-go")]
    login: Option<PiLogin>,
}

#[derive(Deserialize)]
struct PiLogin {
    key: Option<String>,
}

#[derive(Deserialize)]
struct ClaudeSays {
    five_hour: Option<ClaudeWindow>,
    seven_day: Option<ClaudeWindow>,
}

#[derive(Deserialize)]
struct ClaudeWindow {
    utilization: Option<f64>,
    resets_at: Option<String>,
}

#[derive(Deserialize)]
struct CodexSays {
    rate_limit: Option<CodexWindows>,
}

#[derive(Deserialize)]
struct CodexWindows {
    primary_window: Option<CodexWindow>,
    secondary_window: Option<CodexWindow>,
}

#[derive(Deserialize)]
struct CodexWindow {
    used_percent: Option<f64>,
    reset_at: Option<f64>,
    limit_window_seconds: Option<f64>,
}

#[derive(Deserialize)]
struct GoSays {
    usage: Option<GoMeters>,
}

#[derive(Deserialize)]
struct GoMeters {
    rolling: Option<GoMeter>,
    weekly: Option<GoMeter>,
    monthly: Option<GoMeter>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoMeter {
    percent: Option<f64>,
    resets_at: Option<String>,
}

/// What serde says of a mistake can quote a secret.
fn parse<T: DeserializeOwned>(text: &[u8]) -> Result<T, Problem> {
    serde_json::from_slice(text).map_err(|_| Problem::NoSense)
}

/// A time in seconds since 1970.
fn at(seconds: f64) -> Option<SystemTime> {
    let since = Duration::try_from_secs_f64(seconds).ok()?;
    UNIX_EPOCH.checked_add(since)
}

fn date(said: &str) -> Option<SystemTime> {
    let date = OffsetDateTime::parse(said, &Rfc3339).ok()?;
    Some(date.into())
}

/// What a limit is called that starts anew after so many seconds.
fn name_of(seconds: f64) -> &'static str {
    let days = seconds / DAY.as_secs_f64();
    if days >= 28.0 {
        "Monthly"
    } else if days >= 1.0 {
        "Weekly"
    } else {
        "Session"
    }
}

impl Limit {
    fn new(name: &'static str, used: f64, resets: Option<SystemTime>) -> Self {
        let left = (100.0 - used.clamp(0.0, 100.0)).round() as u8;
        Self { name, left, resets }
    }

    /// When it is full again, for as long as that is not over.
    fn resets_in(&self, now: SystemTime) -> Option<String> {
        let left = self.resets?.duration_since(now).ok()?;
        let minutes = left.as_secs() / 60;
        let (days, hours) = (minutes / (24 * 60), minutes / 60 % 24);
        Some(match (days, hours) {
            (0, 0) => format!("Resets in {minutes}m"),
            (0, _) => format!("Resets in {hours}h {}m", minutes % 60),
            _ => format!("Resets in {days}d {hours}h"),
        })
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SignedOut => write!(f, "Not signed in."),
            Self::Refused(Plan::OpenCodeGo) => {
                write!(f, "OpenCode Go refuses Pi's key. Connect it again in Pi.")
            }
            Self::Refused(plan) => {
                write!(
                    f,
                    "The sign-in is too old. Start {} to renew it.",
                    plan.agent()
                )
            }
            Self::Busy(_) => write!(f, "Asked too often just now. Try again later."),
            Self::NoCurl => write!(f, "This needs curl, which is not installed."),
            Self::Unreachable => write!(f, "The service can't be reached."),
            Self::Status(status) => write!(f, "The service says no (HTTP {status})."),
            Self::NoSense => write!(f, "The sign-in or the answer makes no sense."),
            Self::NoLimits => write!(f, "This account has no plan limits."),
        }
    }
}

/// Asks a service. Takes as long as that does.
fn read(plan: Plan) -> Limits {
    let file = read_file(&plan.file())?;
    let headers = plan.headers(&file, SystemTime::now())?;
    let said = curl(plan.url(), &headers)?;
    let body = understand(plan, &said)?;
    plan.limits(body)
}

/// What a file has. One that is too long is cut, and then makes no sense.
fn read_file(path: &Path) -> Result<Vec<u8>, Problem> {
    // Without it a pipe would hold this up for ever.
    let flags = OFlags::NONBLOCK.bits().cast_signed();
    let file = OpenOptions::new().read(true).custom_flags(flags).open(path);
    let file = file.map_err(|error| match error.kind() {
        ErrorKind::NotFound => Problem::SignedOut,
        _ => Problem::NoSense,
    })?;
    if !file.metadata().is_ok_and(|file| file.is_file()) {
        return Err(Problem::NoSense);
    }
    let mut text = Vec::new();
    let read = file.take(LONGEST_FILE).read_to_end(&mut text);
    read.map(|_| text).map_err(|_| Problem::NoSense)
}

fn curl(url: &str, headers: &Headers) -> Result<Output, Problem> {
    let mut curl = Command::new("curl");
    // First: the user's own settings could make it write down what it sends.
    curl.arg("-q")
        .args(["--silent", "--proto", "=https", "--max-time", PATIENCE])
        .args(["--max-filesize", LONGEST_ANSWER, "--header", "@-"])
        .args(["--write-out", "\n%{http_code} %header{retry-after}", url])
        // With this it writes down the keys of the connection.
        .env_remove("SSLKEYLOGFILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut curl = curl.spawn().map_err(|error| match error.kind() {
        ErrorKind::NotFound => Problem::NoCurl,
        _ => Problem::Unreachable,
    })?;
    if let Some(mut to) = curl.stdin.take() {
        // If it ended before, what it says tells why.
        let _ = to.write_all(headers.0.as_bytes());
    }
    curl.wait_with_output().map_err(|_| Problem::Unreachable)
}

/// The answer in what curl said, if it is one.
fn understand(plan: Plan, said: &Output) -> Result<&[u8], Problem> {
    if !said.status.success() {
        return Err(Problem::Unreachable);
    }
    let end = said.stdout.iter().rposition(|byte| *byte == b'\n');
    let (body, end) = said.stdout.split_at(end.ok_or(Problem::NoSense)?);
    let end = str::from_utf8(end).map_err(|_| Problem::NoSense)?;
    let (status, wait) = end.trim_start().split_once(' ').ok_or(Problem::NoSense)?;
    match status.parse().map_err(|_| Problem::NoSense)? {
        200..300 => Ok(body),
        401 | 403 => Err(Problem::Refused(plan)),
        429 => {
            let wait = wait.trim().parse().ok().filter(|wait| *wait > 0);
            let wait = wait.map_or(MINUTE, Duration::from_secs);
            Err(Problem::Busy(wait.min(LONGEST_WAIT)))
        }
        status => Err(Problem::Status(status)),
    }
}

impl Account {
    fn is_due(&self, now: SystemTime) -> bool {
        self.rest.is_none_or(|(since, wait)| {
            // No age: the clock was set back.
            now.duration_since(since).map_or(true, |age| age >= wait)
        })
    }

    fn ask(&mut self, now: SystemTime) {
        if self.is_due(now) && self.service.ask(self.plan) {
            // Also while it answers.
            self.rest = Some((now, MINUTE));
        }
    }

    /// Takes in an answer. Limits stay if the service only wants to be left alone.
    fn hear(&mut self, limits: Limits, now: SystemTime) {
        self.rest = match limits {
            Ok(_) => Some((now, MINUTE)),
            Err(Problem::Busy(wait)) => Some((now, wait)),
            // The user may have put it right when they look again.
            Err(_) => None,
        };
        let is_busy = matches!(limits, Err(Problem::Busy(_)));
        if !is_busy || !matches!(self.limits, Some(Ok(_))) {
            self.limits = Some(limits);
        }
    }
}

impl Usage {
    pub(crate) fn new(wake: Waker) -> Self {
        Self {
            wake,
            accounts: Vec::new(),
            drawn: None,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.drawn.is_some()
    }

    /// Shows the last limits, and asks for new ones.
    pub(crate) fn open(&mut self) {
        let now = SystemTime::now();
        if self.accounts.is_empty() {
            let account = |plan| Account {
                plan,
                service: Reader::start(self.wake.clone(), read),
                limits: None,
                rest: None,
            };
            self.accounts = Plan::ALL.map(account).into();
        }
        for account in &mut self.accounts {
            account.ask(now);
        }
        self.drawn = Some(now);
    }

    /// Returns whether it was open.
    pub(crate) fn close(&mut self) -> bool {
        self.drawn.take().is_some()
    }

    /// Takes in the answers. Returns whether the card has to be drawn again, and when it has to later.
    pub(crate) fn update(&mut self) -> (bool, Option<Duration>) {
        let now = SystemTime::now();
        let mut changed = false;
        for account in &mut self.accounts {
            if let Some(limits) = account.service.answer() {
                account.hear(limits, now);
                changed = true;
            }
        }
        let Some(drawn) = &mut self.drawn else {
            return (false, None);
        };
        let age = now.duration_since(*drawn).unwrap_or(MINUTE);
        if changed || age >= MINUTE {
            *drawn = now;
            return (true, Some(MINUTE));
        }
        (false, Some(MINUTE - age))
    }
}

/// The gauge that opens the card.
pub(crate) fn gauge(look: &Look) -> El {
    button(look, &icons::GAUGE, "Usage limits", State::open_usage)
}

/// The card, over the gauge.
pub(crate) fn card(look: &Look, usage: &Usage) -> El {
    let now = SystemTime::now();
    let signed_in = usage.accounts.iter();
    let signed_in = signed_in.filter(|it| it.limits != Some(Err(Problem::SignedOut)));
    let sections = signed_in.enumerate().map(|(at, account)| {
        let line = if at == 0 { 0.0 } else { LINE };
        section(look, account, now).border_sides([line, 0.0, 0.0, 0.0], look.border)
    });
    let mut sections: Vec<_> = sections.collect();
    if sections.is_empty() {
        let none = "Sign in to Claude Code, Codex or Pi to see what is left of their plans.";
        sections.push(note(look, none.to_owned()).py(12.0));
    }
    let card = col()
        .key(Part::USAGE)
        .role("dialog")
        .label("Usage limits")
        .focusable(true)
        .no_focus_ring()
        .w(WIDTH)
        .max_w_frac(1.0)
        .shrink()
        .min_h(0.0)
        .radius(10.0)
        .fill(look.surface)
        .border(LINE, look.border)
        .shadow(8.0, 32.0, Color::srgb(0).alpha(0.4))
        .scroll(ScrollSpec::default())
        .modal_tx(true, State::close_dialog)
        .children(sections);
    col()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(8.0)
        .pt(8.0)
        .pb(FOOT)
        .justify_end()
        .child(card)
}

fn note(look: &Look, said: String) -> El {
    let said = text(said).font(SMALL).color(look.dim).wrap();
    said.w_full().px(12.0)
}

/// What is left of a plan.
fn section(look: &Look, account: &Account, now: SystemTime) -> El {
    let plan = account.plan;
    let head = row()
        .w_full()
        .h(24.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(icon(plan.icon(), 14.0).color(look.muted))
        .child(text(plan.agent()).font(HEADING).color(look.muted));
    let lines = match &account.limits {
        None => vec![note(look, "Asking…".to_owned())],
        Some(Err(problem)) => vec![note(look, problem.to_string())],
        Some(Ok(limits)) => {
            let of = (plan == Plan::OpenCodeGo).then(|| note(look, "OpenCode Go".to_owned()));
            let limits = limits.iter().map(|limit| meter(look, limit, now));
            of.into_iter().chain(limits).collect()
        }
    };
    col().w_full().py(8.0).gap(4.0).child(head).children(lines)
}

/// A limit as a bar that is as long as what is left.
fn meter(look: &Look, limit: &Limit, now: SystemTime) -> El {
    let colour = match limit.left {
        ..=10 => Some(look.error),
        11..=20 => Some(look.blocked),
        _ => None,
    };
    let left = f32::from(limit.left) / 100.0;
    let bar = (limit.left > 0).then(|| {
        let bar = el().h_full().w_frac(left).min_w(6.0).radius(1.5);
        bar.fill(colour.unwrap_or(look.text))
    });
    let bar = row()
        .grow(1.0)
        .min_w(0.0)
        .h(3.0)
        .radius(1.5)
        .fill(look.dim.alpha(0.25))
        .children(bar);
    let left = text(format!("{}% left", limit.left));
    let left = left.font(HEADING).color(colour.unwrap_or(look.text));
    let name = text(limit.name).font(SMALL).color(look.dim);
    let resets = limit.resets_in(now).map(|resets| {
        let resets = text(resets).font(SMALL).color(look.dim);
        resets.pl(NAME + GAP)
    });
    col()
        .w_full()
        .px(12.0)
        .child(
            row()
                .w_full()
                .h(ROW)
                .gap(GAP)
                .center_y()
                .child(row().w(NAME).child(name))
                .child(bar)
                .child(row().w(LEFT).justify_end().child(left)),
        )
        .children(resets)
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

    const NOW: SystemTime = UNIX_EPOCH;

    fn limit(name: &'static str, left: u8, seconds: Option<u64>) -> Limit {
        let resets = seconds.map(|seconds| UNIX_EPOCH + Duration::from_secs(seconds));
        Limit { name, left, resets }
    }

    #[test]
    fn a_sign_in_becomes_headers() {
        let headers = |plan: Plan, file: &str| {
            let headers = plan.headers(file.as_bytes(), at(1000.0).unwrap());
            headers.map(|Headers(lines)| lines)
        };
        let claude = |rest| headers(Plan::Claude, &format!(r#"{{"claudeAiOauth":{{{rest}}}}}"#));
        let ours = "Authorization: Bearer abc\nanthropic-beta: oauth-2025-04-20\n";
        let fits = claude(r#""accessToken":"abc","refreshToken":"no","expiresAt":1000001"#);
        assert_eq!(fits.as_deref(), Ok(ours));
        let old = claude(r#""accessToken":"abc","expiresAt":999999"#);
        assert_eq!(old, Err(Problem::Refused(Plan::Claude)));
        assert_eq!(claude(""), Err(Problem::SignedOut));

        let codex = |file| headers(Plan::Codex, file);
        assert_eq!(
            codex(r#"{"tokens":{"access_token":"abc","account_id":"me"}}"#).as_deref(),
            Ok("Authorization: Bearer abc\nChatGPT-Account-Id: me\n")
        );
        let key = codex(r#"{"OPENAI_API_KEY":"abc","tokens":null}"#);
        assert_eq!(key, Err(Problem::SignedOut));

        let pi = |file: &str| headers(Plan::OpenCodeGo, file);
        let go = pi(r#"{"opencode-go":{"type":"api","key":"abc"}}"#);
        assert_eq!(go.as_deref(), Ok("Authorization: Bearer abc\n"));
        assert_eq!(pi(r#"{"other":{"key":"abc"}}"#), Err(Problem::SignedOut));
        assert_eq!(pi(r#"{"opencode-go":{"key":""}}"#), Err(Problem::SignedOut));
        assert_eq!(pi(r#"{"opencode-go":"abc"}"#), Err(Problem::NoSense));
        for wrong in ["a\\nHost: b", "a b", "ä"] {
            let file = format!(r#"{{"opencode-go":{{"key":"{wrong}"}}}}"#);
            assert_eq!(pi(&file), Err(Problem::NoSense), "{wrong}");
        }
    }

    #[test]
    fn each_service_says_what_is_left_in_its_own_way() {
        let claude =
            br#"{"five_hour":{"utilization":37.5,"resets_at":"1970-01-01T01:00:10.250+01:00"},
            "seven_day":{"utilization":120,"resets_at":null},"seven_day_opus":{"utilization":1}}"#;
        let resets = UNIX_EPOCH + Duration::from_millis(10_250);
        let mut session = limit("Session", 63, None);
        session.resets = Some(resets);
        let expected = vec![session, limit("Weekly", 0, None)];
        assert_eq!(Plan::Claude.limits(claude), Ok(expected));

        let codex = br#"{"rate_limit":{
            "primary_window":{"used_percent":1,"reset_at":50,"limit_window_seconds":604800},
            "secondary_window":{"used_percent":2.4,"reset_at":1e300,"limit_window_seconds":0}}}"#;
        let expected = vec![limit("Weekly", 99, Some(50)), limit("Weekly", 98, None)];
        assert_eq!(Plan::Codex.limits(codex), Ok(expected));

        let go = br#"{"usage":{"rolling":{"percent":0,"resetsAt":"1970-01-01T00:01:00Z"},
            "weekly":{"percent":null},"monthly":{"percent":90,"resetsAt":"soon"}}}"#;
        let expected = vec![limit("Session", 100, Some(60)), limit("Monthly", 10, None)];
        assert_eq!(Plan::OpenCodeGo.limits(go), Ok(expected));

        for plan in Plan::ALL {
            assert_eq!(plan.limits(b"{}"), Err(Problem::NoLimits));
            assert_eq!(plan.limits(b"<html>"), Err(Problem::NoSense));
        }
        let names = [5.0 * 3600.0, 86400.0, 28.0 * 86400.0].map(name_of);
        assert_eq!(names, ["Session", "Weekly", "Monthly"]);
    }

    #[test]
    fn curl_tells_how_the_service_answered() {
        let answer = |code: i32, said: &str| {
            let said = Output {
                status: ExitStatus::from_raw(code << 8),
                stdout: said.into(),
                stderr: Vec::new(),
            };
            understand(Plan::Codex, &said).map(|body| String::from_utf8_lossy(body).into_owned())
        };
        assert_eq!(answer(0, "{\n}\n200 ").as_deref(), Ok("{\n}"));
        assert_eq!(answer(28, "\n000 "), Err(Problem::Unreachable));
        assert_eq!(answer(0, "no\n401 "), Err(Problem::Refused(Plan::Codex)));
        assert_eq!(answer(0, "\n302 "), Err(Problem::Status(302)));
        for (wait, seconds) in [
            ("120", 120),
            ("", 60),
            ("0", 60),
            ("Tue, 29 Dec 2026 00:00:00 GMT", 60),
            ("18446744073709551615", 24 * 60 * 60),
        ] {
            let busy = Problem::Busy(Duration::from_secs(seconds));
            assert_eq!(answer(0, &format!("\n429 {wait}")), Err(busy), "{wait}");
        }
    }

    #[test]
    fn a_service_is_not_asked_too_often() {
        let (service, questions, _answers) = Reader::fake();
        let mut account = Account {
            plan: Plan::Claude,
            service,
            limits: None,
            rest: None,
        };
        let after = |seconds| NOW + Duration::from_secs(seconds);
        let asks = |account: &mut Account, seconds| {
            account.ask(after(seconds));
            questions.try_recv().is_ok()
        };
        assert!(asks(&mut account, 0));
        assert!(!asks(&mut account, 10), "it has not answered yet");
        let limits = Ok(vec![limit("Session", 50, None)]);
        account.hear(limits.clone(), after(20));
        assert!(!asks(&mut account, 79));
        assert!(asks(&mut account, 80));
        // The last limits stay.
        account.hear(Err(Problem::Busy(MINUTE * 5)), after(100));
        assert_eq!(account.limits.as_ref(), Some(&limits));
        assert!(!asks(&mut account, 399));
        assert!(asks(&mut account, 400));
        account.hear(Err(Problem::Unreachable), after(410));
        assert_eq!(account.limits, Some(Err(Problem::Unreachable)));
        assert!(asks(&mut account, 410));
        account.hear(limits, after(3600));
        assert!(asks(&mut account, 3590), "the clock was set back");
    }

    #[test]
    fn a_sign_in_that_is_no_file_holds_nothing_up() {
        let folder = env::temp_dir();
        assert_eq!(read_file(&folder), Err(Problem::NoSense));
        assert_eq!(read_file("/dev/zero".as_ref()), Err(Problem::NoSense));
        let none = folder.join("knui-has-no-such-file");
        assert_eq!(read_file(&none), Err(Problem::SignedOut));
    }

    #[test]
    fn the_time_to_a_reset_has_two_units() {
        let after = |seconds| limit("", 0, Some(seconds)).resets_in(NOW);
        for (seconds, said) in [
            (59, "Resets in 0m"),
            (5 * 60, "Resets in 5m"),
            (2 * 3600 + 14 * 60, "Resets in 2h 14m"),
            (24 * 3600, "Resets in 1d 0h"),
            (80 * 3600 + 59, "Resets in 3d 8h"),
        ] {
            assert_eq!(after(seconds).as_deref(), Some(said));
        }
        let over = limit("", 0, Some(5)).resets_in(NOW + Duration::from_secs(6));
        assert_eq!(over, None);
    }
}
