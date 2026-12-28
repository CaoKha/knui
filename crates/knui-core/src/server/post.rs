//! Messages between the threads of the server, for ones that wait for files too.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::io::Errno;

/// The way to an [`Inbox`]. It never waits, so two threads can't wait for each other.
pub(super) struct Post<T> {
    messages: Sender<T>,
    bell: Arc<OwnedFd>,
}

impl<T> Clone for Post<T> {
    fn clone(&self) -> Self {
        Self {
            messages: self.messages.clone(),
            bell: Arc::clone(&self.bell),
        }
    }
}

pub(super) struct Inbox<T> {
    messages: Receiver<T>,
    bell: Arc<OwnedFd>,
}

pub(super) fn post<T>() -> io::Result<(Post<T>, Inbox<T>)> {
    let bell = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?);
    let (sender, receiver) = mpsc::channel();
    let post = Post {
        messages: sender,
        bell: Arc::clone(&bell),
    };
    let inbox = Inbox {
        messages: receiver,
        bell,
    };
    Ok((post, inbox))
}

impl<T> Post<T> {
    /// Nobody reads it once that thread is gone.
    pub(super) fn send(&self, message: T) {
        let _ = self.messages.send(message);
        // It only fails when it has rung very often already.
        let _ = rustix::io::write(&self.bell, &1_u64.to_ne_bytes());
    }
}

impl<T> Inbox<T> {
    /// Ready when there are messages.
    pub(super) fn watch(&self) -> (BorrowedFd<'_>, PollFlags) {
        (self.bell.as_fd(), PollFlags::IN)
    }

    /// All that came. The bell stops first, so a message that comes now rings it again.
    pub(super) fn take(&self) -> impl Iterator<Item = T> {
        let _ = rustix::io::read(&self.bell, &mut [0; 8]);
        self.messages.try_iter()
    }
}

/// Waits until one of these is ready, or for that long. Returns which ones are, in the same order.
pub(super) fn wait(
    files: &[Option<(BorrowedFd<'_>, PollFlags)>],
    until: Option<Instant>,
) -> io::Result<Vec<bool>> {
    let watched = files.iter().flatten();
    let mut watched: Vec<PollFd<'_>> = watched
        .map(|(file, events)| PollFd::from_borrowed_fd(*file, *events))
        .collect();
    let left = until.map(|until| until.saturating_duration_since(Instant::now()));
    let left = left.map(|left| Timespec::try_from(left).expect("a wait is short"));
    match poll(&mut watched, left.as_ref()) {
        Ok(_) | Err(Errno::INTR) => {}
        Err(error) => return Err(error.into()),
    }
    let mut ready = watched.iter().map(|file| !file.revents().is_empty());
    let ready = files
        .iter()
        .map(|file| file.is_some() && ready.next() == Some(true));
    Ok(ready.collect())
}
