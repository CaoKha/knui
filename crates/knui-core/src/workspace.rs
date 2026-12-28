//! The layout and its terminals. Each change of the layout is saved, and knui-server then starts and ends
//! what it asks for. So a crash at any point leaves a layout that says what still has to be done.

use std::collections::HashMap;
use std::mem::take;

use crate::wire;
use crate::{Layout, PaneId, Space, State, Terminal};

pub struct Workspace {
    layout: Layout,
    /// As the server last told.
    terminals: HashMap<PaneId, Terminal>,
    /// Counts the changes of the layout.
    changes: u64,
    link: Link,
    /// Whose programs the user wants to start again, until the server can be asked.
    restarts: Vec<PaneId>,
}

/// Whether the server can be asked, and which change of the layout it has.
#[derive(Clone, Copy, PartialEq)]
enum Link {
    Down,
    Unsaved,
    Saving(u64),
    /// It has this one, or can't save it. Then only another change is worth a try.
    Heard(u64),
}

impl Workspace {
    pub(crate) fn new(layout: Layout) -> Self {
        Self {
            layout,
            terminals: HashMap::new(),
            changes: 0,
            link: Link::Down,
            restarts: Vec::new(),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The layout, to change it.
    pub fn change(&mut self) -> &mut Layout {
        self.changes += 1;
        &mut self.layout
    }

    /// None while it hasn't started yet.
    pub fn terminal(&self, pane: PaneId) -> Option<&Terminal> {
        self.terminals.get(&pane)
    }

    /// Whether its program runs, and can be shown.
    pub fn is_running(&self, pane: PaneId) -> bool {
        let state = self
            .terminals
            .get(&pane)
            .map(|terminal| &terminal.known.state);
        self.link != Link::Down && matches!(state, Some(State::Running { .. }))
    }

    /// Starts the command of a pane again, if it ended or failed.
    pub fn restart(&mut self, pane: PaneId) {
        self.restarts.push(pane);
    }

    /// The programs that would end with a space.
    pub fn at_work(&self, space: &Space) -> Vec<String> {
        let panes = space.tabs().iter().flat_map(|tab| tab.root().panes());
        let terminals = panes.filter_map(|pane| self.terminals.get(&pane.id));
        terminals.flat_map(Terminal::at_work).collect()
    }

    /// Whether the server has done everything that the layout says.
    pub fn is_settled(&self) -> bool {
        let starts = |pane: PaneId| {
            let terminal = self.terminals.get(&pane);
            terminal.is_none_or(|terminal| terminal.known.state == State::Starting)
        };
        self.link == Link::Heard(self.changes)
            && self.layout.closing().is_empty()
            && !self.layout.terminals().any(|(pane, ..)| starts(pane))
    }

    /// These are all terminals of the server. A running program without a pane gets one, and is never just
    /// ended: the layout can be lost.
    pub(crate) fn connected(&mut self, terminals: Vec<(PaneId, wire::Terminal)>) {
        self.link = Link::Unsaved;
        let mut before = take(&mut self.terminals);
        for (pane, known) in terminals {
            let has_place =
                self.layout.pane(pane).is_some() || self.layout.closing().contains(&pane);
            match known.state {
                _ if has_place => {}
                State::Starting | State::Running { .. } => {
                    let (command, folder) = (known.command.clone(), known.folder.clone());
                    self.change().adopt(pane, command, folder);
                }
                State::Ended { .. } | State::Failed(_) => self.change().remove(pane),
            }
            if let Some(terminal) = before.remove(&pane) {
                self.terminals.insert(pane, terminal);
            }
            self.update(pane, known);
        }
    }

    pub(crate) fn disconnected(&mut self) {
        self.link = Link::Down;
    }

    pub(crate) fn changed(&mut self, terminals: Vec<(PaneId, Option<wire::Terminal>)>) {
        for (pane, known) in terminals {
            if let Some(known) = known {
                self.update(pane, known);
                continue;
            }
            self.terminals.remove(&pane);
            if self.layout.closing().contains(&pane) {
                self.change().closed(pane);
            }
        }
    }

    /// A pane goes when its program ends well. A shell always does when it ends by itself, as its code is
    /// that of the last command.
    fn update(&mut self, pane: PaneId, known: wire::Terminal) {
        if let State::Ended { code: Some(code) } = known.state
            && let Some(open) = self.layout.pane(pane)
            && (open.command.is_empty() || code == 0)
        {
            self.change().close(pane);
        }
        match self.terminals.get_mut(&pane) {
            Some(terminal) => terminal.update(known),
            None => {
                let terminal = Terminal { known, since: None };
                self.terminals.insert(pane, terminal);
            }
        }
    }

    /// The server answered to the last save.
    pub(crate) fn saved(&mut self) {
        if let Link::Saving(changes) = self.link {
            self.link = Link::Heard(changes);
        }
    }

    /// What to start again, if the server can be asked.
    pub(crate) fn take_restarts(&mut self) -> Vec<PaneId> {
        match self.link {
            Link::Down => Vec::new(),
            _ => take(&mut self.restarts),
        }
    }

    /// The layout as JSON, if the server has to save it now.
    pub(crate) fn next_save(&mut self) -> Option<String> {
        match self.link {
            Link::Down | Link::Saving(_) => return None,
            Link::Heard(changes) if changes == self.changes => return None,
            Link::Heard(_) | Link::Unsaved => {}
        }
        self.link = Link::Saving(self.changes);
        Some(serde_json::to_string(&self.layout).expect("a layout has only text keys"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Activity, Status};

    fn terminal(state: State) -> wire::Terminal {
        wire::Terminal {
            state,
            ..wire::Terminal::default()
        }
    }

    fn running() -> wire::Terminal {
        terminal(State::Running { pid: 7 })
    }

    fn agent() -> Vec<String> {
        vec!["agent".into()]
    }

    fn save(workspace: &mut Workspace) {
        assert!(workspace.next_save().is_some());
        assert_eq!(workspace.next_save(), None, "one at a time");
        workspace.saved();
        assert_eq!(workspace.next_save(), None);
    }

    #[test]
    fn a_closed_pane_is_only_forgotten_once_its_program_is_gone() {
        let mut workspace = Workspace::new(Layout::default());
        let pane = workspace
            .change()
            .open_space("a".into(), "/".into(), agent());
        assert_eq!(workspace.next_save(), None, "nobody is there");
        workspace.connected(Vec::new());
        save(&mut workspace);
        assert!(!workspace.is_settled());
        // Closed before the server said that it started.
        workspace.change().close(pane);
        save(&mut workspace);
        workspace.changed(vec![(pane, Some(running()))]);
        assert!(workspace.layout().closing().contains(&pane));
        assert_eq!(workspace.next_save(), None);
        workspace.changed(vec![(pane, None)]);
        assert!(workspace.layout().closing().is_empty());
        save(&mut workspace);
        assert!(workspace.is_settled());
        assert_eq!(workspace.layout().panes().count(), 0);
    }

    #[test]
    fn everything_is_saved_again_after_a_lost_connection() {
        let mut workspace = Workspace::new(Layout::default());
        workspace.connected(Vec::new());
        let pane = workspace
            .change()
            .open_space("a".into(), "/".into(), agent());
        assert!(workspace.next_save().is_some());
        workspace.disconnected();
        // This came too late.
        workspace.saved();
        assert_eq!(workspace.next_save(), None);
        workspace.connected(vec![(pane, running())]);
        assert!(workspace.is_running(pane));
        save(&mut workspace);
        assert!(workspace.is_settled());
        workspace.disconnected();
        assert!(!workspace.is_running(pane));
    }

    #[test]
    fn an_agent_that_changed_during_a_lost_connection_changed_now() {
        let says = |activity: Activity| {
            let status = Some(Status {
                activity,
                app: None,
            });
            wire::Terminal {
                status,
                ..running()
            }
        };
        let mut layout = Layout::default();
        let pane = layout.open_space("a".into(), "/".into(), agent());
        let mut workspace = Workspace::new(layout);
        let mut since = |activity: Activity| {
            workspace.connected(vec![(pane, says(activity))]);
            workspace.terminal(pane).unwrap().since
        };
        assert_eq!(since(Activity::Working), None);
        assert_eq!(since(Activity::Working), None);
        let changed = since(Activity::Blocked);
        assert!(changed.is_some());
        assert_eq!(since(Activity::Blocked), changed);
    }

    #[test]
    fn a_program_without_a_pane_gets_one() {
        let ended = terminal(State::Ended { code: Some(1) });
        let mut workspace = Workspace::new(Layout::default());
        workspace.connected(vec![(PaneId(5), running()), (PaneId(6), ended)]);
        let panes: Vec<PaneId> = workspace.layout().panes().map(|pane| pane.id).collect();
        assert_eq!(panes, [PaneId(5)]);
        assert_eq!(workspace.layout().closing(), [PaneId(6)]);
        let new = workspace
            .change()
            .open_space("a".into(), "/".into(), agent());
        assert_eq!(new, PaneId(7), "or its program would never start");
    }

    #[test]
    fn a_program_starts_again_once_the_server_is_back() {
        let mut layout = Layout::default();
        let pane = layout.open_space("a".into(), "/".into(), agent());
        let mut workspace = Workspace::new(layout);
        workspace.restart(pane);
        assert!(workspace.take_restarts().is_empty());
        workspace.connected(vec![(pane, terminal(State::Ended { code: Some(1) }))]);
        assert_eq!(workspace.take_restarts(), [pane]);
        assert!(workspace.take_restarts().is_empty());
    }

    #[test]
    fn a_pane_stays_only_when_its_program_failed() {
        let mut layout = Layout::default();
        let mut open = |command| layout.open_space("a".into(), "/".into(), command);
        let [good, bad, killed, shell] = [agent(), agent(), Vec::new(), Vec::new()].map(&mut open);
        let mut workspace = Workspace::new(layout);
        let codes = [
            (good, Some(0)),
            (bad, Some(3)),
            (killed, None),
            (shell, Some(130)),
        ];
        let ended = codes.map(|(pane, code)| (pane, Some(terminal(State::Ended { code }))));
        workspace.connected(Vec::new());
        workspace.changed(ended.into());
        let panes: Vec<PaneId> = workspace.layout().panes().map(|pane| pane.id).collect();
        assert_eq!(panes, [bad, killed]);
        assert_eq!(workspace.layout().closing(), [good, shell]);
    }
}
