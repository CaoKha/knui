//! What the window shows and does. The layout says what is open. [`State::sync`] makes the
//! pages, the terminals and the keyboard follow it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, mem, ptr};

use knui_core::{
    Activity, Core, Direction, Layout, Page as SavedPage, PaneId, Space, Terminal, View, ViewId,
    Workspace, name, project,
};
use knui_wire::{Answer, PageId, Pick, Profile, QuestionId, Shortcut};
use rune::{
    El, FileDialogError, FileDialogOptions, FileDialogResult, PointerPress, TextEdit, Tx, WakeKey,
    Waker,
};

use crate::agents::Agents;
use crate::checkouts::Checkout;
use crate::dialog::{Closing, Dialog};
use crate::icons;
use crate::keyboard::Keyboard;
use crate::look::Look;
use crate::menu::{Choice, Deed, Menu, Menus, Offer, Pick as New, Selected, Sign, sign};
use crate::notices::Notices;
use crate::page as bar;
use crate::panel::{self, Panel};
use crate::preferences::Section;
use crate::settings::Settings;
use crate::sidebar::{self, Nest, Sidebar};
use crate::terminal::Terminals;
use crate::themes::Theme;
use crate::usage::Usage;
use crate::view;
use crate::web::{Asked, Change, Files, Page, PageMenu, Web, selected};
use crate::worktree::{Ticket, Worktrees};

/// How soon to look again for a page's window, which Rune makes with the first frame that has the page.
const WINDOW_CHECK: Duration = Duration::from_millis(10);
/// What a page shows before it has an address.
pub(crate) const NEW_PAGE: &str = "about:blank";

pub(crate) struct State {
    pub(crate) settings: Settings,
    pub(crate) core: Core,
    pub(crate) terminals: Terminals,
    pub(crate) web: Web,
    pub(crate) agents: Agents,
    pub(crate) sidebar: Sidebar,
    pub(crate) panel: Panel,
    pub(crate) menus: Menus,
    pub(crate) worktrees: Worktrees,
    pub(crate) removals: Vec<Closing>,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) usage: Usage,
    /// What the dialog of the settings shows, if it is open.
    pub(crate) preferences: Option<Section>,
    /// What went wrong while no dialog could say so.
    pub(crate) failures: Vec<(Ticket, String)>,
    notices: Notices,
    /// A menu that opens once no mouse button is down, as a page keeps the mouse until then.
    next_menu: Option<PageMenu>,
    /// Whether the window has the keyboard. If not, a page would take it from another program.
    active: bool,
    /// What last got the keyboard, unless it lost it to nothing.
    focused: Option<(PaneId, Part)>,
    /// What the command line asks for, until the layout is there.
    asked: Vec<Ask>,
    changes: Vec<Change>,
    pub(crate) keyboard: Keyboard,
    typed: Option<Typed>,
}

/// What the user types: the address of a page, or a name for the tab of a terminal.
struct Typed {
    pane: PaneId,
    edit: TextEdit,
    place: Place,
}

/// Where the field for that is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// Over the page, or in the tab.
    Top,
    /// In the line of the agent.
    Agents,
}

/// Something to open, unless it is open already.
pub(crate) enum Ask {
    Folder(String),
    Page(String),
}

#[derive(Clone, Copy)]
pub(crate) enum Way {
    Next,
    Previous,
}

impl Way {
    /// The position after or before `at` in a ring of `count`.
    pub(crate) fn from(self, at: usize, count: usize) -> usize {
        match self {
            Self::Next => (at + 1) % count,
            Self::Previous => (at + count - 1) % count,
        }
    }
}

/// What takes keys in a terminal's pane, or around a page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// The terminal or the page.
    Content,
    /// The field for the page's address, or for the name of the terminal's tab.
    Typed,
    /// The dialog over the panes, or the field in it.
    Dialog,
    /// The card over the sidebar.
    Usage,
    /// The dialog of the settings.
    Preferences,
    /// What takes the answer to a question of the page.
    Answer(QuestionId),
}

impl Part {
    /// There is one dialog at a time.
    pub(crate) const DIALOG: &str = "dialog";
    pub(crate) const USAGE: &str = "usage";
    pub(crate) const PREFERENCES: &str = "preferences";

    /// The key of its element.
    pub(crate) fn key(self, pane: PaneId) -> String {
        match self {
            Self::Content => format!("pane-{}", pane.0),
            Self::Typed => format!("typed-{}", pane.0),
            Self::Dialog => Self::DIALOG.to_owned(),
            Self::Usage => Self::USAGE.to_owned(),
            Self::Preferences => Self::PREFERENCES.to_owned(),
            Self::Answer(id) => format!("answer-{}-{}", pane.0, id.0),
        }
    }
}

pub(crate) fn page(pane: PaneId) -> PageId {
    PageId(pane.0)
}

pub(crate) fn pane(page: PageId) -> PaneId {
    PaneId(page.0)
}

/// The command of a terminal with the user's shell.
const SHELL: Vec<String> = Vec::new();

impl State {
    pub(crate) fn new(
        settings: Settings,
        web: Web,
        server: PathBuf,
        session: BTreeMap<String, String>,
        asked: Vec<Ask>,
        wake: Waker,
    ) -> Self {
        let palette = Terminals::palette(settings.look());
        Self {
            settings,
            core: Core::start(server, session, palette, wake.clone()),
            terminals: Terminals::new(wake.clone()),
            panel: Panel::new(wake.clone()),
            menus: Menus::new(wake.clone()),
            worktrees: Worktrees::new(wake.clone()),
            removals: Vec::new(),
            dialog: None,
            usage: Usage::new(wake.clone()),
            preferences: None,
            failures: Vec::new(),
            notices: Notices::new(),
            next_menu: None,
            web,
            agents: Agents::new(wake),
            sidebar: Sidebar::default(),
            active: false,
            focused: None,
            asked,
            changes: Vec::new(),
            keyboard: Keyboard::default(),
            typed: None,
        }
    }

