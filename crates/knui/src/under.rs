//! What shows under a space in the sidebar: a question, or what became of the answer.

use std::path::Path;

use knui_core::{Layout, PaneId, Space, State as Runs, repository};
use rune::{El, TextEdit, Tx, col, row, text};

use crate::git::Problem;
use crate::look::{Look, SMALL};
use crate::menu::Deed;
use crate::page::field;
use crate::removal::{Removal, Removed};
use crate::shell::{Part, State, shorten};
use crate::view::{LINE, word};
use crate::worktree::{Answer, Found, New, Question, Ticket, Worktree};

/// The height of a branch, and of the field for one.
const BRANCH: f32 = 28.0;
/// Of how many files a question has the name.
const NAMED: usize = 8;

pub(crate) struct Under {
    /// Those that the space had. One of them still tells which one it is when others are closed.
    panes: Vec<PaneId>,
    shows: Shows,
}

pub(crate) enum Shows {
    /// There is one at a time, in all spaces.
    Asks(Asks),
    /// Git makes or removes a worktree, as this says.
    Works(Ticket, String),
    /// Which one failed, and why.
    Failed(Ticket, String),
}

pub(crate) enum Asks {
    /// Whether to close the space, as that ends these programs.
    Close(Vec<String>),
    /// For the branch of a new worktree.
    Branch(Box<TextEdit>),
    /// Nothing yet, until git answers this.
    Later(Ticket),
    /// Which of the repository's other worktrees to open.
    Others(Vec<Worktree>),
    /// Whether to remove the worktree, as that ends these programs and loses what is only there.
    Remove(Vec<String>, Removal),
}

impl Under {
    pub(crate) fn space<'a>(&self, layout: &'a Layout) -> Option<&'a Space> {
        self.panes.iter().find_map(|pane| layout.space_of(*pane))
    }

    fn key(&self) -> String {
        match &self.shows {
            Shows::Asks(_) => "asks".to_owned(),
            Shows::Works(Ticket(ticket), _) | Shows::Failed(Ticket(ticket), _) => {
                format!("git-{ticket}")
            }
        }
    }
}

impl State {
    /// Shows something under the space of a pane. A question takes the place of the last one.
    pub(crate) fn put_under(&mut self, pane: PaneId, shows: Shows, tx: &mut Tx) {
        let space = self.layout().and_then(|layout| layout.space_of(pane));
        let Some(space) = space else { return };
        let panes: Vec<_> = panes(space).collect();
        if let Shows::Asks(_) = shows {
            self.withdraw(tx);
            // The user has seen what failed here before.
            let seen = |under: &Under| {
                let here = under.panes.iter().any(|pane| panes.contains(pane));
                here && matches!(under.shows, Shows::Failed(..))
            };
            self.sidebar.under.retain(|under| !seen(under));
        }
        let under = Under { panes, shows };
        tx.scroll_into_view(under.key());
        self.sidebar.under.push(under);
        tx.request_poll();
    }

    /// Takes the question away.
    fn withdraw(&mut self, tx: &mut Tx) {
        let under = &mut self.sidebar.under;
        under.retain(|under| !matches!(under.shows, Shows::Asks(_)));
        tx.request_poll();
    }

    /// Takes away the field for a branch, as the user does something else.
    pub(crate) fn withdraw_branch(&mut self, tx: &mut Tx) {
        if self.branch().is_some() {
            self.withdraw(tx);
        }
    }

    /// Takes away what is under a space that closes.
    pub(crate) fn clear_under(&mut self, pane: PaneId) {
        if let Some(layout) = self.core.workspace().map(|workspace| workspace.layout())
            && let Some(closes) = layout.space_of(pane)
        {
            let of_it = |under: &Under| {
                let space = under.space(layout);
                space.is_some_and(|space| std::ptr::eq(space, closes))
            };
            self.sidebar.under.retain(|under| !of_it(under));
        }
    }

