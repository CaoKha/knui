//! What the window asks about a space, in a box over the panes: which worktree to make, to open or to
//! remove, or whether to close it.

use std::iter;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use knui_core::{Layout, PaneId, Space, State as Runs, repository};
use rune::{Color, El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, row, text};

use crate::checkouts::Checkout;
use crate::git::Problem;
use crate::keyboard;
use crate::look::{Look, SMALL, TITLE, TOLD};
use crate::menu::Deed;
use crate::page::field;
use crate::removal::{Removal, Removed};
use crate::shell::{Part, State, shorten};
use crate::sidebar::duration;
use crate::view::{LINE, word};
use crate::worktree::{self, Answer, Found, Listed, New, Question, Ticket};

/// The sizes of the box. That for a list is as high as it can be.
const WIDTH: f32 = 440.0;
const HEIGHT: f32 = 200.0;
const LIST: [f32; 2] = [560.0, 480.0];
/// The heights of a worktree in the list, and of a field.
const WORKTREE: f32 = 44.0;
const FIELD: f32 = 32.0;
/// How much of what git says shows at once. A hook can say a lot.
const MOST_SAID: f32 = 160.0;
/// Of how many files a question has the name.
const NAMED: usize = 8;
/// How long until it is looked at again whether Enter is still down.
const ENTER_CHECK: Duration = Duration::from_millis(50);
/// How long the user can't agree to a loss or a permission, as the last press can be for what was there
/// before.
pub(crate) const TO_READ: Duration = Duration::from_millis(500);

/// There is one at a time.
pub(crate) struct Dialog {
    /// Those that the space had. One of them still tells which one it is when others are closed.
    panes: Vec<PaneId>,
    /// The name of the space, or of its repository.
    about: String,
    asks: Asks,
    git: Git,
    /// When it began to ask this.
    since: Instant,
    /// Whether Enter is down since before that, such as from the menu.
    enter_is_down: bool,
}

/// What git does for a dialog.
enum Git {
    Rests,
    Works(Ticket),
    /// Why it could not do what the user wants.
    Failed(String),
}

enum Asks {
    /// Whether to close the space, as that ends these programs.
    Close(Vec<String>),
    /// For the branch of a new worktree beside this folder.
    New(PathBuf, Box<TextEdit>),
    Open(Box<Choices>),
    /// Nothing until git knows what would be lost with the worktree.
    Loss,
    /// Whether to remove it, as that ends these programs and loses what is only there.
    Remove(Vec<String>, Removal),
    /// Nothing more, as the worktree with this folder goes.
    Removing(PathBuf),
}

impl Dialog {
    /// One that its space has, or had.
    pub(crate) fn pane(&self) -> Option<PaneId> {
        self.panes.first().copied()
    }

    /// Whether a press means what it asks now.
    fn can_agree(&self) -> bool {
        let loses = matches!(self.asks, Asks::Close(_) | Asks::Remove(..));
        let is_read = !loses || self.since.elapsed() >= TO_READ;
        is_read && !self.enter_is_down && !matches!(self.git, Git::Works(_))
    }
}

/// A worktree that goes once these panes are closed.
pub(crate) struct Closing {
    panes: Vec<PaneId>,
    removal: Removal,
    /// What a dialog waits for.
    ticket: Ticket,
}

/// The worktrees that can be opened.
#[derive(Default)]
struct Choices {
    /// Also whether a space has it.
    all: Vec<(Listed, bool)>,
    filter: TextEdit,
    /// The folder of the one that Enter opens, if it shows. Else that is the first.
    chosen: Option<String>,
}

impl Choices {
    /// Those that fit what the user typed.
    fn shown(&self) -> Vec<&(Listed, bool)> {
        let typed = self.filter.text.trim().to_lowercase();
        let fits = |text: &str| text.to_lowercase().contains(&typed);
        let all = self.all.iter();
        let shown = all.filter(|(Listed { worktree, .. }, _)| {
            worktree.branch.as_deref().is_some_and(fits) || fits(&worktree.folder)
        });
        shown.collect()
    }

