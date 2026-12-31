//! What the app and its web engine process say to each other: JSON values, commands on the engine's
//! standard input and events on its standard output. [`Request`]s for the app come from `knui-mcp`.

mod agent;
mod question;
mod shortcut;

use std::io::{self, BufReader, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use agent::{Act, Ask, Element, Failure, NoElement, Outcome, Picture, Reply, Request, Site};
pub use question::{Answer, FileKind, MenuLine, Pick, Question, QuestionId, Use};
pub use shortcut::{Key, Keys, Shortcut};

/// The environment variable that tells the engine and Chromium's processes the folder with the rules for ads.
pub const ADBLOCK: &str = "KNUI_ADBLOCK";
/// The file in it with uBlock Origin's own rules. Without it no ads are blocked.
pub const BLOCKLIST: &str = "ublock.txt";
/// The file in it with the sites whose ads the user allows, one per line. It is changed in place.
pub const ALLOWED_SITES: &str = "allowed-sites";

/// A web page. The app picks the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PageId(pub u32);

/// The X11 window a page fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParentWindow(pub u32);

/// Whose logins and other data of sites a page uses.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    #[default]
    User,
    /// Shared by the pages that are for coding agents.
    Agents,
}

/// A file that a page saves. The engine picks the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DownloadId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Progress {
    /// How much is there, if the site said how much there is.
    Running {
        percent: Option<u8>,
    },
    /// The file.
    Saved(String),
    Failed,
}

/// Which of its looks a page shows, if it has more than one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scheme {
    Light,
    Dark,
}

/// From the app to the engine. The engine quits when its standard input ends. Until a page is
/// [`Event::Opened`], it ignores every other command for it but [`Command::Act`].
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    Open {
        page: PageId,
        parent: ParentWindow,
        url: String,
        /// The app doesn't say it if it is older, as when the package is updated while it runs.
        #[serde(default)]
        profile: Profile,
    },
    Show(PageId),
    /// The page stops drawing.
    Hide(PageId),
    /// The page that may take the keyboard, if any. At first none may.
    Keyboard(Option<PageId>),
    /// Gives the page the keyboard, if it may take it.
    Focus(PageId),
    Load {
        page: PageId,
        url: String,
    },
    Back(PageId),
    Forward(PageId),
    /// Stops loading.
    Stop(PageId),
    /// Also brings back a page that crashed.
    Reload(PageId),
    /// The page's scheme from now on, also on other sites. A page misses it from its crash until it
    /// loads again: [`Event::Scheme`] tells what it has.
    Scheme {
        page: PageId,
        scheme: Scheme,
    },
    /// Has no effect on a question that is [`Event::Withdrawn`].
    Answer {
        question: QuestionId,
        answer: Answer,
    },
    CancelDownload(DownloadId),
    /// Whether agents may use a page of the user. Then it saves no files, and opens no windows and no dialogs
    /// for files, as is always so for a page of theirs.
    Lend {
        page: PageId,
        lent: bool,
    },
    /// Does something for an agent, if the page is at this site. Always gets one [`Event::Did`].
    Act {
        page: PageId,
        site: Site,
        act: Act,
    },
    /// The page's window must stay until the page is [`Event::Closed`].
    Close(PageId),
}

/// From the engine to the app.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// The page is in its window, and loads.
    Opened(PageId),
    Title {
        page: PageId,
        title: String,
    },
    /// Where the page is now.
    Url {
        page: PageId,
        url: String,
    },
    Loading {
        page: PageId,
        loading: bool,
        can_go_back: bool,
        can_go_forward: bool,
    },
    /// The scheme that the page has now, told for each document.
    Scheme {
        page: PageId,
        scheme: Scheme,
    },
    /// A link that asks for a page of its own.
    NewPage {
        beside: PageId,
        url: String,
    },
    /// The page, or a window it opened, waits for an answer.
    Asks {
        page: PageId,
        id: QuestionId,
        /// The site that asks.
        site: String,
        question: Question,
    },
    /// The page, or a window it opened, waits for files.
    AsksFiles {
        page: PageId,
        id: QuestionId,
        site: String,
        pick: Pick,
        /// Empty if it takes every file.
        kinds: Vec<FileKind>,
    },
    /// The page, or a window it opened, waits for a choice from its menu.
    AsksMenu {
        id: QuestionId,
        /// Where the menu belongs in the app's window, in points. Can be outside of it.
        at: (i32, i32),
        lines: Vec<MenuLine>,
    },
    /// The question went away without an answer.
    Withdrawn {
        page: PageId,
        question: QuestionId,
    },
    Download {
        page: PageId,
        id: DownloadId,
        name: String,
        progress: Progress,
    },
    /// The page thinks that it has the keyboard. It also does while the pointer is over it and another
    /// part of the app has it.
    Focused(PageId),
    /// The user presses a mouse button in the page.
    Pressed(PageId),
    /// Tab went past the page's last field, or its first one.
    TabbedOut {
        page: PageId,
        backward: bool,
    },
    Shortcut(Shortcut),
    Did {
        page: PageId,
        did: Result<Outcome, Failure>,
    },
    /// The page's process died.
    Crashed(PageId),
    Closed(PageId),
}

/// Writes one message.
pub fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line)
}

/// The messages read from `from`, each as soon as it is complete. Ends after an error.
pub fn receive<T: DeserializeOwned>(
    from: impl Read,
) -> impl Iterator<Item = serde_json::Result<T>> {
    serde_json::Deserializer::from_reader(BufReader::new(from)).into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_arrives_before_the_next_one_is_sent() {
        let (from, mut to) = io::pipe().unwrap();
        let mut titles = receive::<Event>(from);
        for title in ["A \"quoted\"\nline", "日本語"] {
            let page = PageId(7);
            send(
                &mut to,
                &Event::Title {
                    page,
                    title: title.into(),
                },
            )
            .unwrap();
            let title = title.into();
            assert_eq!(
                titles.next().unwrap().unwrap(),
                Event::Title { page, title }
            );
        }
        drop(to);
        assert!(titles.next().is_none());
    }

    #[test]
    fn a_page_that_an_older_app_opens_is_the_users() {
        let open = &b"{\"Open\":{\"page\":1,\"parent\":2,\"url\":\"\"}}\n"[..];
        let open = receive::<Command>(open).next().unwrap().unwrap();
        let Command::Open { profile, .. } = open else {
            panic!("another command");
        };
        assert_eq!(profile, Profile::User);
    }

    #[test]
    fn nothing_is_read_after_a_message_that_makes_no_sense() {
        let mut commands = receive::<Command>(
            &b"{\"Fly\":{}}\n{\"Open\":{\"page\":1,\"parent\":2,\"url\":\"\"}}\n"[..],
        );
        assert!(commands.next().unwrap().is_err());
        assert!(commands.next().is_none());
    }
}