    fn asks(&self) -> Option<(&Under, &Asks)> {
        self.sidebar
            .under
            .iter()
            .find_map(|under| match &under.shows {
                Shows::Asks(asks) => Some((under, asks)),
                Shows::Works(..) | Shows::Failed(..) => None,
            })
    }

    /// The branch that the user types.
    fn branch(&mut self) -> Option<&mut TextEdit> {
        let mut under = self.sidebar.under.iter_mut();
        under.find_map(|under| match &mut under.shows {
            Shows::Asks(Asks::Branch(edit)) => Some(&mut **edit),
            Shows::Asks(Asks::Close(_) | Asks::Later(_) | Asks::Others(_) | Asks::Remove(..))
            | Shows::Works(..)
            | Shows::Failed(..) => None,
        })
    }

    /// A pane of the space that the user types a branch for.
    pub(crate) fn types_branch(&self) -> Option<PaneId> {
        let (under, asks) = self.asks()?;
        under.space(self.layout()?)?;
        matches!(asks, Asks::Branch(_)).then_some(*under.panes.first()?)
    }

    /// Takes the question away, to do what the user answered. Also returns a pane of its space.
    fn take_question(&mut self, tx: &mut Tx) -> Option<(PaneId, Asks)> {
        let mut under = self.sidebar.under.iter();
        let at = under.position(|under| matches!(under.shows, Shows::Asks(_)))?;
        let under = self.sidebar.under.remove(at);
        tx.request_poll();
        let pane = under.space(self.layout()?)?.focused();
        match under.shows {
            Shows::Asks(asks) => Some((pane, asks)),
            Shows::Works(..) | Shows::Failed(..) => None,
        }
    }

    /// Does what the user picked from the menu of a space, a tab or an agent.
    pub(crate) fn act(&mut self, pane: PaneId, deed: Deed, tx: &mut Tx) {
        match deed {
            Deed::NewWorktree => {
                let asks = Asks::Branch(Box::default());
                self.put_under(pane, Shows::Asks(asks), tx);
            }
            Deed::OpenWorktree => {
                let space = self.layout().and_then(|layout| layout.space_of(pane));
                if let Some(beside) = space.map(|space| space.folder().to_owned()) {
                    let ticket = self.worktrees.ask(Question::Others { beside });
                    self.put_under(pane, Shows::Asks(Asks::Later(ticket)), tx);
                }
            }
            Deed::RemoveWorktree => self.ask_to_remove(pane, tx),
            Deed::Close => self.close_space(pane, &[], tx),
            Deed::RenameTab(place) => self.rename_tab(pane, place, tx),
        }
    }

    fn agree_to_close(&mut self, tx: &mut Tx) {
        if let Some((pane, Asks::Close(programs))) = self.take_question(tx) {
            self.close_space(pane, &programs, tx);
        }
    }

    /// Makes a worktree for the typed branch.
    fn add_worktree(&mut self, tx: &mut Tx) {
        let Some((pane, Asks::Branch(edit))) = self.take_question(tx) else {
            return;
        };
        let branch = edit.text.trim().to_owned();
        let space = self.layout().and_then(|layout| layout.space_of(pane));
        if let Some(beside) = space.map(|space| space.folder().to_owned())
            && !branch.is_empty()
        {
            let ticket = self.worktrees.ask(Question::New { beside, branch });
            let what = "Making the worktree …".to_owned();
            self.put_under(pane, Shows::Works(ticket, what), tx);
        }
    }

    /// Goes to the space of a worktree, or opens one.
    fn open_worktree(&mut self, folder: &str, tx: &mut Tx) {
        self.withdraw(tx);
        // The path to the folder of a space can have links.
        let real = |folder: &Path| folder.canonicalize().ok();
        let wanted = real(Path::new(folder));
        let mut spaces = self.layout().into_iter().flat_map(Layout::spaces);
        let space = spaces.find(|space| {
            let root = repository(space.folder());
            wanted.is_some() && root.and_then(|(root, _)| real(root)) == wanted
        });
        match space.map(Space::focused) {
            Some(pane) => self.go(pane, tx),
            None => self.open_folder(folder.to_owned(), tx),
        }
    }

