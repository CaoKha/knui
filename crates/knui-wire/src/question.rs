use serde::{Deserialize, Serialize};

/// A question of a page. The engine picks the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct QuestionId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Question {
    /// May the site use these?
    Use(Vec<Use>),
    /// The page only wants to be read.
    Alert(String),
    Confirm(String),
    Prompt {
        text: String,
        suggested: String,
    },
}

/// What a site needs a user's leave for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Use {
    Camera,
    Microphone,
    Screen,
    Sound,
    Location,
    Clipboard,
    ManyDownloads,
    LocalNetwork,
    Files,
    OwnDataInOtherSites,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pick {
    File,
    Files,
    Folder,
    /// Where to save, with a name to start from.
    Save(String),
}

/// Files that a page can take, by the ends of their names, without the dot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileKind {
    pub name: String,
    pub extensions: Vec<String>,
}

/// A line of the menu that a right click in a page opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MenuLine {
    Separator,
    Choice {
        /// Chromium's number for it.
        id: i32,
        name: String,
        usable: bool,
    },
}

/// An answer that doesn't fit its question counts as [`Answer::No`].
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    No,
    Yes,
    Text(String),
    Files(Vec<String>),
    /// The number of a [`MenuLine::Choice`].
    Chosen(i32),
}
