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
    /// Asks once for the agent that the shell of this pane has to go on with, as an `Option<Agent>`.
    Resume(PaneId),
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
    pub agent: Option<Box<Agent>>,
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
}

/// The program that has the terminal now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Foreground {
    pub pid: u32,
    pub name: String,
    pub folder: PathBuf,
}

/// A program that can go on with its conversation after the computer was off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub pid: u32,
    /// In ticks since the computer started. Another process can get the same number later.
    pub started: u64,
    /// What goes on with it, and where that has to start.
    pub command: Vec<String>,
    pub folder: String,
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