    /// The position of the chosen one among the `shown`.
    fn at(&self, shown: &[&(Listed, bool)]) -> usize {
        let chosen = self.chosen.as_ref();
        let is_it = |(listed, _): &&(Listed, bool)| Some(&listed.worktree.folder) == chosen;
        shown.iter().position(is_it).unwrap_or(0)
    }
}

impl State {
    /// Opens a dialog about the space of a pane.
    fn ask_about(&mut self, pane: PaneId, asks: Asks, git: Git, tx: &mut Tx) {
        let space = self.layout().and_then(|layout| layout.space_of(pane));
        let Some(space) = space else { return };
        let about = match &asks {
            Asks::New(..) | Asks::Open(_) => Checkout::of(space.folder())
                .map(|checkout| worktree::project(&checkout.common).display().to_string()),
            Asks::Close(_) | Asks::Loss | Asks::Remove(..) | Asks::Removing(_) => None,
        };
        let about = about.unwrap_or_else(|| space.name.clone());
        let panes = panes(space).collect();
        self.dialog = Some(Dialog {
            panes,
            about,
            asks,
            git,
            since: Instant::now(),
            enter_is_down: keyboard::enter_is_down(),
        });
        self.refocus(tx);
    }

    /// Waits until the user lets Enter go.
    pub(crate) fn watch_enter(&mut self, tx: &mut Tx) {
        let waits = |dialog: &&mut Dialog| dialog.enter_is_down;
        if let Some(dialog) = self.dialog.as_mut().filter(waits) {
            dialog.enter_is_down = keyboard::enter_is_down();
            tx.wake_after(ENTER_CHECK);
        }
    }

    /// The space that the dialog is about, if it is still there.
    fn asked_space(&self) -> Option<&Space> {
        let (layout, dialog) = (self.layout()?, self.dialog.as_ref()?);
        let mut panes = dialog.panes.iter();
        panes.find_map(|pane| layout.space_of(*pane))
    }

    /// Takes away what is over the window: a dialog, the settings or the card of the plans. What git
    /// does goes on.
    pub(crate) fn close_dialog(&mut self, tx: &mut Tx) {
        let had_preferences = self.preferences.take().is_some();
        if self.dialog.take().is_some() | self.usage.close() | had_preferences {
            self.refocus(tx);
        }
    }

    /// The dialog that waits for this answer of git.
    fn waiting(&mut self, ticket: Ticket) -> Option<&mut Dialog> {
        let dialog = self.dialog.as_mut();
        dialog.filter(|dialog| matches!(dialog.git, Git::Works(its) if its == ticket))
    }

    /// What the user types in the dialog.
    fn dialog_edit(&mut self) -> Option<&mut TextEdit> {
        let dialog = self.dialog.as_mut()?;
        match &mut dialog.asks {
            Asks::New(..) if matches!(dialog.git, Git::Works(_)) => None,
            Asks::New(_, edit) => Some(edit),
            Asks::Open(choices) => Some(&mut choices.filter),
            Asks::Close(_) | Asks::Loss | Asks::Remove(..) | Asks::Removing(_) => None,
        }
    }

    /// Does what the user picked from the menu of a space, a tab or an agent.
    pub(crate) fn act(&mut self, pane: PaneId, deed: Deed, tx: &mut Tx) {
        match deed {
            Deed::NewWorktree => {
                if let Some(beside) = self.folder_of(pane) {
                    self.ask_about(pane, Asks::New(beside, Box::default()), Git::Rests, tx);
                }
            }
            Deed::OpenWorktree => {
                if let Some(beside) = self.folder_of(pane) {
                    let ticket = self.worktrees.ask(Question::All { beside });
                    self.ask_about(pane, Asks::Open(Box::default()), Git::Works(ticket), tx);
                }
            }
            Deed::RemoveWorktree => self.look_for_loss(pane, tx),
            Deed::Close => self.close_space(pane, &[], tx),
            Deed::RenameTab(place) => self.rename_tab(pane, place, tx),
        }
    }

