//! What the app and knui-server say to each other. Each connection starts with a [`Hello`]. The server
//! sends the next change only after the app took the last one, so it never has more than one waiting for
//! an app that hangs.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::env;
use std::io::{self, Read, Write};
use std::path::PathBuf;

pub use knui_terminal::{Activity, Status};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{Input, Palette, PaneId, Size};

/// The bytes before each message that say how long it is.
const LENGTH: usize = size_of::<u32>();

/// The first message of a connection.
#[derive(Debug, Serialize, Deserialize)]
pub enum Hello {
    /// Goes on with [`FromApp`] and [`ToApp`]. The newest app is the only one that the server listens to.
    App {
        /// Variables for programs, as the server can be older than this login and its display.
        session: BTreeMap<String, String>,
        palette: Palette,
    },
    /// Goes on with [`FromView`] and [`News`](crate::News). A terminal has one view, the newest.
    View { pane: PaneId, size: Size },
    /// Asks for all terminals once, as a [`Terminals`]. The app stays the app.
    List,
    /// Asks for something once, for a script. The answer is a [`Result`] of what is said there, or why not.
    /// The app stays the app, and a view stays the view.
    Ask(Ask),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    /// Starts a program, and gives its number, a [`PaneId`]. The app gives it a pane.
    Run(Run),
    /// Gives each terminal, and what is known of the ones that are gone: a list of [`Known`].
    List,
    /// Pastes a text and presses Enter. Refused if it would answer a question for the user, or go into what
    /// the user types, unless it is forced.
    Send {
        pane: PaneId,
        text: String,
        force: bool,
    },
    /// Gives the screen and so many lines above it, a [`String`].
    Read { pane: PaneId, above: usize },
    /// Ends all that runs in it. That takes a moment: it is [`State::Killed`] once nothing is left.
    Kill(PaneId),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Run {
    pub name: Name,
    pub labels: BTreeMap<String, String>,
    pub command: Vec<String>,
    pub folder: String,
    /// As in [`Hello::App`].
    pub session: BTreeMap<String, String>,
}

/// What a script calls its terminal. No other one that runs has the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(String);

#[derive(Debug, Error)]
#[error("a name is 1 to 32 of a-z, 0-9, - and _, and not like t7, which is an address")]
pub struct BadName;

/// A terminal that a script started. It is known longer than the terminal is there.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Script {
    pub name: Name,
    pub labels: BTreeMap<String, String>,
    pub folder: String,
    pub life: Life,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Life {
    Runs,
    /// Without a code when something killed it, or it could not start.
    Over {
        code: Option<i32>,
    },
}

/// What a script hears about a terminal.
#[derive(Debug, Serialize, Deserialize)]
pub struct Known<'a> {
    pub pane: PaneId,
    /// None if the user opened it.
    pub script: Option<Cow<'a, Script>>,
    /// None once it is gone.
    pub terminal: Option<Cow<'a, Terminal>>,
    /// That of its status.
    pub message: Option<Cow<'a, str>>,
}

pub type Terminals<'a> = BTreeMap<PaneId, Cow<'a, Terminal>>;

