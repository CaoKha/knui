//! The lines of a diff, in the colours of their language.

use std::ffi::OsStr;
use std::iter::Peekable;
use std::ops::Range;
use std::path::Path;
use std::vec::IntoIter;

use rune_highlights::{Highlighter, Lang, Token};

/// How long a line may be.
pub(crate) const LONGEST: usize = 1000;
/// How many bytes of code get colours. More would take a lot of memory for a moment.
const COLOURED: usize = 1 << 20;
/// How many lines show before and after a change.
const AROUND: usize = 3;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Lines {
    text: String,
    parts: Vec<Part>,
    lines: Vec<Line>,
}

/// What a part of a line is, such as a keyword. Its place is in the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) token: Token,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// It starts where the one before ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    side: Side,
    number: usize,
    /// Where it ends in the text, and among the parts.
    end: usize,
    parts_end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    /// Lines are left out before the next one. Its text says what that one is in, such as a function.
    Gap,
    Same,
    Added,
    Removed,
}

/// A line, as it shows.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Shown<'a> {
    pub(crate) side: Side,
    pub(crate) number: usize,
    pub(crate) text: &'a str,
    pub(crate) parts: &'a [Part],
}

/// The file before or after the change, while its lines are read in order.
struct Version {
    tokens: Peekable<IntoIter<(Range<usize>, Token)>>,
    /// Where the next line starts.
    at: usize,
}

impl Version {
    fn new<'a>(
        highlighter: &mut Highlighter,
        language: Lang,
        lines: impl Iterator<Item = &'a str>,
    ) -> Self {
        let mut text = String::new();
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }
        let tokens = highlighter.highlight(language, &text);
        Self {
            tokens: tokens.into_iter().peekable(),
            at: 0,
        }
    }

    /// What is `at` this place in the next line. The places only go up.
    fn token(&mut self, at: usize) -> Option<Token> {
        let at = self.at + at;
        while self.tokens.next_if(|(range, _)| range.end <= at).is_some() {}
        let (range, token) = self.tokens.peek()?;
        range.contains(&at).then_some(*token)
    }

    fn pass(&mut self, line: &str) {
        self.at += line.len() + 1;
    }
}

impl Lines {
    pub(crate) fn len(&self) -> usize {
        self.lines.len()
    }

    pub(crate) fn get(&self, at: usize) -> Option<Shown<'_>> {
        let line = self.lines.get(at)?;
        let before = at.checked_sub(1).map(|before| self.lines[before]);
        let (start, parts_start) = before.map_or((0, 0), |line| (line.end, line.parts_end));
        Some(Shown {
            side: line.side,
            number: line.number,
            text: &self.text[start..line.end],
            parts: &self.parts[parts_start..line.parts_end],
        })
    }

    /// `token` says what is at a place in the text.
    fn push(
        &mut self,
        side: Side,
        number: usize,
        text: &str,
        mut token: impl FnMut(usize) -> Option<Token>,
    ) {
        let (start, parts_start) = (self.text.len(), self.parts.len());
        let mut letters = text.char_indices();
        for (at, letter) in letters.by_ref().take(LONGEST) {
            let from = self.text.len() - start;
            match letter {
                letter if letter.is_control() && letter != '\t' => self.text.push('\u{fffd}'),
                letter => self.text.push(letter),
            }
            let Some(token) = token(at) else { continue };
            let end = self.text.len() - start;
            match self.parts[parts_start..].last_mut() {
                Some(part) if part.token == token && part.end == from => part.end = end,
                _ => self.parts.push(Part {
                    token,
                    start: from,
                    end,
                }),
            }
        }
        if letters.next().is_some() {
            self.text.push('…');
        }
        self.lines.push(Line {
            side,
            number,
            end: self.text.len(),
            parts_end: self.parts.len(),
        });
    }

    /// Those of a file that is new as a whole.
    pub(crate) fn all_new(text: &str, language: Lang) -> Self {
        let lines: Vec<_> = text.lines().map(|line| (Side::Added, line)).collect();
        Self::around_changes(&lines, language)
    }

    /// Those in what git says about one file. It has to say all lines, as what a line means can depend on
    /// any line before it.
    pub(crate) fn parse(said: &str, language: Lang) -> Self {
        let mut lines = Vec::new();
        let mut name = None;
        // git says a few things about the file first.
        let mut is_text = false;
        for line in said.lines() {
            if line.starts_with("diff --git ") {
                // A path that became a folder brings the files in there. One that became a link is in there
                // twice.
                if *name.get_or_insert(line) != line {
                    break;
                }
                is_text = false;
            } else if line.starts_with("@@ ") {
                is_text = true;
            } else if is_text {
                let side = match line.as_bytes().first() {
                    Some(b'+') => Side::Added,
                    Some(b'-') => Side::Removed,
                    Some(b' ') => Side::Same,
                    // It says that the last line has no end.
                    _ => continue,
                };
                lines.push((side, &line[1..]));
            }
        }
        Self::around_changes(&lines, language)
    }

    /// Leaves out what is far from a change.
    fn around_changes(all: &[(Side, &str)], language: Lang) -> Self {
        let mut highlighter = Highlighter::new();
        let mut version = |without| {
            let lines = all.iter().filter(|(side, _)| *side != without);
            Version::new(&mut highlighter, language, lines.map(|(_, text)| *text))
        };
        let (mut old, mut new) = (version(Side::Added), version(Side::Removed));

        let mut shows = vec![false; all.len()];
        for (at, _) in (all.iter().enumerate()).filter(|(_, (side, _))| *side != Side::Same) {
            let end = all.len().min(at + AROUND + 1);
            shows[at.saturating_sub(AROUND)..end].fill(true);
        }

        let mut lines = Self::default();
        let (mut old_number, mut new_number) = (1, 1);
        let mut within = "";
        let mut left_out = false;
        for (&(side, text), shows) in all.iter().zip(shows) {
            if shows && left_out {
                lines.push(Side::Gap, new_number, within, |_| None);
            }
            left_out = !shows;
            match side {
                _ if !shows => {}
                Side::Removed => lines.push(side, old_number, text, |at| old.token(at)),
                Side::Same | Side::Added => {
                    lines.push(side, new_number, text, |at| new.token(at));
                }
                Side::Gap => {}
            }
            if side != Side::Added {
                old_number += 1;
                old.pass(text);
                // As git does it, but for the languages that a repository names in its attributes.
                if text
                    .starts_with(|first: char| first.is_ascii_alphabetic() || "_$".contains(first))
                {
                    within = text.trim_end();
                }
            }
            if side != Side::Removed {
                new_number += 1;
                new.pass(text);
            }
        }
        lines
    }
}