    /// The folder of the space of a pane.
    fn folder_of(&self, pane: PaneId) -> Option<PathBuf> {
        Some(self.layout()?.space_of(pane)?.folder().to_owned())
    }

    /// Closes the space of a pane, or asks first if that ends a program that the user has not `agreed` to end.
    fn close_space(&mut self, pane: PaneId, agreed: &[String], tx: &mut Tx) {
        let programs = self.programs(pane);
        if programs.iter().all(|program| agreed.contains(program)) {
            return self.change(tx, |layout| layout.close_space(pane));
        }
        let git = more_run(agreed);
        self.ask_about(pane, Asks::Close(programs), git, tx);
    }

    /// Does what the dialog asks for.
    fn agree(&mut self, tx: &mut Tx) {
        let pane = self.asked_space().map(Space::focused);
        let Some(mut dialog) = self.dialog.take_if(|dialog| dialog.can_agree()) else {
            return;
        };
        self.refocus(tx);
        match (dialog.asks, pane) {
            (Asks::Close(programs), Some(pane)) => self.close_space(pane, &programs, tx),
            (Asks::Remove(agreed, removal), Some(pane)) => {
                self.agree_to_remove(pane, &agreed, removal, tx);
            }
            (Asks::New(beside, edit), _) => {
                let branch = edit.text.trim().to_owned();
                dialog.git = if branch.is_empty() {
                    Git::Failed("Type a branch name.".to_owned())
                } else {
                    let beside = beside.clone();
                    Git::Works(self.worktrees.ask(Question::New { beside, branch }))
                };
                dialog.asks = Asks::New(beside, edit);
                self.dialog = Some(dialog);
            }
            (Asks::Open(choices), _) => {
                let shown = choices.shown();
                if let Some((listed, _)) = shown.get(choices.at(&shown)) {
                    self.open_worktree(&listed.worktree.folder, tx);
                } else {
                    dialog.asks = Asks::Open(choices);
                    self.dialog = Some(dialog);
                }
            }
            // The space is gone, or there was nothing to agree to.
            (Asks::Close(_) | Asks::Remove(..), None) | (Asks::Loss | Asks::Removing(_), _) => {}
        }
    }

    /// Chooses the worktree above or below with an arrow.
    fn walk_choices(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(Asks::Open(choices)) = self.dialog.as_mut().map(|dialog| &mut dialog.asks) else {
            return false;
        };
        let shown = choices.shown();
        let (at, count) = (choices.at(&shown), shown.len());
        let next = match event.key {
            Key::Down => at + 1,
            Key::Up => at + count.saturating_sub(1),
            _ => return false,
        };
        let next = next.checked_rem(count).map(|next| shown[next]);
        let chosen = next.map(|(listed, _)| listed.worktree.folder.clone());
        if let Some(folder) = &chosen {
            tx.scroll_into_view(line_key(folder));
        }
        choices.chosen = chosen;
        true
    }

    /// Goes to the space of a worktree, or opens one.
    fn open_worktree(&mut self, folder: &str, tx: &mut Tx) {
        match self.space_with(Path::new(folder)).map(Space::focused) {
            Some(pane) => self.go(pane, tx),
            None => self.open_folder(folder.to_owned(), tx),
        }
    }

    /// The space of a worktree.
    fn space_with(&self, root: &Path) -> Option<&Space> {
        let wanted = root.canonicalize().ok()?;
        self.roots()
            .find(|(root, _)| *root == wanted)
            .map(|(_, space)| space)
    }

    /// The spaces that are in a worktree, and its folder. The path to that of a space can have links.
    fn roots(&self) -> impl Iterator<Item = (PathBuf, &Space)> {
        let spaces = self.layout().into_iter().flat_map(Layout::spaces);
        spaces.filter_map(|space| {
            let (root, _) = repository(space.folder())?;
            Some((root.canonicalize().ok()?, space))
        })
    }