    /// Has git look at what would be lost with the worktree of a space.
    fn ask_to_remove(&mut self, pane: PaneId, tx: &mut Tx) {
        let Some(workspace) = self.core.workspace() else {
            return;
        };
        let Some(space) = workspace.layout().space_of(pane) else {
            return;
        };
        let terminals = panes(space).filter_map(|pane| workspace.terminal(pane));
        let shells = terminals.filter_map(|terminal| match terminal.known.state {
            Runs::Running { pid } => Some(pid),
            Runs::Starting | Runs::Ended { .. } | Runs::Failed(_) => None,
        });
        let (folder, shells) = (space.folder().to_owned(), shells.collect());
        let ticket = self.worktrees.ask(Question::Loss { folder, shells });
        self.put_under(pane, Shows::Asks(Asks::Later(ticket)), tx);
    }

    /// Closes the space of a worktree, which is then removed.
    fn agree_to_remove(&mut self, tx: &mut Tx) {
        let Some((pane, Asks::Remove(agreed, removal))) = self.take_question(tx) else {
            return;
        };
        let Some(space) = self.layout().and_then(|layout| layout.space_of(pane)) else {
            return;
        };
        let closes = panes(space).collect();
        if let Some(why) = self.in_the_way(&removal.root, pane) {
            return self.put_failed(Some(pane), &why, tx);
        }
        let programs = self.programs(pane);
        if programs.iter().all(|program| agreed.contains(program)) {
            self.clear_under(pane);
            self.change(tx, |layout| layout.close_space(pane));
            self.removals.push((closes, removal));
        } else {
            self.put_under(pane, Shows::Asks(Asks::Remove(programs, removal)), tx);
        }
    }

    /// Those that end with the space of a pane.
    fn programs(&self, pane: PaneId) -> Vec<String> {
        let workspace = self.core.workspace();
        let programs = workspace.and_then(|workspace| {
            let space = workspace.layout().space_of(pane)?;
            Some(workspace.at_work(space))
        });
        programs.unwrap_or_default()
    }

    /// Has git remove the worktrees of which all programs have ended.
    pub(crate) fn remove_closed(&mut self, tx: &mut Tx) {
        let Some(layout) = self.layout() else { return };
        let is_closed =
            |pane: &PaneId| layout.pane(*pane).is_none() && !layout.closing().contains(pane);
        let mut removals = self.removals.iter();
        let Some(at) = removals.position(|(panes, _)| panes.iter().all(is_closed)) else {
            return;
        };
        let (_, removal) = self.removals.swap_remove(at);
        // Perhaps there is another one.
        tx.request_poll();
        let what = format!("Removing {} …", shorten(&removal.root));
        let ticket = self.worktrees.ask(Question::Remove(removal));
        if let Some(pane) = self.chosen() {
            self.put_under(pane, Shows::Works(ticket, what), tx);
        }
    }

    /// Why the space of a pane is not to close for the worktree in a folder.
    fn in_the_way(&self, root: &Path, pane: PaneId) -> Option<Problem> {
        let layout = self.layout()?;
        let its = layout.space_of(pane)?;
        let is_in = |space: &Space| {
            let folder = space.folder().canonicalize();
            folder.is_ok_and(|folder| folder.starts_with(root))
        };
        let mut others = layout.spaces().iter();
        let other = others.find(|space| !std::ptr::eq(*space, its) && is_in(space));
        let why = match other {
            // Its shell went elsewhere since the user asked.
            _ if !is_in(its) => "The space is no longer in that worktree.".to_owned(),
            Some(other) => format!("The space {} is in this folder too.", other.name),
            None => return None,
        };
        Some(Problem::Said(why))
    }