    pub(crate) fn look(&self) -> &'static Look {
        self.settings.look()
    }

    pub(crate) fn layout(&self) -> Option<&Layout> {
        self.core.workspace().map(|workspace| workspace.layout())
    }

    fn shown_space(&self) -> Option<&Space> {
        self.layout()?.shown_space()
    }

    /// The terminal or page that should have the keyboard.
    pub(crate) fn chosen(&self) -> Option<PaneId> {
        self.shown_space().map(Space::focused)
    }

    pub(crate) fn has_panel(&self) -> bool {
        self.shown_space()
            .is_some_and(|space| space.panel().is_open())
    }

    fn shown_view(&self) -> Option<&View> {
        self.shown_space()?.panel().shown()
    }

    /// Whether the panel shows pull requests or issues.
    fn shows_list(&self) -> bool {
        matches!(self.shown_view(), Some(View::Pulls | View::Issues))
    }

    /// Changes the layout, and makes the window follow.
    pub(crate) fn change(&mut self, tx: &mut Tx, change: impl FnOnce(&mut Layout)) {
        if let Some(workspace) = self.core.workspace_mut() {
            change(workspace.change());
            // Their tabs may be out of sight.
            if let Some(space) = workspace.layout().shown_space() {
                tx.scroll_into_view(view::tab_key(space.shown_tab()));
                if let Some(shown) = space.panel().shown() {
                    tx.scroll_into_view(panel::tab_key(shown.id()));
                }
            }
            tx.request_poll();
        }
    }

    /// Shows a terminal or a page and gives it the keyboard.
    pub(crate) fn go(&mut self, pane: PaneId, tx: &mut Tx) {
        if self.chosen() == Some(pane) {
            // Perhaps something else in the window had the keyboard.
            self.refocus(tx);
        } else {
            self.change(tx, |layout| layout.focus(pane));
        }
    }

    /// The element of a pane got the keyboard, or lost it.
    pub(crate) fn focus_changed(&mut self, pane: PaneId, focused: bool, tx: &mut Tx) {
        if focused {
            // Else it was asked for, and the layout may want something else by now.
            let by_user =
                self.focused.replace((pane, Part::Content)) != Some((pane, Part::Content));
            if by_user && self.chosen() != Some(pane) {
                self.change(tx, |layout| layout.focus(pane));
            }
        } else {
            self.left(tx);
        }
        self.tell_terminals(tx);
    }

    /// Something lost the keyboard. After a press on what takes no keys, the pane gets it back.
    pub(crate) fn left(&mut self, tx: &mut Tx) {
        if self.active && tx.focused().is_none() {
            self.refocus(tx);
        }
    }

    /// Gives the keyboard to what should have it now.
    pub(crate) fn refocus(&mut self, tx: &mut Tx) {
        self.focused = None;
        tx.request_poll();
    }

    /// Takes the keyboard back if a question went whose button had it.
    pub(crate) fn question_went(&mut self, tx: &Tx) {
        self.focused
            .take_if(|(pane, part)| tx.focused() != Some(&part.key(*pane)));
    }

    /// The pane whose terminal or page has the keyboard, as far as Rune knows.
    fn focused_content(&self, tx: &Tx) -> Option<PaneId> {
        let (pane, part) = self.focused?;
        (part == Part::Content && tx.focused() == Some(&part.key(pane))).then_some(pane)
    }

    pub(crate) fn activate(&mut self, active: bool, tx: &mut Tx) {
        self.active = active;
        // A press can take the keyboard from a page before it makes the window active.
        self.left(tx);
        self.menus.activate(active);
        if active {
            self.notices.clear();
        }
        self.tell_terminals(tx);
        // Else another window has the keyboard, perhaps one that a page opened.
        let focused = self.focused_content(tx).filter(|_| active);
        self.web.focus(focused.map(page));
    }

    fn tell_terminals(&mut self, tx: &mut Tx) {
        let focused = self.focused_content(tx).filter(|_| self.active);
        self.terminals.focus(focused);
        tx.request_poll();
    }

    pub(crate) fn run(&mut self, shortcut: Shortcut, tx: &mut Tx) {
        self.close_dialog(tx);
        if shortcut == Shortcut::NewSpace {
            return self.new_space(tx);
        }
        if shortcut == Shortcut::Panel {
            return self.toggle_panel(tx);
        }
        if let Some(next) = self.next(shortcut) {
            return self.go(next, tx);
        }
        let Some(space) = self.shown_space() else {
            return;
        };
        let (focused, terminal) = (space.focused(), space.shown_tab().focused());
        match shortcut {
            Shortcut::NewTerminal => self.change(tx, |layout| {
                layout.open_tab(terminal, SHELL);
            }),
            Shortcut::NewPage => self.open_page(tx),
            Shortcut::SplitRight => self.split(terminal, Direction::Right, tx),
            Shortcut::SplitDown => self.split(terminal, Direction::Down, tx),
            Shortcut::Close => self.change(tx, |layout| layout.close(focused)),
            Shortcut::Reload => self.reload(focused, tx),
            Shortcut::Address => self.type_address(focused, tx),
            Shortcut::NewSpace
            | Shortcut::Panel
            | Shortcut::NextPane
            | Shortcut::PreviousPane
            | Shortcut::NextTab
            | Shortcut::PreviousTab
            | Shortcut::NextSpace
            | Shortcut::PreviousSpace => {}
        }
    }

    /// The terminal or page that a shortcut goes to.
    fn next(&self, shortcut: Shortcut) -> Option<PaneId> {
        let layout = self.layout()?;
        let space = layout.shown_space()?;
        let (tab, panel) = (space.shown_tab(), space.panel());
        let beside = |way: Way, ids: Vec<PaneId>| {
            let at = ids.iter().position(|id| *id == space.focused())?;
            Some(ids[way.from(at, ids.len())])
        };
        let in_sight = |way| {
            let panes = tab.root().panes().map(|pane| pane.id);
            let page = panel.shown_page().map(|page| page.id);
            beside(way, panes.chain(page).collect())
        };
        // Those of the panel while its page has the keyboard. Its lists take no keys.
        let tabs = |way| {
            if space.focused() == tab.focused() {
                let tabs = space.tabs().iter().map(|tab| tab.focused());
                return beside(way, tabs.collect());
            }
            let pages = panel.views().iter().filter_map(|view| match view {
                View::Page(page) => Some(page.id),
                View::Changes | View::Pulls | View::Issues => None,
            });
            beside(way, pages.collect())
        };
        let spaces = |way: Way| {
            let nests = self.sidebar.nests(layout);
            let order: Vec<_> = nests.iter().flat_map(Nest::spaces).collect();
            let at = order.iter().position(|at| *at == layout.shown())?;
            Some(layout.spaces()[order[way.from(at, order.len())]].focused())
        };
        match shortcut {
            Shortcut::NextPane => in_sight(Way::Next),
            Shortcut::PreviousPane => in_sight(Way::Previous),
            Shortcut::NextTab => tabs(Way::Next),
            Shortcut::PreviousTab => tabs(Way::Previous),
            Shortcut::NextSpace => spaces(Way::Next),
            Shortcut::PreviousSpace => spaces(Way::Previous),
            Shortcut::NewSpace
            | Shortcut::NewTerminal
            | Shortcut::NewPage
            | Shortcut::SplitRight
            | Shortcut::SplitDown
            | Shortcut::Close
            | Shortcut::Reload
            | Shortcut::Address
            | Shortcut::Panel => None,
        }
    }

    fn split(&mut self, beside: PaneId, direction: Direction, tx: &mut Tx) {
        self.change(tx, |layout| {
            layout.split(beside, direction, SHELL);
        });
    }

    /// Opens what the user picked from a menu.
    pub(crate) fn pick(&mut self, new: New, tx: &mut Tx) {
        match new {
            New::Terminal => self.run(Shortcut::NewTerminal, tx),
            New::Agent(agent) => {
                let beside = self.shown_space().map(|space| space.shown_tab().focused());
                if let (Some(beside), Some(command)) = (beside, agent.command()) {
                    self.change(tx, |layout| {
                        layout.open_tab(beside, command);
                    });
                }
            }
            New::Page => self.open_page(tx),
            New::Changes => self.change(tx, |layout| layout.show(ViewId::Changes)),
            New::Pulls => self.change(tx, |layout| layout.show(ViewId::Pulls)),
            New::Issues => self.change(tx, |layout| layout.show(ViewId::Issues)),
        }
    }

    /// Shows a page of the shown space, or opens it there.
    pub(crate) fn open_link(&mut self, url: &str, tx: &mut Tx) {
        let views = self.shown_space().map(|space| space.panel().views());
        let open = views.into_iter().flatten().find_map(|view| match view {
            View::Page(page) if page.url == url && !page.agents => Some(page.id),
            View::Page(_) | View::Changes | View::Pulls | View::Issues => None,
        });
        self.change(tx, |layout| match open {
            Some(page) => layout.focus(page),
            None => {
                layout.open_page(url.to_owned());
            }
        });
    }

    fn open_page(&mut self, tx: &mut Tx) {
        let mut new = None;
        self.change(tx, |layout| new = layout.open_page(NEW_PAGE.to_owned()));
        if let Some(pane) = new {
            self.type_for(pane, TextEdit::default(), Place::Top, tx);
        }
    }

    /// Makes room for something else to type. A name that was typed until now counts.
    fn end_typed(&mut self, tx: &mut Tx) {
        self.close_dialog(tx);
        if let Some(old) = self.typed.take() {
            self.change(tx, |layout| layout.name_tab(old.pane, &old.edit.text));
        }
    }

    /// Lets the user type something for a pane.
    fn type_for(&mut self, pane: PaneId, edit: TextEdit, place: Place, tx: &mut Tx) {
        self.end_typed(tx);
        self.typed = Some(Typed { pane, edit, place });
    }

    pub(crate) fn typed(&self, pane: PaneId) -> Option<&TextEdit> {
        let typed = self.typed.as_ref().filter(|typed| typed.pane == pane);
        typed.map(|typed| &typed.edit)
    }

    /// Where the field for a pane is, if it has one. An agent that ends has no line, so it goes on in the tab.
    pub(crate) fn typed_at(&self, pane: PaneId) -> Option<Place> {
        let typed = self.typed.as_ref().filter(|typed| typed.pane == pane)?;
        Some(self.activity(pane).map_or(Place::Top, |_| typed.place))
    }

    pub(crate) fn typed_edit(&mut self) -> Option<&mut TextEdit> {
        self.typed.as_mut().map(|typed| &mut typed.edit)
    }

    /// Lets the user type another address for a page.
    pub(crate) fn type_address(&mut self, pane: PaneId, tx: &mut Tx) {
        let Some(page) = self.web.page(page(pane)) else {
            return;
        };
        if !self.web.has_engine() {
            return;
        }
        let url = if page.url == NEW_PAGE { "" } else { &page.url };
        let edit = selected(url);
        self.type_for(pane, edit, Place::Top, tx);
        self.go(pane, tx);
    }

    /// Goes to the typed address.
    pub(crate) fn visit(&mut self, tx: &mut Tx) {
        if let Some(Typed { pane, edit, .. }) = self.typed.take() {
            if !edit.text.trim().is_empty() {
                self.web.load(page(pane), bar::address(&edit.text));
            }
            self.go(pane, tx);
        }
    }

    pub(crate) fn leave_typed(&mut self, tx: &mut Tx) {
        if let Some(typed) = self.typed.take() {
            self.go(typed.pane, tx);
        }
    }

    /// The keyboard went elsewhere.
    pub(crate) fn forget_address(&mut self, pane: PaneId, tx: &mut Tx) {
        self.typed.take_if(|typed| typed.pane == pane);
        self.left(tx);
    }

    /// Lets the user type a name for the tab of a terminal.
    pub(crate) fn rename_tab(&mut self, pane: PaneId, place: Place, tx: &mut Tx) {
        self.end_typed(tx);
        let Some(tab) = self.layout().and_then(|layout| layout.tab_of(pane)) else {
            return;
        };
        let edit = selected(tab.name().unwrap_or_default());
        self.type_for(pane, edit, place, tx);
        self.go(pane, tx);
    }

    /// Gives a tab the typed name, also when the keyboard went elsewhere.
    pub(crate) fn name_tab(&mut self, pane: PaneId, tx: &mut Tx) {
        if let Some(typed) = self.typed.take_if(|typed| typed.pane == pane) {
            self.change(tx, |layout| layout.name_tab(pane, &typed.edit.text));
        }
        self.left(tx);
    }

    pub(crate) fn back(&mut self, pane: PaneId, _: &mut Tx) {
        self.web.back(page(pane));
    }

    pub(crate) fn forward(&mut self, pane: PaneId, _: &mut Tx) {
        self.web.forward(page(pane));
    }

    pub(crate) fn toggle_ads(&mut self, pane: PaneId, _: &mut Tx) {
        self.web.toggle_ads(page(pane));
    }

    pub(crate) fn toggle_scheme(&mut self, pane: PaneId, _: &mut Tx) {
        self.web.toggle_scheme(page(pane));
    }

    pub(crate) fn stop(&mut self, pane: PaneId, _: &mut Tx) {
        self.web.stop(page(pane));
    }

    /// Cancels the download that runs, or shows the file of one that is over.
    pub(crate) fn end_download(&mut self, pane: PaneId, tx: &mut Tx) {
        if let Some(file) = self.web.end_download(page(pane))
            && let Err(error) = tx.reveal_path(&file)
        {
            eprintln!("knui: can't show {file}: {error}");
        }
    }

    pub(crate) fn answer(
        &mut self,
        pane: PaneId,
        id: QuestionId,
        answer: impl FnOnce(&Asked) -> Answer,
        tx: &mut Tx,
    ) {
        self.web.answer(page(pane), id, answer);
        self.go(pane, tx);
    }

    /// Loads a page again, or starts the program of a terminal again after it ended.
    pub(crate) fn reload(&mut self, pane: PaneId, tx: &mut Tx) {
        if self.web.page(page(pane)).is_some() {
            if self.web.has_engine() {
                self.web.reload(page(pane));
            } else {
                self.web.start_engine();
            }
        } else if let Some(workspace) = self.core.workspace_mut() {
            workspace.restart(pane);
        }
        tx.request_poll();
    }

    /// Opens a space with a shell where the user works now.
    pub(crate) fn new_space(&mut self, tx: &mut Tx) {
        let here = self.core.workspace().and_then(|workspace| {
            let space = workspace.layout().shown_space()?;
            // The program can be in a folder that is deleted.
            let folder = working_folder(workspace).filter(|folder| folder.is_dir());
            folder.and_then(Path::to_str).or(space.folder().to_str())
        });
        let folder = here.map_or_else(home, str::to_owned);
        let name = name(project(Path::new(&folder)));
        self.change(tx, |layout| {
            layout.open_space(name, folder, SHELL);
        });
        if let Some(space) = self.shown_space() {
            tx.scroll_into_view(sidebar::space_key(space));
        }
    }

    pub(crate) fn open_folder(&mut self, folder: String, tx: &mut Tx) {
        self.ask(Ask::Folder(folder), tx);
    }

    pub(crate) fn ask(&mut self, ask: Ask, tx: &mut Tx) {
        self.asked.push(ask);
        tx.request_poll();
    }

    /// Opens a folder that had a space until now. Returns its pane.
    pub(crate) fn reopen(&mut self, folder: &Path, tx: &mut Tx) -> Option<PaneId> {
        let ask = Ask::Folder(folder.to_str()?.to_owned());
        let layout = self.core.workspace_mut()?.change();
        let pane = find(layout, &ask).unwrap_or_else(|| open(layout, ask));
        self.go(pane, tx);
        Some(pane)
    }

    pub(crate) fn toggle_panel(&mut self, tx: &mut Tx) {
        self.change(tx, Layout::toggle_panel);
    }

    /// Opens what was asked for, and shows the first of it.
    fn open_asked(&mut self, tx: &mut Tx) {
        let Some(workspace) = self.core.workspace_mut() else {
            return;
        };
        let mut first = None;
        for ask in mem::take(&mut self.asked) {
            let layout = workspace.change();
            let pane = find(layout, &ask).unwrap_or_else(|| open(layout, ask));
            // The next one belongs beside it.
            layout.focus(pane);
            first.get_or_insert(pane);
        }
        if let Some(first) = first {
            self.go(first, tx);
        }
    }

    fn react(&mut self, change: Change, tx: &mut Tx) {
        match change {
            // The view shows it.
            Change::Titled | Change::Opened | Change::Crashed => {}
            Change::Asks => self.see_dialogs(),
            Change::Did { page, did } => self.did(pane(page), did),
            Change::EngineEnded => {
                self.agents.engine_ended();
                self.next_menu = None;
                if self.menus.question().is_some() {
                    self.menus.close();
                }
                let focused = self.focused_content(tx);
                if focused.is_some_and(|pane| self.web.page(page(pane)).is_some()) {
                    // The page's window went with it, but Rune believes that it has the keyboard.
                    self.focused = None;
                    tx.blur();
                }
                if !self.web.has_engine() {
                    let web = &self.web;
                    self.typed
                        .take_if(|typed| web.page(page(typed.pane)).is_some());
                }
            }
            Change::Moved { page, leaves } => {
                let pane = pane(page);
                let url = self.web.page(page).map(|page| page.url.clone());
                let saved = self.layout().and_then(|layout| layout.page(pane));
                if let (Some(url), Some(saved)) = (url, saved)
                    && saved.url != url
                {
                    self.change(tx, |layout| layout.set_url(pane, url));
                }
                if leaves {
                    self.left_site(pane, tx);
                }
            }
            Change::NewPage { beside, url } => self.change(tx, |layout| {
                layout.open_page_beside(pane(beside), url);
            }),
            Change::AsksFiles(files) => pick_files(files, tx),
            Change::AsksMenu(menu) => {
                self.close_menu();
                self.next_menu = Some(menu);
            }
            Change::Withdrawn(question) => {
                self.next_menu.take_if(|menu| menu.id == question);
                if self.menus.question() == Some(question) {
                    self.menus.close();
                }
                self.question_went(tx);
            }
            Change::Closed(page) => {
                let pane = pane(page);
                if self
                    .layout()
                    .is_some_and(|layout| layout.page(pane).is_some())
                {
                    self.change(tx, |layout| layout.close(pane));
                }
            }
            Change::Pressed(page) => {
                // Rune hears nothing of it if a page still had the mouse as the menu opened.
                if self.menus.question().is_some() {
                    self.close_menu();
                }
                if self.dialog.is_some() || self.usage.is_open() || self.preferences.is_some() {
                    self.close_dialog(tx);
                    self.change(tx, |layout| layout.focus(pane(page)));
                }
                tx.focus_when_shown(Part::Content.key(pane(page)), false);
            }
            Change::TabbedOut { page, backward } => {
                if let Some(page) = self.web.page(page) {
                    page.view.tabbed_out(backward);
                }
            }
            Change::Shortcut(shortcut) => {
                self.run(shortcut, tx);
                self.follow_focus(true, tx);
            }
        }
    }

    /// Opens a menu under its +, or closes it.
    pub(crate) fn toggle_menu(&mut self, menu: Menu, button: [f32; 4], scale: f32) {
        let closed = self.close_menu();
        if !matches!(closed, Some(Offer::New(closed, _)) if closed == menu) {
            self.menus.open_under(self.look(), menu, button, scale);
        }
    }

    /// Offers what can be done with the space of a pane.
    pub(crate) fn offer_deeds(&mut self, pane: PaneId, at: PointerPress, tx: &mut Tx) {
        self.close_menu();
        let space = self.layout().and_then(|layout| layout.space_of(pane));
        let checkout = space.and_then(|space| Checkout::of(space.folder()));
        let mut deeds = Vec::new();
        if let Some(checkout) = checkout {
            deeds.extend([Some(Deed::NewWorktree), Some(Deed::OpenWorktree), None]);
            if checkout.is_linked {
                deeds.push(Some(Deed::RemoveWorktree));
            }
        }
        deeds.push(Some(Deed::Close));
        self.menus
            .open_deeds(self.look(), pane, deeds, at, tx.scale());
    }

    /// Offers to rename the tab of a terminal, with the field in this place.
    pub(crate) fn offer_name(&mut self, pane: PaneId, place: Place, at: PointerPress, tx: &mut Tx) {
        self.close_menu();
        let deeds = vec![Some(Deed::RenameTab(place))];
        self.menus
            .open_deeds(self.look(), pane, deeds, at, tx.scale());
    }

    /// Offers what can be done with code that is selected in the changes. The agents are those of the
    /// space, the ones on screen first.
    pub(crate) fn offer_code(
        &mut self,
        code: String,
        excerpt: String,
        at: PointerPress,
        tx: &mut Tx,
    ) {
        self.close_menu();
        let Some(space) = self.layout().and_then(Layout::shown_space) else {
            return;
        };
        let panes = space.tabs().iter().flat_map(|tab| {
            let panes = tab.root().panes();
            panes.map(move |pane| (tab, pane.id))
        });
        let mut agents: Vec<_> = panes.filter(|(_, pane)| self.takes_code(*pane)).collect();
        agents.sort_by_key(|(tab, _)| !ptr::eq(*tab, space.shown_tab()));
        let agents = agents.into_iter().map(|(tab, pane)| {
            // The name of a tab is for all that is in it.
            let is_alone = tab.root().panes().nth(1).is_none();
            let title = tab.name().filter(|_| is_alone);
            let title = title.unwrap_or_else(|| self.pane_title(pane));
            (pane, self.pane_sign(pane), title.to_owned())
        });
        let agents = agents.collect();
        self.menus.open_code(
            self.look(),
            Selected { code, excerpt },
            agents,
            at,
            tx.scale(),
        );
    }

    /// Whether an agent in a pane waits for what the user types. Only then does it say what it does. For
    /// another program each line of a text could end with Enter, and a shell would run them.
    fn takes_code(&self, pane: PaneId) -> bool {
        let workspace = self.core.workspace();
        workspace.is_some_and(|it| it.is_running(pane)) && self.activity(pane).is_some()
    }

    /// Puts code before an agent, so that the user can ask about it.
    fn send_code(&mut self, pane: PaneId, excerpt: String, tx: &mut Tx) {
        if !self.takes_code(pane) {
            let why = "The agent has ended, so it did not get the code.".to_owned();
            return self.failures.push((self.worktrees.ticket(), why));
        }
        tx.clear_text_selection();
        self.terminals.paste(pane, excerpt);
        self.go(pane, tx);
    }

    /// Closes the menu that is open or waits, and tells its page. Returns what was open.
    fn close_menu(&mut self) -> Option<Offer> {
        if let Some(waits) = self.next_menu.take() {
            self.web.answer_menu(waits.id, None);
        }
        let closed = self.menus.close();
        if let Some(Offer::OfPage(question, _)) = &closed {
            self.web.answer_menu(*question, None);
        }
        closed
    }

    fn open_next_menu(&mut self, tx: &mut Tx) {
        let Some(menu) = self.next_menu.take() else {
            return;
        };
        let view = self.web.a_window();
        let pressed = view.map(|view| self.keyboard.is_pressed(view));
        if let Some(Ok(true)) = pressed {
            self.next_menu = Some(menu);
            return tx.wake_after(WINDOW_CHECK);
        }
        let question = menu.id;
        if !self.menus.open_page(self.look(), menu, tx.scale()) {
            self.web.answer_menu(question, None);
        }
    }

    /// Makes the pages, the terminals and the keyboard follow the layout. Returns whether a terminal
    /// has to be drawn again.
    fn sync(&mut self, tx: &mut Tx) -> bool {
        let Some(workspace) = self.core.workspace() else {
            return false;
        };
        let layout = workspace.layout();
        for saved in layout.pages() {
            if self.web.page(page(saved.id)).is_none() {
                let profile = if saved.agents {
                    Profile::Agents
                } else {
                    Profile::User
                };
                self.web.open(page(saved.id), saved.url.clone(), profile);
            }
        }
        self.web.retain(|page| layout.page(pane(page)).is_some());
        self.agents.retain(|pane| layout.page(pane).is_some());
        self.terminals.retain(|id| layout.pane(id).is_some());

        let space = layout.shown_space();
        let shown = space.and_then(|space| space.panel().shown_page());
        self.web.show_only(shown.map(|shown| page(shown.id)));
        // What the page asks itself comes first.
        let own = |id: PaneId| self.web.page(page(id)).and_then(Page::question);
        let asks = shown.map(|shown| shown.id).filter(|id| own(*id).is_none());
        self.agents.see(asks);
        let panes = space.map(|space| space.shown_tab().root().panes());
        let terminals = panes.into_iter().flatten();
        let terminals = terminals.map(|pane| (pane.id, workspace.is_running(pane.id)));
        let changed = self.terminals.update(terminals, tx);

        self.follow_focus(self.active, tx);
        changed
    }

    /// What should have the keyboard.
    fn wanted_focus(&self) -> Option<(PaneId, Part)> {
        if let Some(dialog) = &self.dialog {
            return Some((dialog.pane()?, Part::Dialog));
        }
        let pane = self.chosen()?;
        if self.usage.is_open() {
            return Some((pane, Part::Usage));
        }
        if self.preferences.is_some() {
            return Some((pane, Part::Preferences));
        }
        let question = self.web.page(page(pane)).and_then(Page::question);
        let part = match question.filter(|asked| asked.is_dialog()) {
            _ if self.typed(pane).is_some() => Part::Typed,
            Some(asked) => Part::Answer(asked.id),
            None => Part::Content,
        };
        Some((pane, part))
    }

    /// Gives the keyboard to what should have it. `ours` says that this window or a page in it has it:
    /// Rune would take it for a page even from another program's window.
    fn follow_focus(&mut self, ours: bool, tx: &mut Tx) {
        let focused = self.wanted_focus();
        if focused == self.focused {
            return;
        }
        let is_page = focused.is_some_and(|(pane, part)| {
            part == Part::Content && self.web.page(page(pane)).is_some()
        });
        if is_page && !ours {
            if self.focused.take().is_some() {
                // Else Rune picks something when what had the keyboard goes.
                tx.blur();
            }
            return;
        }
        if self.keyboard.waits_for_press() {
            return tx.wake_after(WINDOW_CHECK);
        }
        self.focused = focused;
        if let Some((pane, part)) = focused {
            tx.focus_when_shown(part.key(pane), false);
        }
    }

    /// Keeps the keys from all pages but the one that has the keyboard.
    fn claim_keys(&mut self, tx: &mut Tx) {
        let focused = self.focused_content(tx);
        let of_page = focused.map(page).filter(|page| self.web.takes_keys(*page));
        if self.web.allow_keyboard(of_page)
            && self.active
            && let Some(page) = of_page
        {
            // Again, as Rune gave it to no window if the page had none until now.
            tx.focus_when_shown(Part::Content.key(pane(page)), false);
        }
        if let Some(view) = self.web.a_window()
            && let Err(error) = self.keyboard.claim(of_page.is_none(), view)
        {
            eprintln!("knui: keys can go to the page under the pointer: {error}");
        }
    }

    fn title(&self) -> &str {
        self.chosen().map_or("Knui", |pane| self.pane_title(pane))
    }

    pub(crate) fn terminal(&self, pane: PaneId) -> Option<&Terminal> {
        self.core.workspace()?.terminal(pane)
    }

    /// What a terminal or a page calls itself.
    pub(crate) fn pane_title(&self, pane: PaneId) -> &str {
        if let Some(page) = self.web.page(page(pane)) {
            return if page.title.is_empty() {
                &page.url
            } else {
                &page.title
            };
        }
        let Some(terminal) = self.terminal(pane) else {
            return "Terminal";
        };
        match &terminal.known.foreground {
            _ if !terminal.known.title.is_empty() => &terminal.known.title,
            Some(foreground) => &foreground.name,
            None => "Terminal",
        }
    }

    /// The icon of what runs in a pane.
    pub(crate) fn pane_icon(&self, pane: PaneId, size: f32) -> El {
        sign(self.look(), self.pane_sign(pane), size)
    }

    fn pane_sign(&self, pane: PaneId) -> Sign {
        if self.web.page(page(pane)).is_some() {
            return (&icons::GLOBE, None);
        }
        let name = self.terminal(pane).and_then(Terminal::program);
        icons::of_program(self.look(), name.unwrap_or_default())
    }

    /// Where the program of a pane works, from the home folder if it is in there.
    pub(crate) fn pane_folder(&self, pane: PaneId) -> String {
        let runs = self
            .terminal(pane)
            .and_then(|terminal| terminal.known.foreground.as_ref());
        runs.map_or_else(String::new, |runs| shorten(&runs.folder))
    }

    /// What the agent in a pane does.
    pub(crate) fn activity(&self, pane: PaneId) -> Option<Activity> {
        self.terminal(pane)?.activity()
    }

    /// Keeps up what the sidebar shows that changes by itself. `happened` says that a program may have
    /// changed a branch. Returns whether it has to be drawn again.
    fn update_sidebar(&mut self, happened: bool, tx: &mut Tx) -> bool {
        const TIMES: WakeKey = WakeKey::new(1);
        const CHECKOUTS: WakeKey = WakeKey::new(2);
        let Some(workspace) = self.core.workspace() else {
            return false;
        };
        let folders = workspace.layout().spaces().iter().map(Space::folder);
        let worked = self.panel.root().filter(|_| self.shows_list());
        let folders = folders.chain(worked);
        let read = self.sidebar.checkouts.update(happened, folders);
        if let Err(pause) = read {
            tx.wake_after_key(CHECKOUTS, pause);
        }
        let mut panes = workspace.layout().panes();
        if !panes.any(|pane| self.activity(pane.id).is_some()) {
            return read == Ok(true);
        }
        let (left, passed) = self.sidebar.times();
        tx.wake_after_key(TIMES, left);
        passed || read == Ok(true)
    }

    /// Shows what is left of the plans of the agents.
    pub(crate) fn open_usage(&mut self, tx: &mut Tx) {
        self.end_typed(tx);
        self.usage.open();
        self.refocus(tx);
    }

    /// Shows the settings.
    pub(crate) fn open_preferences(&mut self, tx: &mut Tx) {
        self.end_typed(tx);
        self.preferences = Some(Section::Look);
        self.refocus(tx);
    }

    /// Uses a theme from now on.
    pub(crate) fn choose_theme(&mut self, theme: &'static Theme, tx: &mut Tx) {
        self.settings.choose(theme);
        self.repaint(tx);
    }

    /// Returns whether the card of the plans has to be drawn again.
    fn update_usage(&mut self, tx: &mut Tx) -> bool {
        const USAGE: WakeKey = WakeKey::new(6);
        let (changed, left) = self.usage.update();
        if let Some(left) = left {
            tx.wake_after_key(USAGE, left);
        }
        changed
    }

    /// Follows the file of the settings. Returns whether everything has to be drawn again.
    fn update_settings(&mut self, tx: &mut Tx) -> bool {
        const SETTINGS: WakeKey = WakeKey::new(5);
        let last = self.look();
        let (changed, left) = self.settings.update();
        tx.wake_after_key(SETTINGS, left);
        if !ptr::eq(last, self.look()) {
            self.repaint(tx);
        }
        changed
    }

    /// Hands the colours of a new theme to what doesn't ask for them each time.
    fn repaint(&mut self, tx: &mut Tx) {
        let look = self.look();
        self.core.paint(Terminals::palette(look));
        self.terminals.repaint();
        self.close_menu();
        tx.set_color_scheme(look.scheme());
    }

    fn is_in_front(&mut self) -> bool {
        let page = self.web.a_window().filter(|_| !self.active);
        page.map_or(self.active, |page| {
            self.keyboard.is_in_front(page).unwrap_or_else(|error| {
                eprintln!("knui: the window is taken for one in the background: {error}");
                false
            })
        })
    }

    fn notify(&mut self) {
        let Some(layout) = self.layout() else { return };
        let mut news = self.notices.news(sidebar::agents(self, layout));
        let outdated = self.notices.outdated(|pane| self.activity(pane));
        if !news.is_empty() && self.is_in_front() {
            news.clear(); // The user sees them in the window.
        }
        self.notices.update(news, outdated);
    }

    /// Tells the panel where the user works. Returns whether that changed.
    fn follow_user(&mut self) -> bool {
        let Some(workspace) = self.core.workspace() else {
            return false;
        };
        let layout = workspace.layout();
        let Some(space) = layout.shown_space() else {
            return self.panel.leave();
        };
        self.panel.follow(space.folder(), working_folder(workspace))
    }

    /// Returns whether the panel has to be drawn again.
    fn update_panel(&mut self, tx: &mut Tx) -> bool {
        const LISTS: WakeKey = WakeKey::new(3);
        const CHANGES: WakeKey = WakeKey::new(4);
        // Nobody looks at a window in the background.
        let shows = self.active && self.shows_list();
        let root = self.panel.root();
        let checkout = root.and_then(|root| self.sidebar.checkouts.of(root));
        let branch = checkout.and_then(|checkout| checkout.branch.as_deref());
        let (changed, left) = self.panel.update(branch, shows);
        if let Some(left) = left {
            tx.wake_after_key(LISTS, left);
        }
        let shows = self.active && matches!(self.shown_view(), Some(View::Changes));
        let (new, left) = self.panel.update_changes(shows);
        if let Some(left) = left {
            tx.wake_after_key(CHANGES, left);
        }
        changed | new
    }
}