    /// Has git look at what would be lost with the worktree of a space.
    fn look_for_loss(&mut self, pane: PaneId, tx: &mut Tx) {
        let Some(workspace) = self.core.workspace() else {
            return;
        };
        let Some(space) = workspace.layout().space_of(pane) else {
            return;
        };
        let terminals = panes(space).filter_map(|pane| workspace.terminal(pane));
        let shells = terminals.filter_map(|terminal| match terminal.known.state {
            Runs::Running { pid } => Some(pid),
            Runs::Starting | Runs::Ended { .. } | Runs::Failed(_) | Runs::Killed => None,
        });
        let (folder, shells) = (space.folder().to_owned(), shells.collect());
        let ticket = self.worktrees.ask(Question::Loss { folder, shells });
        self.ask_about(pane, Asks::Loss, Git::Works(ticket), tx);
    }

    /// Closes the space of a worktree, which is then removed. Asks again if that ends a program that the
    /// user has not `agreed` to end.
    fn agree_to_remove(&mut self, pane: PaneId, agreed: &[String], removal: Removal, tx: &mut Tx) {
        if let Some(why) = self.in_the_way(&removal.root, pane) {
            return self.ask_about(pane, Asks::Loss, Git::Failed(why), tx);
        }
        let programs = self.programs(pane);
        if !programs.iter().all(|program| agreed.contains(program)) {
            let git = more_run(agreed);
            return self.ask_about(pane, Asks::Remove(programs, removal), git, tx);
        }
        let space = self.layout().and_then(|layout| layout.space_of(pane));
        let Some(space) = space else { return };
        let panes = panes(space).collect();
        let ticket = self.worktrees.ticket();
        let asks = Asks::Removing(removal.root.clone());
        self.ask_about(pane, asks, Git::Works(ticket), tx);
        self.change(tx, |layout| layout.close_space(pane));
        self.removals.push(Closing {
            panes,
            removal,
            ticket,
        });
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
        let Some(at) = removals.position(|closing| closing.panes.iter().all(is_closed)) else {
            return;
        };
        let Closing {
            removal, ticket, ..
        } = self.removals.swap_remove(at);
        // Perhaps there is another one.
        tx.request_poll();
        self.worktrees.ask_as(ticket, Question::Remove(removal));
    }

    /// Why the space of a pane is not to close for the worktree in a folder.
    fn in_the_way(&self, root: &Path, pane: PaneId) -> Option<String> {
        let layout = self.layout()?;
        let its = layout.space_of(pane)?;
        let is_in = |space: &Space| {
            let folder = space.folder().canonicalize();
            folder.is_ok_and(|folder| folder.starts_with(root))
        };
        let mut others = layout.spaces().iter();
        let other = others.find(|space| !std::ptr::eq(*space, its) && is_in(space));
        match other {
            // Its shell went elsewhere since the user asked.
            _ if !is_in(its) => Some("The space is no longer in that worktree.".to_owned()),
            Some(other) => Some(format!(
                "Another space, {}, is in this folder too.",
                other.name
            )),
            None => None,
        }
    }

    /// Takes in what became of a worktree. If it is still there, its space opens again.
    fn hear_removed(&mut self, ticket: Ticket, removed: Removed, tx: &mut Tx) {
        let waits = self.waiting(ticket).is_some();
        let (root, asks, why) = match removed {
            Removed::All if waits => return self.close_dialog(tx),
            Removed::All => return,
            Removed::LosesMore(removal) => {
                let why = "It is not removed, as there is more in it now.".to_owned();
                let root = removal.root.clone();
                (root, Asks::Remove(Vec::new(), removal), why)
            }
            Removed::Kept { root, why } => (root, Asks::Loss, why.to_string()),
            Removed::Part { root, why } => {
                let root = shorten(&root);
                let why = format!("The worktree is removed, but {root} still has files. {why}");
                return self.fail(ticket, why);
            }
        };
        match self.reopen(&root, tx) {
            Some(pane) if waits => self.ask_about(pane, asks, Git::Failed(why), tx),
            Some(_) | None => self.fail(ticket, format!("{}: {why}", shorten(&root))),
        }
    }