#[derive(Debug, Serialize, Deserialize)]
pub enum FromApp {
    /// The layout, as JSON. The server starts what has no program yet, and ends what is being closed.
    /// For each of those it tells once that it is gone.
    Save(String),
    /// Starts the command of a pane again, if it ended or failed.
    Restart(PaneId),
    /// The app took the last [`ToApp::Changed`].
    Taken,
    /// All terminals have these colours from now on.
    Paint(Palette),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FromView {
    Input(Input),
    /// The app took the last news.
    Taken,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ToApp<'a> {
    /// The answer to [`Hello::App`].
    Welcome {
        /// None if there was none.
        layout: Option<Cow<'a, str>>,
        /// What became of a saved layout that could not be read.
        unreadable: Option<Cow<'a, str>>,
        terminals: Vec<(PaneId, Cow<'a, Terminal>)>,
    },
    /// The answer to [`FromApp::Save`].
    Saved(Result<(), String>),
    /// The terminals that changed. None for those that are gone.
    Changed(Vec<(PaneId, Option<Cow<'a, Terminal>>)>),
}

/// What is known about the program of a pane.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminal {
    /// What it runs, or nothing for the user's shell, and where that started. For an app whose layout
    /// doesn't have it.
    pub command: Vec<String>,
    pub folder: String,
    pub state: State,
    /// What the program says it is doing, if it does.
    pub status: Option<Status>,
    pub title: String,
    pub foreground: Option<Foreground>,
}

impl Name {
    const LONGEST: usize = 32;

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Name {
    type Error = BadName;

    fn try_from(name: String) -> Result<Self, BadName> {
        let is_good = |letter: u8| {
            letter.is_ascii_lowercase() || letter.is_ascii_digit() || b"-_".contains(&letter)
        };
        let has_length = (1..=Self::LONGEST).contains(&name.len());
        let is_name = has_length && name.bytes().all(is_good) && PaneId::at(&name).is_none();
        is_name.then_some(Self(name)).ok_or(BadName)
    }
}

impl From<Name> for String {
    fn from(name: Name) -> Self {
        name.0
    }
}

impl PaneId {
    /// How scripts write it, such as `t7`.
    pub fn address(self) -> String {
        format!("t{}", self.0)
    }

    pub fn at(address: &str) -> Option<Self> {
        address.strip_prefix('t')?.parse().ok().map(Self)
    }
}

impl Terminal {
    /// Whether nothing runs in it.
    pub(crate) fn is_over(&self) -> bool {
        match self.state {
            State::Starting | State::Running { .. } => false,
            State::Ended { .. } | State::Failed(_) | State::Killed => true,
        }
    }

    /// Of its program, if that ended by itself.
    pub(crate) fn code(&self) -> Option<i32> {
        match self.state {
            State::Ended { code } => code,
            State::Starting | State::Running { .. } | State::Failed(_) | State::Killed => None,
        }
    }

    /// Where the user's shell is, while it waits for a command.
    pub(crate) fn shell_folder(&self) -> Option<&str> {
        let front = self.foreground.as_ref()?;
        let waits = self.command.is_empty() && self.state == State::Running { pid: front.pid };
        front.folder.to_str().filter(|_| waits)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    #[default]
    Starting,
    Running {
        pid: u32,
    },
    /// Without a code when something killed it.
    Ended {
        code: Option<i32>,
    },
    /// It could not start.
    Failed(String),
    /// A script ended it, with all that it started.
    Killed,
}

/// The program that has the terminal now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Foreground {
    pub pid: u32,
    pub name: String,
    pub folder: PathBuf,
}

/// Only this user can open what is in there.
pub(crate) fn runtime() -> PathBuf {
    match env::var_os("XDG_RUNTIME_DIR") {
        Some(folder) => PathBuf::from(folder),
        None => format!("/run/user/{}", rustix::process::getuid().as_raw()).into(),
    }
}

/// Names the app and its server, so that a test can have its own.
pub(crate) fn session() -> String {
    let name = env::var("KNUI_SESSION").ok();
    name.filter(|name| !name.is_empty())
        .unwrap_or_else(|| "knui".to_owned())
}

/// Where the server listens.
pub fn socket() -> PathBuf {
    runtime().join(session()).join("server.sock")
}

/// Where the app listens for agents that use web pages.
pub fn pages_socket() -> PathBuf {
    runtime().join(session()).join("pages.sock")
}

/// The one that runs holds it, and writes there which build it is.
pub(crate) fn lock() -> PathBuf {
    socket().with_file_name("server.lock")
}

pub fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    to.write_all(&encode(message)?)
}

/// Waits for the next message.
pub fn receive<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<T> {
    let mut length = [0; LENGTH];
    from.read_exact(&mut length)?;
    let mut message = vec![0; u32::from_le_bytes(length) as usize];
    from.read_exact(&mut message)?;
    decode(&message)
}

pub(crate) fn encode(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = postcard::to_extend(message, vec![0; LENGTH]).map_err(io::Error::other)?;
    let length = u32::try_from(bytes.len() - LENGTH).map_err(io::Error::other)?;
    bytes[..LENGTH].copy_from_slice(&length.to_le_bytes());
    Ok(bytes)
}

/// The first message in `bytes` and its length there, once all of it has come.
pub(crate) fn first<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<Option<(T, usize)>> {
    let Some((length, rest)) = bytes.split_first_chunk::<LENGTH>() else {
        return Ok(None);
    };
    let length = u32::from_le_bytes(*length) as usize;
    let Some(message) = rest.get(..length) else {
        return Ok(None);
    };
    Ok(Some((decode(message)?, LENGTH + length)))
}

fn decode<T: DeserializeOwned>(message: &[u8]) -> io::Result<T> {
    postcard::from_bytes(message).map_err(io::Error::other)
}
