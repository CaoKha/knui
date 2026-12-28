//! A thread that reads something slow, so the window never waits for it.

use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;

use rune::Waker;

/// It ends with this.
pub(crate) struct Reader<Question, Answer> {
    questions: SyncSender<Question>,
    answers: Receiver<Answer>,
}

impl<Question: Send + 'static, Answer: Send + 'static> Reader<Question, Answer> {
    /// Calls `wake` after each answer.
    pub(crate) fn start(wake: Waker, read: fn(Question) -> Answer) -> Self {
        let (questions, asked) = mpsc::sync_channel(1);
        let (to, answers) = mpsc::sync_channel(1);
        thread::spawn(move || {
            for question in asked {
                if to.send(read(question)).is_err() {
                    break;
                }
                wake();
            }
        });
        Self { questions, answers }
    }

    /// Whoever has the other ends is the thread.
    #[cfg(test)]
    pub(crate) fn fake() -> (Self, Receiver<Question>, SyncSender<Answer>) {
        let (questions, asked) = mpsc::sync_channel(1);
        let (to, answers) = mpsc::sync_channel(1);
        (Self { questions, answers }, asked, to)
    }

    /// Returns whether it can take the question: not while another one waits.
    pub(crate) fn ask(&self, question: Question) -> bool {
        self.questions.try_send(question).is_ok()
    }

    pub(crate) fn answer(&self) -> Option<Answer> {
        self.answers.try_recv().ok()
    }
}