    /// Takes in what git did. Returns whether there was something.
    pub(crate) fn hear_git(&mut self, tx: &mut Tx) -> bool {
        let Some(Answer { ticket, found }) = self.worktrees.answer() else {
            return false;
        };
        // Perhaps there is another one.
        tx.request_poll();
        match found {
            Found::New(Ok(New { folder, but })) => {
                if self.waiting(ticket).is_some() {
                    self.close_dialog(tx);
                }
                if let Some(why) = but {
                    let folder = shorten(Path::new(&folder));
                    self.failures.push((ticket, format!("{folder}: {why}")));
                }
                self.open_folder(folder, tx);
            }
            Found::New(Err(why)) => self.fail(ticket, why.to_string()),
            Found::All(all) => self.hear_all(ticket, all),
            Found::Loss(loss) => self.hear_loss(ticket, loss, tx),
            Found::Removed(removed) => self.hear_removed(ticket, removed, tx),
        }
        true
    }

    fn hear_all(&mut self, ticket: Ticket, all: Result<Vec<Listed>, Problem>) {
        // Else the user turned to something else.
        if self.waiting(ticket).is_none() {
            return;
        }
        let all = all.map(|all| {
            let roots: Vec<_> = self.roots().map(|(root, _)| root).collect();
            let has_space = |listed: Listed| {
                let root = Path::new(&listed.worktree.folder).canonicalize();
                let is_open = root.is_ok_and(|root| roots.contains(&root));
                (listed, is_open)
            };
            all.into_iter().map(has_space).collect()
        });
        if let Some(dialog) = self.waiting(ticket)
            && let Asks::Open(choices) = &mut dialog.asks
        {
            dialog.git = match all {
                Ok(all) => {
                    choices.all = all;
                    Git::Rests
                }
                Err(why) => Git::Failed(why.to_string()),
            };
        }
    }

    fn hear_loss(&mut self, ticket: Ticket, loss: Result<Removal, Problem>, tx: &mut Tx) {
        let Some(dialog) = self.waiting(ticket) else {
            return;
        };
        let removal = match loss {
            Ok(removal) => removal,
            Err(why) => return dialog.git = Git::Failed(why.to_string()),
        };
        let Some(pane) = self.asked_space().map(Space::focused) else {
            return self.close_dialog(tx);
        };
        let (asks, git) = match self.in_the_way(&removal.root, pane) {
            Some(why) => (Asks::Loss, Git::Failed(why)),
            None => (Asks::Remove(self.programs(pane), removal), Git::Rests),
        };
        self.ask_about(pane, asks, git, tx);
    }

    /// Says why git failed, in the dialog that waits for it, or else over the panes.
    fn fail(&mut self, ticket: Ticket, why: String) {
        match self.waiting(ticket) {
            Some(dialog) => dialog.git = Git::Failed(why),
            None => self.failures.push((ticket, why)),
        }
    }
}

/// Why the user is asked again, if they have `agreed` to end some programs.
fn more_run(agreed: &[String]) -> Git {
    if agreed.is_empty() {
        return Git::Rests;
    }
    Git::Failed("Another program runs by now.".to_owned())
}

fn panes(space: &Space) -> impl Iterator<Item = PaneId> {
    let panes = space.tabs().iter().flat_map(|tab| tab.root().panes());
    panes.map(|pane| pane.id)
}

