//! What the user set in `config.toml`.

use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, io, process};

use anyhow::{Context, anyhow, ensure};
use toml_edit::{DocumentMut, TomlError, Value, value};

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

const NO_NAME: &str = "the theme is not a name";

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

    pub(crate) fn theme(&self) -> &'static Theme {
        self.theme
    }

    /// Takes a theme and saves it. If that fails it stays until the app ends, or the file changes.
    pub(crate) fn choose(&mut self, theme: &'static Theme) {
        self.theme = theme;
        self.problem = match save(&self.file, theme.name) {
            Ok(text) => {
                self.taken = Ok(text);
                None
            }
            Err(error) => {
                let file = self.file.display();
                Some(format!("The theme is not saved in {file}: {error:#}"))
            }
        };
    }

    /// Keeps the theme if the text has none.
    fn take(&mut self, text: Text) {
        let theme = match &text {
            Ok(text) => parse(text),
            Err(error) => Err(unreadable(error)),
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
    match fs::read_to_string(file) {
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
    let name = theme.as_str().context(NO_NAME)?;
    Theme::named(name).with_context(|| format!("there is no theme \"{name}\""))
}

/// Changes only the theme in the file. Returns its new text.
fn save(file: &Path, theme: &str) -> anyhow::Result<String> {
    // A link stays one.
    let place = match file.canonicalize() {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            ensure!(!file.is_symlink(), "it links to a file that is not there");
            file.to_owned()
        }
        place => place?,
    };
    let text = with_theme(&read(&place).map_err(unreadable)?, theme)?;
    let folder = place.parent().context("it has no folder")?;
    fs::create_dir_all(folder)?;
    // Else a file that nobody may write to would be replaced.
    let mode = match fs::OpenOptions::new().append(true).open(&place) {
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        last => Some(last?.metadata()?.permissions()),
    };
    let name = place.file_name().context("it has no name")?.display();
    let new = folder.join(format!(".{name}.knui-{}", process::id()));
    // Nobody else reads what they may not read in the old one.
    let access = if mode.is_some() { 0o600 } else { 0o666 };
    let mut options = fs::OpenOptions::new();
    let mut to = options
        .write(true)
        .create_new(true)
        .mode(access)
        .open(&new)?;
    let write = || -> io::Result<()> {
        to.write_all(text.as_bytes())?;
        if let Some(mode) = mode {
            fs::set_permissions(&new, mode)?;
        }
        fs::rename(&new, &place)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })?;
    Ok(text)
}

/// The text with this theme, and all other values and comments.
fn with_theme(text: &str, theme: &str) -> anyhow::Result<String> {
    let mut document: DocumentMut = text.parse().map_err(|error| at_line(text, &error))?;
    match document.get_mut("theme") {
        None => document["theme"] = value(theme),
        Some(last) => {
            let last = last.as_value_mut().filter(|last| last.is_str());
            let last = last.context(NO_NAME)?;
            let around = last.decor().clone();
            *last = Value::from(theme);
            *last.decor_mut() = around;
        }
    }
    Ok(document.to_string())
}

fn unreadable(error: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("can't be read: {error}")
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
    fn another_theme_leaves_the_rest_as_it_was() {
        for (text, new) in [
            ("", "theme = \"nord\"\n"),
            ("other = 1\n", "other = 1\ntheme = \"nord\"\n"),
            ("theme = 'dracula'  # mine\n", "theme = \"nord\"  # mine\n"),
            (
                "# mine\n[more]\nx = 1 # one\n",
                "theme = \"nord\"\n# mine\n[more]\nx = 1 # one\n",
            ),
            ("# only this\n", "theme = \"nord\"\n# only this\n"),
        ] {
            assert_eq!(with_theme(text, "nord").unwrap(), new);
            assert_eq!(parse(new).unwrap().name, "nord");
        }
        for wrong in ["theme = 3", "[theme]\nname = 'nord'", "theme = "] {
            assert!(with_theme(wrong, "nord").is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_choice_is_saved_where_the_file_is() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let folder = std::env::temp_dir().join(format!("knui-choice-{}", std::process::id()));
        let file = folder.join("knui/config.toml");
        let nord = Theme::named("nord").unwrap();
        let mut settings = Settings::read(file.clone());
        settings.choose(nord);
        assert_eq!(settings.problem(), None);
        assert_eq!(Settings::read(file.clone()).theme.name, "nord");

        // Only that file is written.
        let beside = folder.join("knui/config.toml.new");
        fs::write(&beside, "mine").unwrap();
        settings.choose(nord);
        assert_eq!(fs::read_to_string(&beside).unwrap(), "mine");
        assert_eq!(fs::read_dir(folder.join("knui")).unwrap().count(), 2);

        // It can be a link to a file with a mode of its own.
        let real = folder.join("real.toml");
        fs::rename(&file, &real).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real, &file).unwrap();
        settings.choose(Theme::first());
        assert_eq!(settings.problem(), None);
        assert!(file.is_symlink());
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(Settings::read(file.clone()).theme.name, Theme::first().name);

        // What can't be saved counts until the file changes.
        let last = fs::read_to_string(&real).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o400)).unwrap();
        settings.choose(nord);
        assert!(settings.problem().unwrap().contains("not saved"));
        settings.due = Instant::now();
        assert!(!settings.update().0);
        assert_eq!(settings.theme.name, "nord");
        assert_eq!(fs::read_to_string(&real).unwrap(), last);
        fs::remove_file(&real).unwrap();
        settings.choose(nord);
        assert!(settings.problem().unwrap().contains("links to"));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_file_counts_once_it_stays_the_same() {
        let file = std::env::temp_dir().join(format!("knui-settings-{}", std::process::id()));
        let write = |text: &str| fs::write(&file, text).unwrap();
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
        fs::remove_file(&file).unwrap();
        assert_eq!(
            [look(), look()][1],
            (true, false, Theme::first().name, false)
        );
    }
}
