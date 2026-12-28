//! The app's side of a terminal on screen. Two threads read and write, so the window never waits.

use std::io::{self, BufReader};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::wire::{self, FromView, Hello};
use crate::{Input, News, PaneId, Size};

type Wake = Arc<dyn Fn() + Send + Sync>;

/// Ends its connection when it is dropped. The program runs on.
pub struct Viewer {
    // Not bounded, as the window must never wait. Only a person fills it.
    inbox: Sender<FromView>,
    news: Arc<Mutex<Option<News>>>,
}

const UNPOISONED: &str = "no thread panics while it has the lock";

impl Viewer {
    /// Calls `wake` each time there is news.
    pub fn open(pane: PaneId, size: Size, wake: Wake) -> Self {
        let (inbox, messages) = mpsc::channel();
        let news = Arc::default();
        let heard = Arc::clone(&news);
        thread::spawn(move || {
            if let Err(error) = connect(pane, size, &messages, &heard, &wake) {
                end(&heard, &wake, &error);
            }
        });
        Self { inbox, news }
    }

    pub fn send(&self, input: Input) {
        // Nobody listens once it has ended.
        let _ = self.inbox.send(FromView::Input(input));
    }

    /// What came since the last time. The next one only comes after this.
    pub fn news(&self) -> Option<News> {
        let news = self.news.lock().expect(UNPOISONED).take()?;
        let _ = self.inbox.send(FromView::Taken);
        Some(news)
    }
}

/// Sends what the app says until it closes the view.
fn connect(
    pane: PaneId,
    size: Size,
    messages: &Receiver<FromView>,
    news: &Arc<Mutex<Option<News>>>,
    wake: &Wake,
) -> io::Result<()> {
    let mut stream = UnixStream::connect(wire::socket())?;
    wire::send(&mut stream, &Hello::View { pane, size })?;
    let (from, news, wake) = (stream.try_clone()?, Arc::clone(news), Arc::clone(wake));
    thread::spawn(move || read(from, &news, &wake));
    // After an error the reader says why.
    let sent = |message| wire::send(&mut stream, &message).is_ok();
    let _ = messages.iter().all(sent);
    let _ = stream.shutdown(Shutdown::Both);
    Ok(())
}

fn read(from: UnixStream, news: &Mutex<Option<News>>, wake: &Wake) {
    let mut from = BufReader::new(from);
    loop {
        match wire::receive::<News>(&mut from) {
            Ok(newer) => {
                let mut news = news.lock().expect(UNPOISONED);
                news.get_or_insert_default().add(newer);
            }
            Err(error) => return end(news, wake, &error),
        }
        wake();
    }
}

fn end(news: &Mutex<Option<News>>, wake: &Wake, why: &io::Error) {
    let mut last = news.lock().expect(UNPOISONED);
    last.get_or_insert_default()
        .ended
        .get_or_insert_with(|| format!("knui-server doesn't answer: {why}"));
    drop(last);
    wake();
}