/// What failed when no dialog waited for it any more.
pub(crate) fn failures(s: &State) -> impl Iterator<Item = El> {
    let look = s.look();
    s.failures.iter().map(move |(ticket, why)| {
        let ticket = *ticket;
        let why = text(why.clone())
            .font(TOLD)
            .color(look.blocked)
            .wrap_anywhere()
            .w_full();
        let why = scrolls(format!("failure-{ticket:?}"), iter::once(why));
        let hide = move |s: &mut State, _: &mut Tx| s.failures.retain(|(its, _)| *its != ticket);
        row()
            .w_full()
            .px(16.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .child(why.grow(1.0).min_w(0.0).max_h(MOST_SAID))
            .child(word(look, "OK", hide))
    })
}

/// Lines that scroll if there is no room for them all.
fn scrolls(key: String, lines: impl Iterator<Item = El>) -> El {
    col()
        .key(key)
        .w_full()
        .shrink()
        .min_h(0.0)
        .gap(10.0)
        .scroll(ScrollSpec::default())
        .children(lines)
}

/// The dialog in the middle of what is before the panel. A page there would cover it.
pub(crate) fn dialog(look: &Look, dialog: &Dialog) -> El {
    let Dialog {
        about, asks, git, ..
    } = dialog;
    let told = |said: String, colour| {
        let said = text(said).font(TOLD).color(colour).wrap_anywhere();
        said.w_full()
    };
    let [width, height] = match asks {
        Asks::Open(_) => LIST,
        Asks::Close(_) | Asks::New(..) | Asks::Loss | Asks::Remove(..) | Asks::Removing(_) => {
            [WIDTH, HEIGHT]
        }
    };
    let title = |said: String| {
        let title = text(said).font(TITLE).color(look.text);
        title.truncate().w_full()
    };
    let area = area(look, width).padding(16.0).gap(10.0);
    // What takes the keys, if there is no field.
    let keys = |area: El| {
        area.key(Part::DIALOG)
            .focusable(true)
            .no_focus_ring()
            .on_key(|s: &mut State, event, tx| {
                let agrees = event.key == Key::Enter;
                if agrees {
                    s.agree(tx);
                }
                agrees
            })
    };
    let area = match asks {
        Asks::Close(programs) => keys(area)
            .min_h(height)
            .child(title(format!("Close space {about}?")))
            .child(told(ends(programs), look.blocked)),
        Asks::New(_, edit) => {
            let folder = shorten(&worktree::folder());
            let detail = format!(
                "A new space on a checkout in {folder}/{about}/. A branch that is there, also at a \
                 remote, is checked out. A new one starts from here."
            );
            area.min_h(height)
                .child(title(format!("New worktree of {about}")))
                .child(told(detail, look.muted))
                .child(self::field_for(look, edit, "branch name"))
        }
        Asks::Open(choices) => {
            let shown = choices.shown();
            let count = match (shown.len(), choices.all.len()) {
                (_, 0) => String::new(),
                (shown, all) if shown == all => format!("{all} checkouts"),
                (shown, all) => format!("{shown}/{all} checkouts"),
            };
            let count = text(count).font(SMALL).color(look.dim);
            area.h(height)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(title(format!("Open worktree of {about}")).min_w(0.0))
                        .child(count),
                )
                .child(
                    field_for(look, &choices.filter, "filter worktrees")
                        .on_key_preview(State::walk_choices),
                )
                .child(list(look, choices, &shown, git))
        }
        Asks::Loss => keys(area)
            .min_h(height)
            .child(title(format!("Remove worktree {about}?"))),
        Asks::Remove(programs, removal) => {
            let mut detail = format!("Closes the space and deletes {}.", shorten(&removal.root));
            if let Some(branch) = &removal.branch {
                detail.push_str(&format!(" The branch {branch} stays."));
            }
            let programs = (!programs.is_empty()).then(|| ends(programs));
            let lost = programs.into_iter().chain(lost(removal));
            keys(area)
                .min_h(height)
                .child(title(format!("Remove worktree {about}?")))
                .child(told(detail, look.muted))
                .child(scrolls(
                    "lost".to_owned(),
                    lost.map(|line| told(line, look.blocked)),
                ))
        }
        Asks::Removing(root) => {
            let detail = format!("Closes the space and deletes {}.", shorten(root));
            keys(area)
                .min_h(height)
                .child(title(format!("Remove worktree {about}?")))
                .child(told(detail, look.muted))
        }
    };
    let failed = match git {
        Git::Failed(why) => {
            let why = scrolls(
                "failed".to_owned(),
                iter::once(told(why.clone(), look.blocked)),
            );
            Some(why.max_h(MOST_SAID))
        }
        Git::Rests | Git::Works(_) => None,
    };
    let filler = (!matches!(asks, Asks::Open(_))).then(|| row().grow(1.0));
    in_the_middle(
        area.children(failed)
            .children(filler)
            .child(hints(look, asks, git)),
    )
}

