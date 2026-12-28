//! What shows under a space in the sidebar: a question, or what became of the answer.

use std::path::Path;

use knui_core::{Layout, PaneId, Space, repository};
use rune::{El, TextEdit, Tx, col, row, text};

use crate::git::Problem;
use crate::look::{LOOK, SMALL};
use crate::menu::Deed;
use crate::page::field;
use crate::shell::{Part, State};
use crate::view::{LINE, word};
use crate::worktree::{Answer, Found, New, Question, Ticket, Worktree};

/// The height of a branch, and of the field for one.
const BRANCH: f32 = 28.0;

pub(crate) struct Under {
    /// Those that the space had. One of them still tells which one it is when others are closed.
    panes: Vec<PaneId>,
    shows: Shows,
}

pub(crate) enum Shows {
    /// There is one at a time, in all spaces.
    Asks(Asks),
    /// Git makes a worktree.
    Makes(Ticket),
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
}

impl Under {
    pub(crate) fn space<'a>(&self, layout: &'a Layout) -> Option<&'a Space> {
        self.panes.iter().find_map(|pane| layout.space_of(*pane))
    }

    fn key(&self) -> String {
        match &self.shows {
            Shows::Asks(_) => "asks".to_owned(),
            Shows::Makes(Ticket(ticket)) | Shows::Failed(Ticket(ticket), _) => {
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
        let panes = space.tabs().iter().flat_map(|tab| tab.root().panes());
        let panes: Vec<_> = panes.map(|pane| pane.id).collect();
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
                Shows::Makes(_) | Shows::Failed(..) => None,
            })
    }

    /// The branch that the user types.
    fn branch(&mut self) -> Option<&mut TextEdit> {
        let mut under = self.sidebar.under.iter_mut();
        under.find_map(|under| match &mut under.shows {
            Shows::Asks(Asks::Branch(edit)) => Some(&mut **edit),
            Shows::Asks(Asks::Close(_) | Asks::Later(_) | Asks::Others(_))
            | Shows::Makes(_)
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
            Shows::Makes(_) | Shows::Failed(..) => None,
        }
    }

    /// Does what the user picked from the menu of a space.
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
            Deed::Close => self.close_space(pane, &[], tx),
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
            self.put_under(pane, Shows::Makes(ticket), tx);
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

    /// Takes in what git did. Returns whether there was something.
    pub(crate) fn hear_git(&mut self, tx: &mut Tx) -> bool {
        let Some(Answer { ticket, found }) = self.worktrees.answer() else {
            return false;
        };
        // Perhaps there is another one.
        tx.request_poll();
        let mut under = self.sidebar.under.iter();
        let waits = under.position(|under| match &under.shows {
            Shows::Makes(its) | Shows::Asks(Asks::Later(its)) => *its == ticket,
            Shows::Asks(_) | Shows::Failed(..) => false,
        });
        let waits = waits.map(|at| self.sidebar.under.remove(at));
        let pane = waits.and_then(|under| Some(under.space(self.layout()?)?.focused()));
        match (found, pane) {
            (Found::New(Ok(New { folder, but })), _) => {
                self.open_folder(folder, tx);
                if let Some(why) = but {
                    self.put_failed(pane, ticket, &why, tx);
                }
            }
            (Found::New(Err(why)), _) => self.put_failed(pane, ticket, &why, tx),
            (Found::Others(Ok(others)), Some(pane)) => {
                let shows = match others.is_empty() {
                    true => Shows::Failed(ticket, "There is no other worktree.".to_owned()),
                    false => Shows::Asks(Asks::Others(others)),
                };
                self.put_under(pane, shows, tx);
            }
            (Found::Others(Err(why)), Some(_)) => self.put_failed(pane, ticket, &why, tx),
            // The user turned to something else.
            (Found::Others(_), None) => {}
        }
        true
    }

    /// Shows what went wrong under the space of a pane. If that is closed, the shown one has to do.
    fn put_failed(&mut self, pane: Option<PaneId>, ticket: Ticket, why: &Problem, tx: &mut Tx) {
        match pane.or_else(|| self.chosen()) {
            Some(pane) => self.put_under(pane, Shows::Failed(ticket, why.to_string()), tx),
            None => eprintln!("knui: no worktree: {why}"),
        }
    }
}

pub(crate) fn under(under: &Under) -> El {
    let said = |said: &str| text(said.to_owned()).font(SMALL).color(LOOK.text).wrap();
    let area = col().key(under.key()).w_full().padding(8.0).gap(8.0);
    match &under.shows {
        Shows::Asks(Asks::Close(programs)) => {
            let programs = programs.join(", ");
            area.child(said(&format!("Still running: {programs}")))
                .child(answers([
                    word("Cancel", State::withdraw),
                    word("Close", State::agree_to_close),
                ]))
        }
        Shows::Asks(Asks::Branch(edit)) => {
            area.children(under.panes.first().map(|pane| branch_field(*pane, edit)))
        }
        Shows::Asks(Asks::Later(_)) => area
            .child(said("Git is looking …").color(LOOK.dim))
            .child(answers([word("Cancel", State::withdraw)])),
        Shows::Asks(Asks::Others(others)) => area
            .child(col().w_full().children(others.iter().map(other)))
            .child(answers([word("Cancel", State::withdraw)])),
        Shows::Makes(_) => area.child(said("Making the worktree …").color(LOOK.dim)),
        Shows::Failed(ticket, why) => {
            let ticket = *ticket;
            let hide = move |s: &mut State, _: &mut Tx| {
                let is_it =
                    |under: &Under| matches!(under.shows, Shows::Failed(its, _) if its == ticket);
                s.sidebar.under.retain(|under| !is_it(under));
            };
            area.child(said(why)).child(answers([word("OK", hide)]))
        }
    }
}

fn other(Worktree { folder, branch }: &Worktree) -> El {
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
        .hover_fill(LOOK.surface)
        .child(
            text(name)
                .font(SMALL)
                .color(LOOK.text)
                .truncate()
                .min_w(0.0),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| s.open_worktree(&open, tx))
}

fn answers<const COUNT: usize>(answers: [El; COUNT]) -> El {
    row().w_full().gap(4.0).justify_end().children(answers)
}

fn branch_field(pane: PaneId, edit: &TextEdit) -> El {
    let field = field(edit)
        .key(Part::Branch.key(pane))
        .label("Branch of the new worktree")
        .placeholder("Branch of the new worktree", LOOK.dim)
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
        .fill(LOOK.surface)
        .border(LINE, LOOK.border)
        .child(field)
}