/// Where the program in the focused terminal of the shown space is now.
fn working_folder(workspace: &Workspace) -> Option<&Path> {
    let space = workspace.layout().shown_space()?;
    let terminal = workspace.terminal(space.shown_tab().focused())?;
    Some(&terminal.known.foreground.as_ref()?.folder)
}

fn home() -> String {
    let home = env::home_dir().and_then(|home| home.to_str().map(str::to_owned));
    home.unwrap_or_else(|| "/".to_owned())
}

/// A folder, from the home folder if it is in there.
pub(crate) fn shorten(folder: &Path) -> String {
    let home = env::home_dir();
    match home
        .as_deref()
        .and_then(|home| folder.strip_prefix(home).ok())
    {
        Some(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Some(inside) => format!("~/{}", inside.display()),
        None => folder.display().to_string(),
    }
}

/// The terminal or page that has already what is asked for.
fn find(layout: &Layout, ask: &Ask) -> Option<PaneId> {
    match ask {
        Ask::Folder(folder) => {
            let space = layout
                .spaces()
                .iter()
                .find(|space| space.folder() == Path::new(folder))?;
            Some(space.shown_tab().focused())
        }
        Ask::Page(asked) => {
            let is_it = |page: &&SavedPage| page.url == *asked && !page.agents;
            layout.pages().find(is_it).map(|page| page.id)
        }
    }
}

fn open(layout: &mut Layout, ask: Ask) -> PaneId {
    match ask {
        Ask::Folder(folder) => layout.open_space(name(Path::new(&folder)), folder, SHELL),
        Ask::Page(url) => {
            if layout.shown_space().is_none() {
                let home = home();
                layout.open_space(name(Path::new(&home)), home, SHELL);
            }
            layout.open_page(url).expect("a space shows")
        }
    }
}

/// Lets the user pick the files that a page asks for.
fn pick_files(files: Files, tx: &mut Tx) {
    let Files {
        site,
        pick,
        kinds,
        reply,
    } = files;
    let kinds = kinds.into_iter().map(|kind| (kind.name, kind.extensions));
    let mut options = FileDialogOptions {
        title: format!("Files for {site}"),
        filters: kinds.collect(),
        ..FileDialogOptions::default()
    };
    let answer = move |s: &mut State, files: Vec<PathBuf>| {
        // The page can only be told of names that are text.
        let files = files
            .into_iter()
            .filter_map(|file| file.into_os_string().into_string().ok());
        s.web.answer_files(reply, files.collect());
    };
    let one = move |s: &mut State, file: FileDialogResult, _: &mut Tx| {
        answer(s, picked(file).into_iter().collect());
    };
    match pick {
        Pick::File => tx.open_file(options, one),
        Pick::Files => tx.open_files(options, move |s: &mut State, files, _| {
            answer(s, picked(files).unwrap_or_default());
        }),
        Pick::Folder => tx.open_folder(options, one),
        Pick::Save(name) => {
            options.file_name = Some(name);
            tx.save_file(options, one);
        }
    }
}

/// What the user picked, if anything.
fn picked<T>(answer: Result<Option<T>, FileDialogError>) -> Option<T> {
    answer.unwrap_or_else(|error| {
        eprintln!("knui: no file dialog: {error}");
        None
    })
}

pub(crate) fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    let mut changed = s.core.update();
    s.open_asked(tx);
    changed |= s.hear_agents(tx);
    s.notify();
    changed |= s.follow_user();
    match s.menus.update(tx) {
        Some(Choice::New(new)) => s.pick(new, tx),
        Some(Choice::OfPage(question, chosen)) => s.web.answer_menu(question, chosen),
        Some(Choice::OfPane(pane, deed)) => s.act(pane, deed, tx),
        Some(Choice::Copy(code)) => {
            tx.copy(code);
            tx.clear_text_selection();
        }
        Some(Choice::Send(pane, excerpt)) => {
            s.send_code(pane, excerpt, tx);
            changed = true;
        }
        None => {}
    }
    changed |= s.update_settings(tx);
    changed |= s.hear_git(tx);
    s.watch_enter(tx);
    changed |= s.update_usage(tx);
    s.remove_closed(tx);
    let mut changes = mem::take(&mut s.changes);
    if s.web.update(&mut changes) {
        tx.request_poll();
    }
    changed |= !changes.is_empty();
    for change in changes.drain(..) {
        s.react(change, tx);
    }
    s.changes = changes; // Keeps its memory.
    s.open_next_menu(tx);
    changed |= s.sync(tx);
    // Last, as also what a terminal draws can tell of another branch.
    changed |= s.update_sidebar(changed, tx);
    changed |= s.update_panel(tx);
    s.claim_keys(tx);
    if s.web.send(|| s.keyboard.waits_for_press()) {
        tx.wake_after(WINDOW_CHECK);
    }
    if changed {
        tx.set_title(s.title());
    }
    changed
}