/// The box of a dialog.
pub(crate) fn area(look: &Look, width: f32) -> El {
    col()
        .role("dialog")
        .w(width)
        .max_w_frac(1.0)
        .max_h_frac(1.0)
        .radius(10.0)
        .fill(look.surface)
        .border(LINE, look.border)
        .shadow(8.0, 32.0, Color::srgb(0).alpha(0.4))
        .modal_tx(true, State::close_dialog)
}

/// Where the box of a dialog is.
pub(crate) fn in_the_middle(area: El) -> El {
    let around = row().absolute(0.0, 0.0).w_full().h_full();
    around.padding(16.0).center().child(area)
}

/// The worktrees that fit, and what each of them is.
fn list(look: &Look, choices: &Choices, shown: &[&(Listed, bool)], git: &Git) -> El {
    let at = choices.at(shown);
    let lines = shown.iter().enumerate();
    let lines = lines.map(|(this, (listed, is_open))| {
        let Listed {
            worktree,
            is_main,
            committed,
        } = listed;
        let mark = |said: String, colour| text(said).font(SMALL).color(colour);
        let main = is_main.then(|| mark("main checkout".to_owned(), look.dim));
        let last = if *is_open {
            Some(mark("open".to_owned(), look.accent))
        } else {
            let age = committed.and_then(|at| SystemTime::now().duration_since(at).ok());
            age.map(|age| mark(duration(age), look.dim))
        };
        let branch = worktree.branch.as_deref().unwrap_or("detached");
        let branch = text(branch.to_owned()).font(TOLD).color(look.text);
        let folder = shorten(Path::new(&worktree.folder));
        let folder = text(folder).font(SMALL).color(look.dim).truncate();
        let open = worktree.folder.clone();
        let line = col()
            .key(line_key(&worktree.folder))
            .w_full()
            .h(WORKTREE)
            .px(10.0)
            .gap(2.0)
            .justify_center()
            .radius(7.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(branch.truncate().grow(1.0).min_w(0.0))
                    .children(main)
                    .children(last),
            )
            .child(folder)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.close_dialog(tx);
                s.open_worktree(&open, tx);
            });
        if this == at {
            line.fill(look.on())
        } else {
            line.hover_fill(look.hovered())
        }
    });
    let none = match git {
        Git::Works(_) => Some("…"),
        Git::Rests if shown.is_empty() => Some("No worktree fits."),
        Git::Rests | Git::Failed(_) => None,
    };
    let none = none.map(|none| text(none).font(TOLD).color(look.dim).padding(10.0));
    col()
        .key("worktrees")
        .w_full()
        .flex_basis(0.0)
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .children(lines)
        .children(none)
}

fn line_key(folder: &str) -> String {
    format!("worktree-{folder}")
}

fn field_for(look: &Look, edit: &TextEdit, holds: &'static str) -> El {
    let field = field(look, edit)
        .key(Part::DIALOG)
        .label(holds)
        .placeholder(holds, look.dim)
        .w_full()
        .on_edit_opt(State::dialog_edit)
        .on_submit(State::agree);
    row()
        .w_full()
        .h(FIELD)
        .px(10.0)
        .center_y()
        .radius(6.0)
        .fill(look.chrome)
        .border(LINE, look.accent)
        .child(field)
}

