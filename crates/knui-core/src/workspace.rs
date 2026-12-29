//! The layout and its terminals. Each change of the layout is saved, and knui-server then starts and ends
//! what it asks for. So a crash at any point leaves a layout that says what still has to be done.

use std::collections::HashMap;
use std::fs;
use std::mem::take;

use crate::project::{name, project};
use crate::wire;
use crate::{Layout, Pane, PaneId, Space, State, Terminal};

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

    /// These are all terminals of the server.
    pub(crate) fn connected(&mut self, terminals: Vec<(PaneId, wire::Terminal)>) {
        self.link = Link::Unsaved;
        let mut before = take(&mut self.terminals);
        for (pane, known) in terminals {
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

    /// A terminal without a pane gets one, and is never just ended: a script can have started it, or the
    /// layout can be lost. A pane goes when its program ends well, or when a script ended it. A shell always
    /// does when it ends by itself, as its code is that of the last command.
    fn update(&mut self, pane: PaneId, known: wire::Terminal) {
        if self.layout.pane(pane).is_none() && !self.layout.closing().contains(&pane) {
            let (command, folder) = (known.command.clone(), known.folder.clone());
            self.change().adopt(pane, command, folder);
        }
        let ends_well = |open: &Pane| match known.state {
            State::Ended { code: Some(code) } => open.command.is_empty() || code == 0,
            State::Killed => true,
            State::Ended { code: None }
            | State::Starting
            | State::Running { .. }
            | State::Failed(_) => false,
        };
        if self.layout.pane(pane).is_some_and(ends_well) {
            self.change().close(pane);
        }
        match self.terminals.get_mut(&pane) {
            Some(terminal) => terminal.update(known),
            None => {
                self.terminals.insert(pane, Terminal::new(known));
            }
        }
        self.follow(pane);
    }

    /// Moves a space to the project that the user goes to with a shell in it. In a folder of the same one it
    /// stays as it is.
    fn follow(&mut self, pane: PaneId) {
        let Some(space) = self.layout.space_of(pane) else {
            return;
        };
        let panes = space.tabs().iter().flat_map(|tab| tab.root().panes());
        // A space with one shell belongs where that is, also if it went there before the app was here.
        let alone = panes.count() == 1;
        let terminal = self.terminals.get_mut(&pane);
        let Some(to) = terminal.and_then(|terminal| terminal.moved(alone)) else {
            return;
        };
        let from = fs::canonicalize(space.folder());
        let stays = from.is_ok_and(|from| project(&from) == to);
        // The shell can be in a folder that is deleted.
        if !stays
            && to.is_dir()
            && let Some(folder) = to.to_str()
        {
            self.changes += 1;
            self.layout.move_space(pane, name(to), folder.to_owned());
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
    use crate::wire::{Activity, Foreground, Status};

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
    fn a_space_follows_its_shell_to_another_project() {
        let root = std::env::temp_dir().join(format!("knui-follow-{}", std::process::id()));
        for folder in ["old/.git", "old/src", "new/.git", "new/src"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let folder = |name: &str| root.join(name).to_str().unwrap().to_owned();
        let runs = |pid, name: &str| wire::Terminal {
            foreground: Some(Foreground {
                pid,
                name: "a program".into(),
                folder: root.join(name),
            }),
            ..running()
        };
        let mut workspace = Workspace::new(Layout::default());
        let first = workspace
            .change()
            .open_space("mine".into(), folder("old/src"), Vec::new());
        let mut after = |pane, pid, to| {
            workspace.update(pane, runs(pid, to));
            let space = &workspace.layout.spaces()[0];
            (space.name.clone(), space.folder().to_owned())
        };
        let stays = ("mine".to_owned(), root.join("old/src"));
        assert_eq!(after(first, 7, "old/src"), stays);
        assert_eq!(after(first, 7, "old"), stays, "the same repository");
        assert_eq!(after(first, 8, "new"), stays, "not its shell");
        let new = ("new".to_owned(), root.join("new"));
        assert_eq!(after(first, 7, "new/src"), new);
        // In no repository.
        let plain = ("usr".to_owned(), "/usr".into());
        assert_eq!(after(first, 7, "/usr"), plain);
        assert_eq!(after(first, 7, "/gone"), plain, "a deleted folder");

        let second = workspace.change().open_tab(first, Vec::new()).unwrap();
        let agent = workspace.change().open_tab(first, agent()).unwrap();
        let mut name_after = |to| {
            workspace.update(second, runs(7, to));
            workspace.layout.spaces()[0].name.clone()
        };
        assert_eq!(name_after("old"), "usr", "where it started");
        assert_eq!(name_after("new"), "new");
        assert_eq!(name_after("old"), "old");
        let mut terminals = workspace.layout.terminals();
        let (.., starts) = terminals.find(|(pane, ..)| *pane == agent).unwrap();
        assert_eq!(starts, "/usr", "an agent stays where it was opened");
        drop(terminals);

        // Only a shell that goes to another project moves its space.
        workspace.update(first, runs(7, "new/src"));
        assert_eq!(workspace.layout.spaces()[0].name, "new");
        workspace.update(second, runs(7, "old/src"));
        assert_eq!(workspace.layout.spaces()[0].name, "new");

        // It went there before the app was here.
        let alone = workspace
            .change()
            .open_space("mine".into(), folder("old"), Vec::new());
        workspace.update(alone, runs(7, "new"));
        assert_eq!(workspace.layout.space_of(alone).unwrap().name, "new");
        fs::remove_dir_all(root).unwrap();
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
                message: None,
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
    fn what_a_script_starts_gets_a_pane_and_leaves_what_shows() {
        let of = |state| wire::Terminal {
            command: agent(),
            folder: "/tmp".into(),
            ..terminal(state)
        };
        let ids = |workspace: &Workspace| -> Vec<u32> {
            workspace.layout().panes().map(|pane| pane.id.0).collect()
        };
        let mut workspace = Workspace::new(Layout::default());
        workspace.connected(Vec::new());
        let mine = workspace
            .change()
            .open_space("mine".into(), "/".into(), Vec::new());
        let [first, second, bad, good] =
            [0, 1, 2, 3].map(|at| PaneId(PaneId::FIRST_OF_SCRIPTS.0 + at));
        workspace.changed(vec![
            (first, Some(of(State::Starting))),
            (second, Some(of(State::Running { pid: 7 }))),
            (bad, Some(of(State::Failed("why".into())))),
            (good, Some(of(State::Ended { code: Some(0) }))),
        ]);
        let layout = workspace.layout();
        assert_eq!(ids(&workspace), [mine.0, first.0, second.0, bad.0]);
        assert_eq!(layout.closing(), [good]);
        assert_eq!(layout.shown_space().unwrap().focused(), mine);
        let [_, space] = layout.spaces() else {
            panic!("they have a space each");
        };
        assert_eq!((&*space.name, space.focused()), ("tmp", first));
        assert_eq!(layout.pane(second).unwrap().command, agent());

        workspace.changed(vec![(first, Some(of(State::Killed)))]);
        assert_eq!(ids(&workspace), [mine.0, second.0, bad.0]);
        // The numbers of the app go on where they were, also after it was closed.
        let layout = serde_json::from_str(&workspace.next_save().unwrap()).unwrap();
        let mut workspace = Workspace::new(layout);
        let next = workspace.change().open_tab(mine, Vec::new());
        assert_eq!(next, Some(PaneId(mine.0 + 1)));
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
