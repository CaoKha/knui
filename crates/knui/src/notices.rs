//! Desktop notifications of agents that finish or need the user, while the window is not in front.

use std::time::Instant;

use knui_core::{Activity, PaneId};
use rune::AppHandle;
use rune_notify::Notification;

use crate::shell::State;
use crate::sidebar::{Agent, says, wants_user};

pub(crate) struct Notices {
    /// The agents that changed since then are news.
    looked: Instant,
    /// The agents that have a notification, and what it says.
    shown: Vec<(PaneId, Activity)>,
}

/// An agent that wants the user from now on.
pub(crate) struct News {
    pane: PaneId,
    activity: Activity,
    notice: Notification,
}

/// Makes a click on a notification show its agent.
pub(crate) fn prepare(app: AppHandle<State>) {
    rune_notify::on_click(move |click| {
        if let Ok(pane) = click.id.parse() {
            app.update(move |s, tx| s.go(PaneId(pane), tx));
        }
        // The desktop lets only the holder of its token come to the front.
        match click.activation_token() {
            Some(token) => app.activate(token),
            None => app.open(),
        }
    });
    rune_notify::prepare();
}

impl Notices {
    pub(crate) fn new() -> Self {
        Self {
            looked: Instant::now(),
            shown: Vec::new(),
        }
    }

    pub(crate) fn news<'a>(&self, agents: impl Iterator<Item = Agent<'a>>) -> Vec<News> {
        let news = agents
            .filter(|agent| agent.since > Some(self.looked) && wants_user(agent.activity))
            .map(|agent| News {
                pane: agent.pane,
                activity: agent.activity,
                notice: Notification::new(agent.pane.0.to_string(), agent.title).body(format!(
                    "{} · {}",
                    says(agent.activity),
                    agent.space
                )),
            });
        news.collect()
    }

    /// The agents whose notification says what is not so any more.
    pub(crate) fn outdated(&self, now: impl Fn(PaneId) -> Option<Activity>) -> Vec<PaneId> {
        let shown = self.shown.iter();
        let outdated = shown.filter(|(pane, told)| is_outdated(*told, now(*pane)));
        outdated.map(|(pane, _)| *pane).collect()
    }

    pub(crate) fn update(&mut self, news: Vec<News>, outdated: Vec<PaneId>) {
        self.looked = Instant::now();
        for pane in outdated {
            self.shown.retain(|(shown, _)| *shown != pane);
            remove(pane);
        }
        for news in news {
            // It takes the place of the one before.
            self.shown.retain(|(pane, _)| *pane != news.pane);
            if rune_notify::post(&news.notice) {
                self.shown.push((news.pane, news.activity));
            }
        }
    }

    /// The user is back at the window.
    pub(crate) fn clear(&mut self) {
        for (pane, _) in self.shown.drain(..) {
            remove(pane);
        }
    }
}

fn remove(pane: PaneId) {
    rune_notify::remove(&[&pane.0.to_string()]);
}

/// `now` is None if the agent ended. What it finished or failed at is still worth knowing then.
fn is_outdated(told: Activity, now: Option<Activity>) -> bool {
    match now {
        Some(Activity::Working) => true,
        Some(Activity::Idle) | None => told == Activity::Blocked,
        // It has news of its own.
        Some(Activity::Blocked | Activity::Error | Activity::Done) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_goes_with_its_agent_but_a_result_stays() {
        for now in [None, Some(Activity::Idle)] {
            assert!(is_outdated(Activity::Blocked, now));
            assert!(!is_outdated(Activity::Done, now));
            assert!(!is_outdated(Activity::Error, now));
        }
        assert!(is_outdated(Activity::Done, Some(Activity::Working)));
        assert!(!is_outdated(Activity::Blocked, Some(Activity::Blocked)));
    }
}
