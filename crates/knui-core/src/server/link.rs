//! A connection of the app. Nothing here waits.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;

use rustix::event::PollFlags;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::wire;

/// How much is read at once.
const PIECE: usize = 1 << 16;

pub(super) struct Link {
    stream: UnixStream,
    unread: VecDeque<u8>,
    unsent: VecDeque<u8>,
    /// Nothing more can be read.
    ended: bool,
}

impl Link {
    pub(super) fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            unread: VecDeque::new(),
            unsent: VecDeque::new(),
            ended: false,
        })
    }

    pub(super) fn watch(&self) -> (BorrowedFd<'_>, PollFlags) {
        (self.stream.as_fd(), PollFlags::IN | unsent(&self.unsent))
    }

    /// Reads and writes what is possible now.
    pub(super) fn serve(&mut self) {
        self.flush();
        let mut piece = [0; PIECE];
        while !self.ended {
            match self.stream.read(&mut piece) {
                Ok(0) => self.ended = true,
                Ok(count) => self.unread.extend(&piece[..count]),
                Err(error) if is_for_later(&error) => return,
                Err(_) => self.ended = true,
            }
        }
    }

    /// The next message, if all of it has come. An error means that no more will come.
    pub(super) fn next<T: DeserializeOwned>(&mut self) -> io::Result<Option<T>> {
        let Some((message, length)) = wire::first(self.unread.make_contiguous())? else {
            return match self.ended {
                true => Err(ErrorKind::UnexpectedEof.into()),
                false => Ok(None),
            };
        };
        self.unread.drain(..length);
        self.unread.shrink_to(PIECE);
        Ok(Some(message))
    }

    pub(super) fn send(&mut self, message: &impl Serialize) {
        self.unsent
            .extend(wire::encode(message).expect("a message is shorter than 4 GB"));
        self.flush();
    }

    /// Who doesn't listen any more can still have said something, so that isn't the end.
    fn flush(&mut self) {
        if flush(&mut self.unsent, |bytes| self.stream.write(bytes)).is_err() {
            self.unsent.clear();
        }
    }
}

/// What to wait for when these bytes are still to be written.
pub(super) fn unsent(bytes: &VecDeque<u8>) -> PollFlags {
    if bytes.is_empty() {
        PollFlags::empty()
    } else {
        PollFlags::OUT
    }
}

/// Writes as much as is possible now, and takes that away.
pub(super) fn flush(
    bytes: &mut VecDeque<u8>,
    mut write: impl FnMut(&[u8]) -> io::Result<usize>,
) -> io::Result<()> {
    while !bytes.is_empty() {
        match write(bytes.as_slices().0) {
            Ok(count) => drop(bytes.drain(..count)),
            Err(error) if is_for_later(&error) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    bytes.shrink_to(PIECE);
    Ok(())
}

pub(super) fn is_for_later(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}
