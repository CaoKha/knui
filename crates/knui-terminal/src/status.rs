//! What a program says it is doing, with the Program Status Protocol:
//! `OSC 7501 ; state=working:app=claude-code ST`.

use serde::{Deserialize, Serialize};

/// The answer for a program that asks whether anybody listens.
pub(crate) const SUPPORTED: &str =
    "?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Activity {
    Idle,
    Working,
    Done,
    /// It waits for the user.
    Blocked,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub activity: Activity,
    /// The program that says it, by its own name.
    pub app: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Report {
    Status(Status),
    /// What it said before no longer counts.
    Cleared,
}

impl Report {
    const LONGEST_NAME: usize = 32;

    /// `None` for one that makes no sense, and for one with an `id`, which is only about a part of what the
    /// program does.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        // The last one with a name counts.
        let value = |name| {
            let pairs = text.split(':').filter_map(|pair| pair.split_once('='));
            let mut pairs = pairs.map(|(name, value)| (name.trim(), value.trim()));
            pairs.rfind(|(other, _)| *other == name)
        };
        if value("id").is_some() {
            return None;
        }
        let activity = match value("state")?.1 {
            "idle" => Activity::Idle,
            "working" => Activity::Working,
            "done" => Activity::Done,
            "blocked" => Activity::Blocked,
            "error" => Activity::Error,
            "clear" => return Some(Self::Cleared),
            _ => return None,
        };
        let app = value("app").map(|(_, app)| app);
        if app.is_some_and(|app| app.len() > Self::LONGEST_NAME) {
            return None;
        }
        let app = app.filter(|app| !app.is_empty() && is_name(app));
        Some(Self::Status(Status {
            activity,
            app: app.map(str::to_owned),
        }))
    }
}

fn is_name(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"_.+-".contains(&byte))
}
