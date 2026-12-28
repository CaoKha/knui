//! What a terminal needs to go on after the server died: a snapshot of it, and what happened since. It is
//! in two files that only exist in memory, and systemd keeps those open. While one gets the next snapshot,
//! the other one still counts.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;

use rustix::fs::{MemfdFlags, memfd_create};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::Size;
use crate::wire::Terminal;

/// The first bytes of a file with a snapshot. To change when a snapshot of the last version can't be read
/// any more: a test here tells.
const FORMAT: [u8; 8] = *b"knui   3";
/// [`FORMAT`], the number of the snapshot, and its length.
const HEADER: usize = 3 * size_of::<u64>();
/// How much can happen before there is a new snapshot, unless the last one is longer than this.
const LONG: u64 = 1 << 20;

pub(super) struct Memory {
    files: [File; 2],
    current: usize,
    /// Of the current snapshot. Later ones have higher ones.
    number: u64,
    /// How long the current file is, and how much of that is the snapshot.
    end: u64,
    snapshot: u64,
}

/// One thing that happened.
#[derive(Debug, PartialEq)]
pub(super) enum Record<'a> {
    /// The program wrote this.
    Output(&'a [u8]),
    Note(Note<'a>),
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(super) enum Note<'a> {
    /// What the app hears about the terminal is this now.
    Is(Cow<'a, Terminal>),
    Resized(Size),
    /// The program gets the answers to everything that it asked so far.
    Answered,
    /// A new server reads this. If that is noted often, it makes the server crash.
    Read,
}

/// What a new server finds.
pub(super) struct Found<T> {
    pub(super) snapshot: T,
    /// For [`records`].
    pub(super) since: Vec<u8>,
}

impl Memory {
    pub(super) fn new() -> io::Result<Self> {
        let file = || io::Result::Ok(File::from(memfd_create("knui", MemfdFlags::CLOEXEC)?));
        Ok(Self {
            files: [file()?, file()?],
            current: 0,
            number: 0,
            end: 0,
            snapshot: 0,
        })
    }

    pub(super) fn files(&self) -> &[File; 2] {
        &self.files
    }

    /// Finds nothing if there is no snapshot, or one of another version. Then the next one goes there.
    pub(super) fn open<T: DeserializeOwned>(
        files: [OwnedFd; 2],
    ) -> io::Result<(Self, Option<Found<T>>)> {
        let mut memory = Self {
            files: files.map(File::from),
            current: 0,
            number: 0,
            end: 0,
            snapshot: 0,
        };
        let mut newest = None;
        for (at, file) in memory.files.iter_mut().enumerate() {
            let mut bytes = Vec::new();
            file.rewind()?;
            file.read_to_end(&mut bytes)?;
            if let Some((number, length)) = header(&bytes)
                && number > memory.number
            {
                (memory.current, memory.number) = (at, number);
                newest = Some((length, bytes));
            }
        }
        let Some((length, mut bytes)) = newest else {
            return Ok((memory, None));
        };
        let since = bytes.split_off(HEADER + length);
        let Ok(snapshot) = postcard::from_bytes(&bytes[HEADER..]) else {
            return Ok((memory, None));
        };
        let known: usize = split(&since).map(|(_, length)| length).sum();
        memory.snapshot = bytes.len() as u64;
        memory.end = memory.snapshot + known as u64;
        // The last server can have died while it wrote. The rest of that must not follow what comes next.
        memory.files[memory.current].set_len(memory.end)?;
        Ok((memory, Some(Found { snapshot, since })))
    }

    /// Starts again with a new snapshot.
    pub(super) fn save(&mut self, snapshot: &impl Serialize) -> io::Result<()> {
        let bytes = postcard::to_extend(snapshot, vec![0; HEADER]).map_err(io::Error::other)?;
        let (next, number) = (1 - self.current, self.number + 1);
        let file = &self.files[next];
        // It doesn't count until it has its header, which comes last.
        file.set_len(0)?;
        file.write_all_at(&bytes, 0)?;
        let length = (bytes.len() - HEADER) as u64;
        let header = [FORMAT, number.to_le_bytes(), length.to_le_bytes()];
        file.write_all_at(&header.concat(), 0)?;
        self.files[self.current].set_len(0)?;
        (self.current, self.number) = (next, number);
        (self.end, self.snapshot) = (bytes.len() as u64, bytes.len() as u64);
        Ok(())
    }

    /// Whether it is time for a new snapshot.
    pub(super) fn is_long(&self) -> bool {
        self.end - self.snapshot > LONG.max(self.snapshot)
    }

    pub(super) fn output(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.add(0, bytes)
    }

    pub(super) fn note(&mut self, note: &Note<'_>) -> io::Result<()> {
        self.add(1, &postcard::to_stdvec(note).map_err(io::Error::other)?)
    }

    fn add(&mut self, kind: u8, bytes: &[u8]) -> io::Result<()> {
        let mut record = Vec::with_capacity(5 + bytes.len());
        record.push(kind);
        record.extend((bytes.len() as u32).to_le_bytes());
        record.extend(bytes);
        self.files[self.current].write_all_at(&record, self.end)?;
        self.end += record.len() as u64;
        Ok(())
    }
}

/// The number and the length of the snapshot, if there is a whole one of this version.
fn header(bytes: &[u8]) -> Option<(u64, usize)> {
    let (words, _) = bytes.get(..HEADER)?.as_chunks::<8>();
    let [format, number, length] = *words else {
        return None;
    };
    let length = usize::try_from(u64::from_le_bytes(length)).ok()?;
    let is_whole = format == FORMAT && bytes.len() - HEADER >= length;
    is_whole.then(|| (u64::from_le_bytes(number), length))
}

/// What happened since the snapshot, in order.
pub(super) fn records(since: &[u8]) -> impl Iterator<Item = Record<'_>> {
    split(since).map(|(record, _)| record)
}

/// Each record and its length, up to one that isn't whole.
fn split(mut bytes: &[u8]) -> impl Iterator<Item = (Record<'_>, usize)> {
    std::iter::from_fn(move || {
        let (&kind, rest) = bytes.split_first()?;
        let (length, rest) = rest.split_first_chunk()?;
        let length = u32::from_le_bytes(*length) as usize;
        let (record, rest) = rest.split_at_checked(length)?;
        let record = match kind {
            0 => Record::Output(record),
            _ => Record::Note(postcard::from_bytes(record).ok()?),
        };
        bytes = rest;
        Some((record, 5 + length))
    })
}

#[cfg(test)]
mod tests {
    use std::hash::Hasher;

    use knui_terminal::Theme;

    use super::*;
    use crate::Colour;
    use crate::wire::{Activity, Agent, Foreground, State, Status};

    fn copy(memory: &Memory) -> [OwnedFd; 2] {
        let files = memory.files.each_ref();
        files.map(|file| file.try_clone().unwrap().into())
    }

    fn open(memory: &Memory) -> (Memory, Option<Found<String>>) {
        Memory::open(copy(memory)).unwrap()
    }

    #[test]
    fn a_new_server_finds_what_the_last_one_wrote() {
        let mut memory = Memory::new().unwrap();
        assert!(open(&memory).1.is_none());
        memory.save(&"first").unwrap();
        memory.output(b"lost with the next snapshot").unwrap();
        memory.save(&"second").unwrap();
        memory.output(b"one").unwrap();
        memory.note(&Note::Answered).unwrap();
        let whole = memory.end;
        memory.output(&[0; 100]).unwrap();
        memory.files[memory.current].set_len(whole + 90).unwrap();

        let (mut memory, found) = open(&memory);
        let found = found.unwrap();
        assert_eq!(found.snapshot, "second");
        let expected = [Record::Output(b"one"), Record::Note(Note::Answered)];
        assert!(records(&found.since).eq(expected));
        memory.output(b"two").unwrap();
        let found = open(&memory).1.unwrap();
        let expected = [
            Record::Output(b"one"),
            Record::Note(Note::Answered),
            Record::Output(b"two"),
        ];
        assert!(records(&found.since).eq(expected));

        // A server that died while it wrote the next snapshot.
        let next = &memory.files[1 - memory.current];
        next.write_all_at(&[0; 100], 0).unwrap();
        let (mut memory, found) = open(&memory);
        assert_eq!(found.unwrap().snapshot, "second");
        memory.save(&"third").unwrap();
        assert_eq!(open(&memory).1.unwrap().snapshot, "third");
    }

    #[test]
    fn a_snapshot_of_the_last_version_can_be_read() {
        let mut terminal = knui_terminal::Terminal::new(Size::new(20, 3), 10, Theme::default());
        let text =
            "one\r\n\x1b[1;38;2;1;2;3mtwo\x1b[m e\u{301}\r\n\x1b[?1049h\x1b[?2004h日本\x1b]0;t";
        assert_eq!(terminal.write(text.as_bytes()), b"");
        let facts = Terminal {
            command: vec!["cat".into()],
            folder: "/".into(),
            state: State::Running { pid: 1 },
            status: Some(Status {
                activity: Activity::Working,
                app: Some("app".into()),
            }),
            title: "title".into(),
            foreground: Some(Foreground {
                pid: 2,
                name: "name".into(),
                folder: "/tmp".into(),
            }),
            agent: Some(Box::new(Agent {
                pid: 2,
                started: 7,
                command: vec!["agent".into()],
                folder: "/tmp".into(),
            })),
        };
        let other = Terminal {
            state: State::Ended { code: Some(3) },
            ..Terminal::default()
        };
        let notes = [
            Note::Is(Cow::Borrowed(&other)),
            Note::Resized(Size::new(1, 2)),
            Note::Answered,
            Note::Read,
        ];
        let failed = State::Failed("why".into());
        let all = ((terminal, Colour([4, 5, 6])), &facts, notes, failed);
        let mut hasher = rustc_hash::FxHasher::default();
        hasher.write(&postcard::to_stdvec(&all).unwrap());
        let now = hasher.finish();
        assert_eq!(
            now, 6610183814443782861,
            "set this number, and raise the one in FORMAT"
        );
    }
}
