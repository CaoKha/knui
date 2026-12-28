//! What the user set in `config.toml`.

use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, anyhow};
use toml_edit::{DocumentMut, TomlError};

use crate::look::Look;
use crate::themes::Theme;

pub(crate) struct Settings {
    theme: &'static Theme,
    /// Why they are not as the file says.
    problem: Option<String>,
}

impl Settings {
    pub(crate) fn read(file: &Path) -> Self {
        let text = match std::fs::read_to_string(file) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
            read => read.context("can't be read"),
        };
        let (theme, problem) = match text.and_then(|text| parse(&text)) {
            Ok(theme) => (theme, None),
            Err(error) => (
                Theme::first(),
                Some(format!("{}: {error:#}", file.display())),
            ),
        };
        Self { theme, problem }
    }

    pub(crate) fn look(&self) -> &'static Look {
        &self.theme.look
    }

    pub(crate) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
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
    use super::parse;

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
}