    /// Takes in what became of a worktree. If it is still there, its space opens again.
    fn hear_removed(&mut self, removed: Removed, tx: &mut Tx) {
        match removed {
            Removed::All => {}
            Removed::LosesMore(removal) => {
                if let Some(pane) = self.reopen(&removal.root, tx) {
                    self.put_under(pane, Shows::Asks(Asks::Remove(Vec::new(), removal)), tx);
                    let why = "It is not removed, as there is more in it now.".to_owned();
                    self.put_failed(Some(pane), &Problem::Said(why), tx);
                }
            }
            Removed::Kept { root, why } => {
                let pane = self.reopen(&root, tx);
                self.put_failed(pane, &why, tx);
            }
            Removed::Part { root: at, why } => {
                let root = at.display();
                let why = format!("The worktree is removed, but {root} still has files. {why}");
                let pane = self.chosen().or_else(|| self.reopen(&at, tx));
                self.put_failed(pane, &Problem::Said(why), tx);
            }
        }
    }

    /// Takes in what git did. Returns whether there was something.
    pub(crate) fn hear_git(&mut self, tx: &mut Tx) -> bool {
        let Some(Answer { ticket, found }) = self.worktrees.answer() else {
            return false;
        };
        // Perhaps there is another one.
        tx.request_poll();
        let mut under = self.sidebar.under.iter();
        let waits = under.position(|under| match &under.shows {
            Shows::Works(its, _) | Shows::Asks(Asks::Later(its)) => *its == ticket,
            Shows::Asks(_) | Shows::Failed(..) => false,
        });
        let waits = waits.map(|at| self.sidebar.under.remove(at));
        let pane = waits.and_then(|under| Some(under.space(self.layout()?)?.focused()));
        match (found, pane) {
            (Found::New(Ok(New { folder, but })), _) => {
                self.open_folder(folder, tx);
                if let Some(why) = but {
                    self.put_failed(pane, &why, tx);
                }
            }
            (Found::New(Err(why)), _) => self.put_failed(pane, &why, tx),
            (Found::Others(Ok(others)), Some(pane)) => {
                let shows = match others.is_empty() {
                    true => Shows::Failed(ticket, "There is no other worktree.".to_owned()),
                    false => Shows::Asks(Asks::Others(others)),
                };
                self.put_under(pane, shows, tx);
            }
            (Found::Others(Err(why)), Some(_)) => self.put_failed(pane, &why, tx),
            (Found::Loss(Ok(removal)), Some(pane)) => match self.in_the_way(&removal.root, pane) {
                Some(why) => self.put_failed(Some(pane), &why, tx),
                None => {
                    let asks = Asks::Remove(self.programs(pane), removal);
                    self.put_under(pane, Shows::Asks(asks), tx);
                }
            },
            (Found::Loss(Err(why)), Some(_)) => self.put_failed(pane, &why, tx),
            // The user turned to something else.
            (Found::Others(_) | Found::Loss(_), None) => {}
            (Found::Removed(removed), _) => self.hear_removed(removed, tx),
        }
        true
    }

    /// Shows what went wrong under the space of a pane. If that is closed, the shown one has to do.
    fn put_failed(&mut self, pane: Option<PaneId>, why: &Problem, tx: &mut Tx) {
        let ticket = self.worktrees.ticket();
        match pane.or_else(|| self.chosen()) {
            Some(pane) => self.put_under(pane, Shows::Failed(ticket, why.to_string()), tx),
            None => eprintln!("knui: no worktree: {why}"),
        }
    }
}

fn panes(space: &Space) -> impl Iterator<Item = PaneId> {
    let panes = space.tabs().iter().flat_map(|tab| tab.root().panes());
    panes.map(|pane| pane.id)
}

