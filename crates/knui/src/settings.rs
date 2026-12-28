//! What the user set in `config.toml`.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use toml_edit::{DocumentMut, TomlError};

use crate::look::Look;
use crate::themes::Theme;

/// How long until the file is looked at again.
const LOOK: Duration = Duration::from_secs(2);
/// An editor can write a file in several steps, which take less than this.
const SETTLE: Duration = Duration::from_millis(200);

pub(crate) struct Settings {
    file: PathBuf,
    theme: &'static Theme,
    /// What `theme` and `problem` come from.
    taken: Text,
    /// The file as it was at the last look.
    seen: Text,
    due: Instant,
    /// Why they are not as the file says.
    problem: Option<String>,
}

/// What the file says, or why it can't be read.
type Text = Result<String, String>;

impl Settings {
    pub(crate) fn read(file: PathBuf) -> Self {
        let text = read(&file);
        let mut settings = Self {
            file,
            theme: Theme::first(),
            taken: Ok(String::new()),
            seen: text.clone(),
            due: Instant::now() + LOOK,
            problem: None,
        };
        settings.take(text);
        settings
    }

    pub(crate) fn look(&self) -> &'static Look {
        &self.theme.look
    }

    pub(crate) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Follows the file. Returns whether something is different now, and when it has to look again.
    pub(crate) fn update(&mut self) -> (bool, Duration) {
        let left = self.due.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            return (false, left);
        }
        let text = read(&self.file);
        let settled = text == self.seen;
        let changed = settled && text != self.taken;
        if changed {
            self.take(text);
        } else {
            self.seen = text;
        }
        let pause = if settled { LOOK } else { SETTLE };
        self.due = Instant::now() + pause;
        (changed, pause)
    }

    /// Keeps the theme if the text has none.
    fn take(&mut self, text: Text) {
        let theme = match &text {
            Ok(text) => parse(text),
            Err(error) => Err(anyhow!("can't be read: {error}")),
        };
        self.problem = match theme {
            Ok(theme) => {
                self.theme = theme;
                None
            }
            Err(error) => Some(format!("{}: {error:#}", self.file.display())),
        };
        self.taken = text;
    }
}

/// Nothing is set without a file.
fn read(file: &Path) -> Text {
    match std::fs::read_to_string(file) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        read => read.map_err(|error| error.to_string()),
    }
}

/// The theme that the text of the file asks for.
fn parse(text: &str) -> anyhow::Result<&'static Theme> {
    let document: DocumentMut = text.parse().map_err(|error| at_line(text, &error))?;
    let Some(theme) = document.get("theme") else {
        return Ok(Theme::first());
    };
    let name = theme.as_str().context("the theme is not a name")?;
    Theme::named(name).with_context(|| format!("there is no theme \"{name}\""))
}

/// The error in one line.
fn at_line(text: &str, error: &TomlError) -> anyhow::Error {
    let before = error.span().and_then(|span| text.get(..span.start));
    let line = 1 + before.map_or(0, |before| before.matches('\n').count());
    anyhow!("line {line}: {}", error.message())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_is_the_one_in_the_file_or_the_first() {
        for (text, name) in [
            ("", "catppuccin-macchiato"),
            ("# theme = \"nord\"\nother = 1", "catppuccin-macchiato"),
            ("theme = 'nord' # cold\n[more]\nx = 1", "nord"),
        ] {
            assert_eq!(parse(text).unwrap().name, name);
        }
    }

    #[test]
    fn a_wrong_file_says_why() {
        for (text, why) in [
            ("theme = \"nrod\"", "there is no theme \"nrod\""),
            ("theme = 3", "the theme is not a name"),
        ] {
            assert_eq!(parse(text).err().unwrap().to_string(), why);
        }
        let error = parse("# mine\ntheme = nord\n").err().unwrap().to_string();
        assert!(error.starts_with("line 2: "), "{error}");
    }

    #[test]
    fn a_file_counts_once_it_stays_the_same() {
        let file = std::env::temp_dir().join(format!("knui-settings-{}", std::process::id()));
        let write = |text: &str| std::fs::write(&file, text).unwrap();
        write("theme = 'nord'");
        let mut settings = Settings::read(file.clone());
        let mut look = || {
            settings.due = Instant::now();
            let (changed, pause) = settings.update();
            let settles = pause == SETTLE;
            (
                changed,
                settles,
                settings.theme.name,
                settings.problem.is_some(),
            )
        };
        assert_eq!(look(), (false, false, "nord", false));
        write("");
        assert_eq!(look(), (false, true, "nord", false));
        write("theme = 'dracula'");
        assert_eq!(look(), (false, true, "nord", false));
        assert_eq!(look(), (true, false, "dracula", false));
        assert_eq!(look(), (false, false, "dracula", false));
        write("theme = ");
        assert_eq!([look(), look()][1], (true, false, "dracula", true));
        write("theme = 'dracula'");
        assert_eq!([look(), look()][1], (true, false, "dracula", false));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            [look(), look()][1],
            (true, false, Theme::first().name, false)
        );
    }
}