/// What the keys do, which the mouse can press too.
fn hints(look: &Look, asks: &Asks, git: &Git) -> El {
    let hint = |said: &'static str| {
        let said = text(said).font(SMALL).color(look.dim);
        row().px(4.0).py(2.0).radius(4.0).child(said)
    };
    let word = |said: &'static str, does: fn(&mut State, &mut Tx)| {
        let word = hint(said).label(said).hover_fill(look.hovered());
        word.on_press(does)
    };
    let works = matches!(git, Git::Works(_));
    let agree = match asks {
        _ if works => None,
        Asks::Close(_) => Some("↵ close"),
        Asks::New(..) => Some("↵ create"),
        Asks::Open(_) => Some("↵ open"),
        Asks::Remove(..) => Some("↵ remove"),
        Asks::Loss | Asks::Removing(_) => None,
    };
    let walk = matches!(asks, Asks::Open(_)).then(|| hint("↑↓ choose"));
    let works = works.then(|| hint("working…"));
    let agree = agree.map(|agree| word(agree, State::agree));
    let leave = match asks {
        // git goes on.
        Asks::New(..) | Asks::Removing(_) if works.is_some() => "esc hide",
        _ => "esc cancel",
    };
    let hints = works.into_iter().chain(walk).chain(agree);
    row()
        .w_full()
        .gap(4.0)
        .justify_end()
        .center_y()
        .children(hints)
        .child(word(leave, State::close_dialog))
}

/// The programs that end when the space closes.
fn ends(programs: &[String]) -> String {
    format!("Still running, and ends: {}", programs.join(", "))
}

/// What is only in a worktree, a line for each kind.
fn lost(removal: &Removal) -> impl Iterator<Item = String> {
    let kinds = removal.loss.kinds().into_iter();
    let lines = kinds.filter(|(_, names)| !names.is_empty());
    let lines = lines.map(|(kind, names)| {
        let first: Vec<_> = names.iter().take(NAMED).map(String::as_str).collect();
        let more = match names.len().saturating_sub(NAMED) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        format!("{kind}: {}{more}", first.join(", "))
    });
    let head = (!removal.loss.is_empty()).then(|| "Only there, and lost with it:".to_owned());
    head.into_iter().chain(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::Worktree;

    #[test]
    fn what_is_typed_filters_the_worktrees_and_keeps_the_chosen_one() {
        let listed = |branch: Option<&str>, folder: &str| {
            let worktree = Worktree {
                folder: folder.to_owned(),
                branch: branch.map(str::to_owned),
                ..Worktree::default()
            };
            let listed = Listed {
                worktree,
                is_main: false,
                committed: None,
            };
            (listed, false)
        };
        let mut choices = Choices {
            all: vec![
                listed(Some("main"), "/a/app"),
                listed(Some("fix/Login"), "/w/fix-login"),
                listed(None, "/w/login-old"),
            ],
            ..Choices::default()
        };
        let mut type_in = |typed: &str, chosen: &str| {
            choices.filter = TextEdit::new(typed);
            choices.chosen = Some(chosen.to_owned());
            let shown = choices.shown();
            let at = choices.at(&shown);
            let shown = shown.iter().map(|(listed, _)| &*listed.worktree.folder);
            (shown.collect::<Vec<_>>().join(" "), at)
        };
        let of = |shown: &str, at| (shown.to_owned(), at);
        let all = "/a/app /w/fix-login /w/login-old";
        assert_eq!(type_in("", "/w/login-old"), of(all, 2));
        assert_eq!(
            type_in(" LOGIN ", "/w/login-old"),
            of("/w/fix-login /w/login-old", 1)
        );
        assert_eq!(type_in("main", "/w/login-old"), of("/a/app", 0));
        assert_eq!(type_in("nothing", "/a/app"), of("", 0));
    }

    #[test]
    fn a_press_right_after_a_question_does_not_lose_anything() {
        let mut dialog = Dialog {
            panes: Vec::new(),
            about: String::new(),
            asks: Asks::Close(Vec::new()),
            git: Git::Rests,
            since: Instant::now(),
            enter_is_down: false,
        };
        assert!(!dialog.can_agree());
        dialog.since -= TO_READ;
        assert!(dialog.can_agree());
        dialog.enter_is_down = true;
        assert!(!dialog.can_agree());
        dialog.enter_is_down = false;
        dialog.git = Git::Works(Ticket::default());
        assert!(!dialog.can_agree());
    }
}