pub(crate) fn under(look: &Look, under: &Under) -> El {
    let said = |said: &str| {
        text(said.to_owned())
            .font(SMALL)
            .color(look.text)
            .wrap_anywhere()
    };
    let area = col().key(under.key()).w_full().padding(8.0).gap(8.0);
    match &under.shows {
        Shows::Asks(Asks::Close(programs)) => {
            let programs = programs.join(", ");
            area.child(said(&format!("Still running: {programs}")))
                .child(answers([
                    word(look, "Cancel", State::withdraw),
                    word(look, "Close", State::agree_to_close),
                ]))
        }
        Shows::Asks(Asks::Branch(edit)) => area.children(
            under
                .panes
                .first()
                .map(|pane| branch_field(look, *pane, edit)),
        ),
        Shows::Asks(Asks::Later(_)) => area
            .child(said("Git is looking …").color(look.dim))
            .child(answers([word(look, "Cancel", State::withdraw)])),
        Shows::Asks(Asks::Others(others)) => area
            .child(
                col()
                    .w_full()
                    .children(others.iter().map(|tree| other(look, tree))),
            )
            .child(answers([word(look, "Cancel", State::withdraw)])),
        Shows::Asks(Asks::Remove(programs, removal)) => area
            .child(said(&question(programs, removal)))
            .child(answers([
                word(look, "Cancel", State::withdraw),
                word(look, "Remove", State::agree_to_remove),
            ])),
        Shows::Works(_, what) => area.child(said(what).color(look.dim)),
        Shows::Failed(ticket, why) => {
            let ticket = *ticket;
            let hide = move |s: &mut State, _: &mut Tx| {
                let is_it =
                    |under: &Under| matches!(under.shows, Shows::Failed(its, _) if its == ticket);
                s.sidebar.under.retain(|under| !is_it(under));
            };
            area.child(said(why))
                .child(answers([word(look, "OK", hide)]))
        }
    }
}

/// Whether to remove a worktree, with all that ends and all that is lost.
fn question(programs: &[String], removal: &Removal) -> String {
    let mut lines = vec![format!("Delete {}?", shorten(&removal.root))];
    if let Some(branch) = &removal.branch {
        lines.push(format!("The branch {branch} stays."));
    }
    if !programs.is_empty() {
        lines.push(format!("Still running: {}", programs.join(", ")));
    }
    if !removal.loss.is_empty() {
        lines.push("These are only there, and are lost:".to_owned());
    }
    for (kind, names) in removal.loss.kinds() {
        let first: Vec<_> = names.iter().take(NAMED).map(String::as_str).collect();
        let more = match names.len().saturating_sub(NAMED) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        if !names.is_empty() {
            lines.push(format!("{kind}: {}{more}", first.join(", ")));
        }
    }
    lines.join("\n")
}

fn other(look: &Look, Worktree { folder, branch, .. }: &Worktree) -> El {
    let name = branch.clone();
    let name = name.unwrap_or_else(|| knui_core::name(folder));
    let open = folder.clone();
    row()
        .key(format!("worktree-{folder}"))
        .w_full()
        .h(BRANCH)
        .px(8.0)
        .center_y()
        .radius(6.0)
        .hover_fill(look.hovered())
        .child(
            text(name)
                .font(SMALL)
                .color(look.text)
                .truncate()
                .min_w(0.0),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_worktree(&open, tx))
}

fn answers<const COUNT: usize>(answers: [El; COUNT]) -> El {
    row().w_full().gap(4.0).justify_end().children(answers)
}

fn branch_field(look: &Look, pane: PaneId, edit: &TextEdit) -> El {
    let field = field(look, edit)
        .key(Part::Branch.key(pane))
        .label("Branch of the new worktree")
        .placeholder("Branch of the new worktree", look.dim)
        .w_full()
        .on_edit_opt(State::branch)
        .on_submit(State::add_worktree)
        .on_escape(State::withdraw)
        .on_focus_change(|s: &mut State, focused, tx| {
            if !focused {
                s.withdraw_branch(tx);
                s.left(tx);
            }
        });
    row()
        .w_full()
        .h(BRANCH)
        .px(8.0)
        .center_y()
        .radius(6.0)
        .fill(look.surface)
        .border(LINE, look.border)
        .child(field)
}