/// The language of a file with `size` bytes to colour, by its name. A file with an unknown ending still gets the colours that most
/// languages have in common.
pub(crate) fn language(path: &Path, size: usize) -> Lang {
    if size > COLOURED {
        return Lang::PLAIN;
    }
    let name = path.file_name().and_then(OsStr::to_str);
    match path.extension().and_then(OsStr::to_str) {
        Some(ending) => Lang::from_name_or_auto(ending),
        // Such as Makefile.
        None => name.and_then(Lang::from_name).unwrap_or(Lang::PLAIN),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(lines: &Lines) -> Vec<Shown<'_>> {
        (0..lines.len()).filter_map(|at| lines.get(at)).collect()
    }

    /// The kinds of the parts of a line, with their text. Blanks belong to any part beside them.
    fn parts<'a>(line: &Shown<'a>) -> Vec<(&'static str, &'a str)> {
        let parts = line.parts.iter();
        parts
            .map(|part| (part.token.name(), line.text[part.start..part.end].trim()))
            .filter(|(_, text)| !text.is_empty())
            .collect()
    }

    #[test]
    fn a_line_that_looks_like_a_head_is_a_line() {
        let said = "--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n--- x\n+++ y\n\\ No newline\n+z\n";
        let lines = Lines::parse(said, Lang::PLAIN);
        let lines: Vec<_> = (all(&lines).iter())
            .map(|line| (line.side, line.number, line.text))
            .collect();
        assert_eq!(
            lines,
            [
                (Side::Removed, 1, "-- x"),
                (Side::Added, 1, "++ y"),
                (Side::Added, 2, "z")
            ]
        );
    }

    #[test]
    fn a_line_has_the_colours_of_the_whole_file() {
        let same = " \n".repeat(20);
        let said = format!("@@ -1 +1 @@\n fn a() {{\n /*\n{same}-let old\n+*/ let new\n");
        let lines = Lines::parse(&said, language(Path::new("a.rs"), 0));
        let lines = all(&lines);
        assert_eq!((lines[0].side, lines[0].text), (Side::Gap, "fn a() {"));
        // Only the new file ends the comment, far below its start.
        assert_eq!(parts(&lines[4]), [("comment", "let old")]);
        let new = parts(&lines[5]);
        assert_eq!(new[0], ("comment", "*/"));
        assert!(
            new[1].0.starts_with("keyword") && new[1].1 == "let",
            "{new:?}"
        );
    }

    #[test]
    fn colours_keep_their_place_beside_tabs_and_wide_letters() {
        let lines = Lines::all_new(
            "\tx = \"ü\u{1}😀\"; // é\n\tlet",
            language(Path::new("a.rs"), 0),
        );
        let lines = all(&lines);
        let first = parts(&lines[0]);
        assert!(first.contains(&("string", "\"ü\u{fffd}😀\"")), "{first:?}");
        assert_eq!(first.last(), Some(&("comment", "// é")));
        assert_eq!(parts(&lines[1])[0].1, "let");
    }

    #[test]
    fn a_line_that_is_cut_does_not_spoil_the_next() {
        let text = format!("let a = `{}`;\nlet b;", "x\u{2003}".repeat(LONGEST));
        let lines = Lines::all_new(&text, language(Path::new("a.ts"), 0));
        let lines = all(&lines);
        assert!(lines[0].text.ends_with('…'));
        assert!(lines[0].parts.last().unwrap().end < lines[0].text.len());
        assert_eq!(parts(&lines[1])[0].1, "let");
    }

    #[test]
    fn the_name_says_the_language() {
        let name = |path| language(Path::new(path), 0).name();
        assert_eq!(name("src/main.rs"), "rust");
        assert_eq!(name("in/Makefile"), "makefile");
        assert_eq!(name("a.prisma"), "auto");
        assert_eq!(language(Path::new("a.rs"), COLOURED + 1), Lang::PLAIN);
        for plain in ["notes.txt", "LICENSE", ".gitignore"] {
            assert_eq!(name(plain), "plain");
        }
    }
}
