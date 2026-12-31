//! Spaces, their tabs, the terminals each tab is split into, and the panel of each space. knui-server
//! keeps it as JSON.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::project::{name, project};

/// What a pane keeps of its split at least.
const LEAST_SHARE: f32 = 0.1;

/// Never used twice, also not after its pane or page is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PaneId(pub u32);

impl PaneId {
    /// From here on they are for terminals that scripts start. The server gives these numbers, and the app
    /// the ones below, so they can't both give the same.
    pub(crate) const FIRST_OF_SCRIPTS: Self = Self(1 << 31);

    pub(crate) fn is_of_script(self) -> bool {
        self >= Self::FIRST_OF_SCRIPTS
    }
}

/// A terminal.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pane {
    pub id: PaneId,
    /// What it runs, or nothing for the user's shell.
    pub command: Vec<String>,
    /// Where its command starts, if its space has moved away from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder: Option<String>,
}

impl Pane {
    fn new(id: PaneId, command: Vec<String>) -> Self {
        Self {
            id,
            command,
            folder: None,
        }
    }
}

/// A web page. Its number is none of a terminal.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub id: PaneId,
    pub url: String,
    /// Whether it is for coding agents, without the logins of the user.
    #[serde(default)]
    pub agents: bool,
}

impl Page {
    fn new(id: PaneId, url: String) -> Self {
        Self {
            id,
            url,
            agents: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    Right,
    Down,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum Node<P = Pane> {
    Pane(P),
    Split {
        /// Where `second` is, seen from `first`.
        direction: Direction,
        /// The part of the room that `first` gets, from 0 to 1.
        share: f32,
        first: Box<Self>,
        second: Box<Self>,
    },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    /// What the user calls it, never empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    root: Node,
    focused: PaneId,
}

/// What a tab of a panel shows. Its lists are there once at most.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum View {
    Page(Page),
    Changes,
    Pulls,
    Issues,
}

/// Names a view: a list is that of the shown space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewId {
    Page(PaneId),
    Changes,
    Pulls,
    Issues,
}

/// What is beside the tabs of a space.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Panel {
    views: Vec<View>,
    shown: usize,
    open: bool,
    /// Whether its page has the keyboard, if it shows one, and not a terminal.
    focused: bool,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Space {
    pub name: String,
    /// Where its terminals start. Text, as it is saved as JSON.
    folder: String,
    tabs: Vec<Tab>,
    shown: usize,
    panel: Panel,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Saved")]
pub struct Layout {
    spaces: Vec<Space>,
    shown: usize,
    next: u32,
    /// Closed terminals whose program still has to be ended.
    closing: Vec<PaneId>,
}

/// A layout as it was read, before it is checked.
#[derive(Deserialize)]
struct Saved {
    spaces: Vec<SavedSpace>,
    shown: usize,
    next: u32,
    closing: Vec<PaneId>,
}

#[derive(Deserialize)]
struct SavedSpace {
    name: String,
    folder: String,
    tabs: Vec<SavedTab>,
    shown: usize,
    #[serde(default)]
    panel: Panel,
}

#[derive(Deserialize)]
struct SavedTab {
    #[serde(default)]
    name: Option<String>,
    root: Node<SavedPane>,
    focused: PaneId,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedPane {
    Terminal(Pane),
    /// Before there were panels, pages were panes too.
    Old {
        id: PaneId,
        content: OldContent,
    },
}

#[derive(Deserialize)]
enum OldContent {
    Terminal { command: Vec<String> },
    Page { url: String },
}

#[derive(Debug, Error)]
pub enum BadLayout {
    #[error("pane {} is there twice, or its number is not used yet", .0.0)]
    Pane(PaneId),
    #[error("a tab without its focused pane {}", .0.0)]
    Focus(PaneId),
    #[error("it shows a space or tab that is not there")]
    Shown,
    #[error("a panel has the same list twice")]
    Twice,
    #[error("a split gives a side {0} of its room")]
    Share(f32),
}

impl TryFrom<Saved> for Layout {
    type Error = BadLayout;

    fn try_from(saved: Saved) -> Result<Self, BadLayout> {
        let mut layout = Self {
            spaces: Vec::new(),
            shown: saved.shown,
            next: saved.next,
            closing: saved.closing,
        };
        for space in saved.spaces {
            let space = space.restore(|| layout.new_pane(Vec::new()))?;
            layout.spaces.push(space);
        }
        let next = layout.next;
        let mut seen = HashSet::new();
        for id in layout
            .panes()
            .map(|pane| pane.id)
            .chain(layout.pages().map(|page| page.id))
            .chain(layout.closing.iter().copied())
        {
            let is_given = id.0 < next || id.is_of_script();
            if !is_given || !seen.insert(id) {
                return Err(BadLayout::Pane(id));
            }
        }
        if layout.shown >= layout.spaces.len().max(1) {
            return Err(BadLayout::Shown);
        }
        for space in &layout.spaces {
            if space.shown >= space.tabs.len()
                || space.panel.shown >= space.panel.views.len().max(1)
            {
                return Err(BadLayout::Shown);
            }
            let views = &space.panel.views;
            let is_first = |(at, view): (usize, &View)| space.panel.position(view.id()) == Some(at);
            if !views.iter().enumerate().all(is_first) {
                return Err(BadLayout::Twice);
            }
            for tab in &space.tabs {
                if !tab.root.panes().any(|pane| pane.id == tab.focused) {
                    return Err(BadLayout::Focus(tab.focused));
                }
                tab.root.check_shares()?;
            }
        }
        Ok(layout)
    }
}

impl SavedSpace {
    /// Moves the pages of old tabs to the panel. `terminal` is for a space that is left without any.
    fn restore(self, terminal: impl FnOnce() -> Pane) -> Result<Space, BadLayout> {
        let Self {
            name,
            folder,
            tabs: saved,
            mut shown,
            mut panel,
        } = self;
        if shown >= saved.len() {
            return Err(BadLayout::Shown);
        }
        let (count, was_shown) = (saved.len(), shown);
        let mut tabs = Vec::new();
        for (at, tab) in saved.into_iter().enumerate() {
            let SavedTab {
                name,
                root,
                focused,
            } = tab;
            let (first_page, mut left_focus) = (panel.views.len(), None);
            let root = root.filter_map(&mut |pane| match pane {
                SavedPane::Terminal(pane) => Some(pane),
                SavedPane::Old { id, content } => match content {
                    OldContent::Terminal { command } => Some(Pane::new(id, command)),
                    OldContent::Page { url } => {
                        left_focus = left_focus.or((id == focused).then_some(panel.views.len()));
                        panel.views.push(View::Page(Page::new(id, url)));
                        panel.open = true;
                        None
                    }
                },
            });
            if at == was_shown && panel.views.len() > first_page {
                panel.shown = left_focus.unwrap_or(first_page);
                panel.focused = left_focus.is_some();
            }
            match root {
                Some(root) if left_focus.is_some() => tabs.push(Tab::with(root)),
                Some(root) => tabs.push(Tab {
                    name,
                    root,
                    focused,
                }),
                // As if it was closed after the tabs behind it.
                None => shown = shown_after_removal(shown, tabs.len(), count - at - 1 + tabs.len()),
            }
        }
        if tabs.is_empty() {
            tabs.push(Tab::with(Node::Pane(terminal())));
        }
        Ok(Space {
            name,
            folder,
            tabs,
            shown,
            panel,
        })
    }
}

impl<P> Node<P> {
    /// What is left of it. A pane that goes gives its room to its neighbour.
    fn filter_map<Q>(self, keep: &mut impl FnMut(P) -> Option<Q>) -> Option<Node<Q>> {
        match self {
            Self::Pane(pane) => keep(pane).map(Node::Pane),
            Self::Split {
                direction,
                share,
                first,
                second,
            } => match (first.filter_map(keep), second.filter_map(keep)) {
                (Some(first), Some(second)) => Some(Node::Split {
                    direction,
                    share,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (left, right) => left.or(right),
            },
        }
    }
}

impl Node {
    /// Its commands start in this folder, unless they have one already.
    fn stay_in(&mut self, folder: &str) {
        match self {
            Node::Pane(pane) if pane.command.is_empty() => {}
            Node::Pane(pane) => {
                pane.folder.get_or_insert_with(|| folder.to_owned());
            }
            Node::Split { first, second, .. } => {
                first.stay_in(folder);
                second.stay_in(folder);
            }
        }
    }

    /// Its panes, from left to right and top to bottom.
    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        let mut waiting = vec![self];
        std::iter::from_fn(move || {
            loop {
                match waiting.pop()? {
                    Node::Pane(pane) => return Some(pane),
                    Node::Split { first, second, .. } => waiting.extend([&**second, &**first]),
                }
            }
        })
    }

    fn check_shares(&self) -> Result<(), BadLayout> {
        match self {
            Self::Pane(_) => Ok(()),
            Self::Split { share, .. } if !(0.0..=1.0).contains(share) => {
                Err(BadLayout::Share(*share))
            }
            Self::Split { first, second, .. } => {
                first.check_shares()?;
                second.check_shares()
            }
        }
    }

    /// The share of the split whose second side begins with the pane `id`.
    fn share_mut(&mut self, id: PaneId) -> Option<&mut f32> {
        let Self::Split {
            share,
            first,
            second,
            ..
        } = self
        else {
            return None;
        };
        if second.panes().next().map(|pane| pane.id) == Some(id) {
            return Some(share);
        }
        first.share_mut(id).or_else(|| second.share_mut(id))
    }

    /// Puts `new` beside the pane `beside`. Gives `new` back when that pane is not here.
    fn split(self, beside: PaneId, direction: Direction, new: Pane) -> (Self, Option<Pane>) {
        match self {
            Self::Pane(pane) if pane.id == beside => (
                Self::Split {
                    direction,
                    share: 0.5,
                    first: Box::new(Self::Pane(pane)),
                    second: Box::new(Self::Pane(new)),
                },
                None,
            ),
            Self::Pane(_) => (self, Some(new)),
            Self::Split {
                direction: own,
                share,
                first,
                second,
            } => {
                let (first, new) = first.split(beside, direction, new);
                let (second, new) = match new {
                    Some(new) => second.split(beside, direction, new),
                    None => (*second, None),
                };
                let (first, second) = (Box::new(first), Box::new(second));
                (
                    Self::Split {
                        direction: own,
                        share,
                        first,
                        second,
                    },
                    new,
                )
            }
        }
    }
}

impl Tab {
    /// Its first pane gets the keyboard.
    fn with(root: Node) -> Self {
        let mut first = &root;
        let focused = loop {
            match first {
                Node::Pane(pane) => break pane.id,
                Node::Split { first: inner, .. } => first = inner,
            }
        };
        Self {
            name: None,
            root,
            focused,
        }
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn root(&self) -> &Node {
        &self.root
    }

    pub fn focused(&self) -> PaneId {
        self.focused
    }
}

impl View {
    pub fn id(&self) -> ViewId {
        match self {
            Self::Page(page) => ViewId::Page(page.id),
            Self::Changes => ViewId::Changes,
            Self::Pulls => ViewId::Pulls,
            Self::Issues => ViewId::Issues,
        }
    }
}

impl Panel {
    pub fn views(&self) -> &[View] {
        &self.views
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// None if it is closed or empty.
    pub fn shown(&self) -> Option<&View> {
        self.views.get(self.shown).filter(|_| self.open)
    }

    pub fn shown_page(&self) -> Option<&Page> {
        match self.shown()? {
            View::Page(page) => Some(page),
            View::Changes | View::Pulls | View::Issues => None,
        }
    }

    fn position(&self, id: ViewId) -> Option<usize> {
        self.views.iter().position(|view| view.id() == id)
    }

    /// Adds a view after another one, or else after the shown one, and shows it.
    fn open(&mut self, after: Option<usize>, view: View) {
        self.focused = matches!(view, View::Page(_));
        self.shown = (after.unwrap_or(self.shown) + 1).min(self.views.len());
        self.views.insert(self.shown, view);
        self.open = true;
    }

    /// It closes with its last view.
    fn remove(&mut self, at: usize) {
        self.views.remove(at);
        self.shown = shown_after_removal(self.shown, at, self.views.len());
        self.open &= !self.views.is_empty();
        // Else the next page to show here would take the keyboard from a terminal.
        self.focused &= matches!(self.views.get(self.shown), Some(View::Page(_)));
    }
}

impl Space {
    pub fn folder(&self) -> &Path {
        Path::new(&self.folder)
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// The position of the tab that shows when this space does.
    pub fn shown(&self) -> usize {
        self.shown
    }

    pub fn shown_tab(&self) -> &Tab {
        &self.tabs[self.shown]
    }

    pub fn panel(&self) -> &Panel {
        &self.panel
    }

    /// The terminal or page that has the keyboard when this space shows.
    pub fn focused(&self) -> PaneId {
        let page = self.panel.shown_page().filter(|_| self.panel.focused);
        page.map_or(self.shown_tab().focused, |page| page.id)
    }
}

/// Where a terminal or a page is.
#[derive(Clone, Copy)]
struct Place {
    space: usize,
    part: Part,
}

#[derive(Clone, Copy)]
enum Part {
    Tab(usize),
    View(usize),
}

impl Layout {
    pub fn spaces(&self) -> &[Space] {
        &self.spaces
    }

    /// The position of the space on screen.
    pub fn shown(&self) -> usize {
        self.shown
    }

    /// None when there are none.
    pub fn shown_space(&self) -> Option<&Space> {
        self.spaces.get(self.shown)
    }

    /// The space that a terminal or a page is in.
    pub fn space_of(&self, id: PaneId) -> Option<&Space> {
        Some(&self.spaces[self.find(id)?.space])
    }

    /// The tab that a terminal is in.
    pub fn tab_of(&self, id: PaneId) -> Option<&Tab> {
        let (space, tab) = self.find_terminal(id)?;
        Some(&self.spaces[space].tabs[tab])
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.panes().find(|pane| pane.id == id)
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.spaces
            .iter()
            .flat_map(|space| &space.tabs)
            .flat_map(|tab| tab.root.panes())
    }

    pub fn page(&self, id: PaneId) -> Option<&Page> {
        self.pages().find(|page| page.id == id)
    }

    pub fn pages(&self) -> impl Iterator<Item = &Page> {
        let views = self.spaces.iter().flat_map(|space| &space.panel.views);
        views.filter_map(|view| match view {
            View::Page(page) => Some(page),
            View::Changes | View::Pulls | View::Issues => None,
        })
    }

    /// The command and the folder of each terminal.
    pub fn terminals(&self) -> impl Iterator<Item = (PaneId, &[String], &str)> {
        self.spaces.iter().flat_map(|space| {
            let panes = space.tabs.iter().flat_map(|tab| tab.root.panes());
            panes.map(|pane| {
                let folder = pane.folder.as_ref().unwrap_or(&space.folder);
                (pane.id, &pane.command[..], &**folder)
            })
        })
    }

    pub fn closing(&self) -> &[PaneId] {
        &self.closing
    }

    /// Adds a space with one terminal, and shows it.
    pub fn open_space(&mut self, name: String, folder: String, command: Vec<String>) -> PaneId {
        let pane = self.new_pane(command);
        let id = pane.id;
        self.shown = self.spaces.len();
        self.spaces.push(Space {
            name,
            folder,
            tabs: vec![Tab::with(Node::Pane(pane))],
            shown: 0,
            panel: Panel::default(),
        });
        id
    }

    /// Adds a tab after the one that the terminal `beside` is in, and shows it.
    pub fn open_tab(&mut self, beside: PaneId, command: Vec<String>) -> Option<PaneId> {
        let (space, tab) = self.find_terminal(beside)?;
        let pane = self.new_pane(command);
        let id = pane.id;
        let tabs = &mut self.spaces[space].tabs;
        tabs.insert(tab + 1, Tab::with(Node::Pane(pane)));
        self.focus(id);
        Some(id)
    }

    /// Puts a new terminal beside another one, and focuses it.
    pub fn split(
        &mut self,
        beside: PaneId,
        direction: Direction,
        command: Vec<String>,
    ) -> Option<PaneId> {
        let (space, tab) = self.find_terminal(beside)?;
        let pane = self.new_pane(command);
        let id = pane.id;
        let tabs = &mut self.spaces[space].tabs;
        let Tab { name, root, .. } = tabs.remove(tab);
        let (root, _) = root.split(beside, direction, pane);
        let split = Tab {
            name,
            root,
            focused: id,
        };
        tabs.insert(tab, split);
        self.focus(id);
        Some(id)
    }

    /// Opens a page in the panel of the shown space, and focuses it.
    pub fn open_page(&mut self, url: String) -> Option<PaneId> {
        let id = self.new_id();
        let panel = &mut self.spaces.get_mut(self.shown)?.panel;
        panel.open(None, View::Page(Page::new(id, url)));
        Some(id)
    }

    /// Opens a page that the page `beside` asks for, with the same logins, and focuses it.
    pub fn open_page_beside(&mut self, beside: PaneId, url: String) -> Option<PaneId> {
        let agents = self.page(beside)?.agents;
        let place = self.find(beside)?;
        let Part::View(after) = place.part else {
            return None;
        };
        let id = self.new_id();
        let panel = &mut self.spaces[place.space].panel;
        panel.open(Some(after), View::Page(Page { id, url, agents }));
        self.shown = place.space;
        Some(id)
    }

    /// Opens a page for coding agents in the panel of the shown space. The keyboard stays where it is, so the
    /// page only shows if no other one has it.
    pub fn open_page_for_agents(&mut self, url: String) -> Option<PaneId> {
        let id = self.new_id();
        let panel = &mut self.spaces.get_mut(self.shown)?.panel;
        let page = View::Page(Page {
            id,
            url,
            agents: true,
        });
        if panel.focused && panel.shown_page().is_some() {
            panel.views.push(page);
        } else {
            panel.open(None, page);
            panel.focused = false;
        }
        Some(id)
    }

    /// Shows a view of a panel. Opens a list that is not there.
    pub fn show(&mut self, id: ViewId) {
        let view = match id {
            ViewId::Page(page) => return self.focus(page),
            ViewId::Changes => View::Changes,
            ViewId::Pulls => View::Pulls,
            ViewId::Issues => View::Issues,
        };
        let Some(space) = self.spaces.get_mut(self.shown) else {
            return;
        };
        let panel = &mut space.panel;
        match panel.position(id) {
            Some(at) => (panel.shown, panel.open, panel.focused) = (at, true, false),
            None => panel.open(None, view),
        }
    }

    pub fn close_view(&mut self, id: ViewId) {
        if let ViewId::Page(page) = id {
            return self.close(page);
        }
        let Some(space) = self.spaces.get_mut(self.shown) else {
            return;
        };
        if let Some(at) = space.panel.position(id) {
            space.panel.remove(at);
        }
    }

    /// Opens or closes the panel of the shown space. The keyboard goes to the terminals.
    pub fn toggle_panel(&mut self) {
        if let Some(space) = self.spaces.get_mut(self.shown) {
            space.panel.open = !space.panel.open;
            space.panel.focused = false;
        }
    }

    /// Brings a terminal or a page on screen and gives it the keyboard.
    pub fn focus(&mut self, id: PaneId) {
        let Some(place) = self.find(id) else { return };
        let space = &mut self.spaces[place.space];
        match place.part {
            Part::Tab(tab) => {
                space.tabs[tab].focused = id;
                space.shown = tab;
                space.panel.focused = false;
            }
            Part::View(view) => {
                (space.panel.shown, space.panel.open) = (view, true);
                space.panel.focused = true;
            }
        }
        self.shown = place.space;
    }

    /// Moves the line of the split whose second side begins with the pane `after`. `share` is what the
    /// first side gets.
    pub fn set_share(&mut self, after: PaneId, share: f32) {
        let Some((space, tab)) = self.find_terminal(after) else {
            return;
        };
        if let Some(old) = self.spaces[space].tabs[tab].root.share_mut(after) {
            *old = share.clamp(LEAST_SHARE, 1.0 - LEAST_SHARE);
        }
    }

    /// Names the tab that a terminal is in. Without a name it is called what is in it.
    pub fn name_tab(&mut self, id: PaneId, name: &str) {
        if let Some((space, tab)) = self.find_terminal(id) {
            let name = name.trim();
            self.spaces[space].tabs[tab].name = (!name.is_empty()).then(|| name.to_owned());
        }
    }

    /// Gives the space of a terminal another folder. An agent in it still starts where it did.
    pub(crate) fn move_space(&mut self, id: PaneId, name: String, folder: String) {
        if let Some((space, _)) = self.find_terminal(id) {
            let space = &mut self.spaces[space];
            for tab in &mut space.tabs {
                tab.root.stay_in(&space.folder);
            }
            (space.name, space.folder) = (name, folder);
        }
    }

    pub fn set_url(&mut self, id: PaneId, url: String) {
        let views = self
            .spaces
            .iter_mut()
            .flat_map(|space| &mut space.panel.views);
        for view in views {
            if let View::Page(page) = view
                && page.id == id
            {
                page.url = url;
                return;
            }
        }
    }

    /// Closes a terminal or a page. A tab goes with its last terminal, and a space with its last tab, also
    /// if its panel still has pages.
    pub fn close(&mut self, id: PaneId) {
        let Some(place) = self.find(id) else { return };
        let space = &mut self.spaces[place.space];
        let at = match place.part {
            Part::Tab(tab) => tab,
            Part::View(view) => return space.panel.remove(view),
        };
        self.closing.push(id);
        let Tab {
            name,
            root,
            focused,
        } = space.tabs.remove(at);
        // The pane that was before it gets the keyboard, or else the first one.
        let before = root.panes().take_while(|pane| pane.id != id).last();
        let before = before.map(|pane| pane.id);
        if let Some(root) = root.filter_map(&mut |pane| (pane.id != id).then_some(pane)) {
            let mut tab = Tab::with(root);
            tab.name = name;
            tab.focused = if focused == id {
                before.unwrap_or(tab.focused)
            } else {
                focused
            };
            space.tabs.insert(at, tab);
            return;
        }
        space.shown = shown_after_removal(space.shown, at, space.tabs.len());
        if space.tabs.is_empty() {
            self.spaces.remove(place.space);
            self.shown = shown_after_removal(self.shown, place.space, self.spaces.len());
        }
    }

    /// Closes every pane of the tab that `id` is in.
    pub fn close_tab(&mut self, id: PaneId) {
        let Some((space, tab)) = self.find_terminal(id) else {
            return;
        };
        let panes = self.spaces[space].tabs[tab].root.panes();
        let panes: Vec<PaneId> = panes.map(|pane| pane.id).collect();
        for pane in panes {
            self.close(pane);
        }
    }

    /// Closes the space that `id` is in, with all its terminals and pages.
    pub fn close_space(&mut self, id: PaneId) {
        let Some(space) = self.space_of(id) else {
            return;
        };
        let panes = space.tabs.iter().flat_map(|tab| tab.root.panes());
        let panes: Vec<PaneId> = panes.map(|pane| pane.id).collect();
        for pane in panes {
            self.close(pane);
        }
    }

    /// Takes in a terminal that has no pane: a script started it, or this document was lost. It gets a tab
    /// in the space of its folder, or else a space. What shows stays.
    pub fn adopt(&mut self, id: PaneId, command: Vec<String>, folder: String) {
        if !id.is_of_script() {
            self.next = self.next.max(id.0.saturating_add(1));
        }
        let tab = Tab::with(Node::Pane(Pane::new(id, command)));
        let mut spaces = self.spaces.iter_mut();
        if let Some(space) = spaces.find(|space| space.folder == folder) {
            space.tabs.push(tab);
            return;
        }
        self.spaces.push(Space {
            name: name(project(Path::new(&folder))),
            folder,
            tabs: vec![tab],
            shown: 0,
            panel: Panel::default(),
        });
    }

    /// The program of a closed terminal is gone.
    pub(crate) fn closed(&mut self, id: PaneId) {
        self.closing.retain(|closing| *closing != id);
    }

    fn new_id(&mut self) -> PaneId {
        let id = PaneId(self.next);
        self.next += 1;
        id
    }

    fn new_pane(&mut self, command: Vec<String>) -> Pane {
        Pane::new(self.new_id(), command)
    }

    fn find(&self, id: PaneId) -> Option<Place> {
        self.spaces.iter().enumerate().find_map(|(at, space)| {
            let has = |tab: &Tab| tab.root.panes().any(|pane| pane.id == id);
            let tab = space.tabs.iter().position(has).map(Part::Tab);
            let view = || space.panel.position(ViewId::Page(id)).map(Part::View);
            let part = tab.or_else(view)?;
            Some(Place { space: at, part })
        })
    }

    /// The positions of its space and its tab.
    fn find_terminal(&self, id: PaneId) -> Option<(usize, usize)> {
        let place = self.find(id)?;
        match place.part {
            Part::Tab(tab) => Some((place.space, tab)),
            Part::View(_) => None,
        }
    }
}

/// Which position shows after the one at `removed` is gone and `left` are left.
fn shown_after_removal(shown: usize, removed: usize, left: usize) -> usize {
    let same = if removed < shown { shown - 1 } else { shown };
    same.min(left.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn shell() -> Vec<String> {
        Vec::new()
    }

    fn reopened(layout: &Layout) -> Layout {
        serde_json::from_value(serde_json::to_value(layout).unwrap()).unwrap()
    }

    #[test]
    fn closing_the_middle_pane_gives_its_room_and_the_keyboard_to_a_neighbour() {
        let mut layout = Layout::default();
        let left = layout.open_space("a".into(), "/".into(), shell());
        let middle = layout.split(left, Direction::Right, shell()).unwrap();
        let right = layout.split(middle, Direction::Right, shell()).unwrap();
        layout.focus(middle);
        layout.close(middle);
        let tab = &layout.spaces()[0].tabs()[0];
        assert_eq!(
            tab.root().panes().map(|pane| pane.id).collect::<Vec<_>>(),
            [left, right]
        );
        assert_eq!(tab.focused(), left);
        assert_eq!(layout.closing(), [middle]);
        assert_eq!(reopened(&layout), layout);
    }

    #[test]
    fn closing_a_tab_ends_its_programs_and_keeps_the_shown_one() {
        let mut layout = Layout::default();
        let first = layout.open_space("a".into(), "/".into(), shell());
        let beside = layout.split(first, Direction::Right, shell()).unwrap();
        let shown = layout.open_tab(first, shell()).unwrap();
        layout.close_tab(beside);
        assert_eq!(layout.shown_space().map(Space::focused), Some(shown));
        assert_eq!(layout.panes().count(), 1);
        assert_eq!(layout.closing(), [first, beside]);
        assert_eq!(reopened(&layout), layout);
        layout.close_tab(shown);
        assert!(layout.spaces().is_empty(), "a space goes with its last tab");
    }

    #[test]
    fn a_tab_keeps_its_name_until_it_gets_none() {
        let mut layout = Layout::default();
        let first = layout.open_space("a".into(), "/".into(), shell());
        layout.name_tab(first, " tests ");
        let beside = layout.split(first, Direction::Right, shell()).unwrap();
        layout.close(first);
        let page = layout.open_page("a:".into()).unwrap();
        layout.name_tab(page, "not a tab of terminals");
        let mut layout = reopened(&layout);
        let name = |layout: &Layout| layout.spaces()[0].tabs()[0].name().map(str::to_owned);
        assert_eq!(name(&layout).as_deref(), Some("tests"));
        layout.name_tab(beside, " ");
        assert_eq!(name(&layout), None);
    }

    #[test]
    fn a_page_for_agents_leaves_the_keyboard_where_it_is() {
        let mut layout = Layout::default();
        assert_eq!(layout.open_page_for_agents("a".into()), None);
        let terminal = layout.open_space("a".into(), "/a".into(), shell());
        let shown = |layout: &Layout| {
            let space = layout.shown_space().unwrap();
            (space.panel().shown_page().unwrap().id, space.focused())
        };
        let first = layout.open_page_for_agents("a".into()).unwrap();
        assert_eq!(shown(&layout), (first, terminal));
        let mine = layout.open_page("b".into()).unwrap();
        let second = layout.open_page_for_agents("c".into()).unwrap();
        assert_eq!(shown(&layout), (mine, mine));
        assert!(layout.page(second).unwrap().agents);
        assert_eq!(reopened(&layout), layout);
    }

    #[test]
    fn a_page_has_the_keyboard_until_the_panel_shows_something_else() {
        let mut layout = Layout::default();
        let terminal = layout.open_space("a".into(), "/".into(), shell());
        let focused = |layout: &Layout| layout.spaces()[0].focused();
        let views = |layout: &Layout| {
            let views = layout.spaces()[0].panel().views().iter();
            views.map(View::id).collect::<Vec<_>>()
        };
        let first = layout.open_page("a:".into()).unwrap();
        assert_eq!(focused(&layout), first);
        layout.show(ViewId::Issues);
        assert_eq!(focused(&layout), terminal);
        let link = layout.open_page_beside(first, "b:".into()).unwrap();
        let [first_view, link_view] = [first, link].map(ViewId::Page);
        assert_eq!(views(&layout), [first_view, link_view, ViewId::Issues]);
        assert_eq!(focused(&layout), link);

        layout.toggle_panel();
        assert_eq!(focused(&layout), terminal);
        assert_eq!(layout.spaces()[0].panel().shown(), None);
        layout.toggle_panel();
        assert_eq!(focused(&layout), terminal);
        layout.focus(link);
        assert_eq!(reopened(&layout), layout);

        layout.close(link);
        assert_eq!(views(&layout), [first_view, ViewId::Issues]);
        assert_eq!(focused(&layout), terminal);
        layout.close_view(ViewId::Issues);
        assert_eq!(focused(&layout), terminal, "it was there before");
        layout.show(ViewId::Issues);
        layout.close(first);
        layout.close_view(ViewId::Issues);
        assert!(!layout.spaces()[0].panel().is_open(), "nothing is left");
        assert!(layout.closing().is_empty(), "a page has no program to end");
        assert_eq!(reopened(&layout), layout);
    }

    #[test]
    fn a_link_in_a_page_for_agents_opens_another_one() {
        let mut layout = Layout::default();
        layout.open_space("a".into(), "/".into(), shell());
        let users = layout.open_page("a:".into()).unwrap();
        let mut saved = serde_json::to_value(&layout).unwrap();
        let page = saved.pointer_mut("/spaces/0/panel/views/0/Page").unwrap();
        page["agents"] = true.into();
        let mut for_agents: Layout = serde_json::from_value(saved).unwrap();
        for (layout, agents) in [(&mut layout, false), (&mut for_agents, true)] {
            let link = layout.open_page_beside(users, "b:".into()).unwrap();
            let layout = reopened(layout);
            assert_eq!(layout.page(link).unwrap().agents, agents);
        }
    }

    #[test]
    fn a_page_that_was_saved_before_there_were_agents_is_the_users() {
        let page: Page = serde_json::from_value(json!({ "id": 1, "url": "a:" })).unwrap();
        assert!(!page.agents);
    }

    #[test]
    fn pages_that_were_panes_move_to_the_panel() {
        let terminal =
            |id: u32| json!({ "Pane": { "id": id, "content": { "Terminal": { "command": [] } } } });
        let page =
            |id: u32| json!({ "Pane": { "id": id, "content": { "Page": { "url": "a:" } } } });
        let split = |first, second| json!({ "Split": { "direction": "Right", "share": 0.5, "first": first, "second": second } });
        let tab = |root, focused: u32| json!({ "root": root, "focused": focused });
        let space = |tabs: Vec<Value>, shown: usize| json!({ "name": "a", "folder": "/", "tabs": tabs, "shown": shown });
        let mixed = vec![
            tab(page(0), 0),
            tab(split(terminal(1), page(2)), 2),
            tab(terminal(3), 3),
        ];
        let old = json!({
            "spaces": [space(mixed, 1), space(vec![tab(page(4), 4)], 0)],
            "shown": 1, "next": 5, "closing": [],
        });
        let layout: Layout = serde_json::from_value(old).unwrap();
        let ids = |space: &Space| {
            let pages = space.panel().views().iter().map(View::id);
            let tabs = space.tabs().iter().map(|tab| tab.focused().0);
            (tabs.collect::<Vec<_>>(), pages.collect::<Vec<_>>())
        };
        let [first, second] = layout.spaces() else {
            panic!("not two spaces");
        };
        let pages = |ids: &[u32]| ids.iter().map(|id| ViewId::Page(PaneId(*id))).collect();
        assert_eq!(ids(first), (vec![1, 3], pages(&[0, 2])));
        assert_eq!(
            first.shown_tab().focused(),
            PaneId(1),
            "its tab still shows"
        );
        assert_eq!(first.focused(), PaneId(2), "and so does its page");
        assert_eq!(ids(second), (vec![5], pages(&[4])));
        assert!(first.panel().is_open());
        assert_eq!(reopened(&layout), layout);
    }

    #[test]
    fn a_line_moves_only_its_own_split() {
        let mut layout = Layout::default();
        let left = layout.open_space("a".into(), "/".into(), shell());
        let right = layout.split(left, Direction::Right, shell()).unwrap();
        let below = layout.split(left, Direction::Down, shell()).unwrap();
        layout.set_share(right, 0.7);
        layout.set_share(below, 0.0);
        let Node::Split { share, first, .. } = layout.spaces()[0].shown_tab().root() else {
            panic!("not split");
        };
        assert_eq!(*share, 0.7);
        assert!(matches!(**first, Node::Split { share, .. } if share == LEAST_SHARE));
    }

    #[test]
    fn a_space_goes_with_its_last_pane_and_the_shown_one_stays() {
        let mut layout = Layout::default();
        let first = layout.open_space("a".into(), "/".into(), shell());
        let second = layout.open_space("b".into(), "/".into(), shell());
        layout.close(first);
        assert_eq!(
            (
                layout.spaces()[layout.shown()].name.as_str(),
                layout.closing()
            ),
            ("b", &[first][..])
        );
        assert_eq!(reopened(&layout), layout);
        layout.close(second);
        assert!(layout.spaces().is_empty());
        assert_eq!(reopened(&layout), layout);
    }

    #[test]
    fn closing_a_space_ends_all_its_programs_and_keeps_the_shown_one() {
        let mut layout = Layout::default();
        let first = layout.open_space("a".into(), "/".into(), shell());
        let split = layout.split(first, Direction::Right, shell());
        let tab = layout.open_tab(first, shell());
        layout.open_page("https://example.com".into());
        let second = layout.open_space("b".into(), "/".into(), shell());
        layout.close_space(first);
        let shown = layout.shown_space().map(|space| space.name.as_str());
        assert_eq!((layout.spaces().len(), shown), (1, Some("b")));
        assert_eq!(
            layout.closing(),
            [Some(first), split, tab].map(Option::unwrap)
        );
        assert_eq!(layout.pages().count(), 0);
        layout.close_space(second);
        assert_eq!(reopened(&layout), layout);
        assert!(layout.spaces().is_empty());
    }

    #[test]
    fn a_number_is_not_used_again() {
        let mut layout = Layout::default();
        let old = layout.open_space("a".into(), "/".into(), shell());
        layout.close(old);
        layout.closed(old);
        let mut layout = reopened(&layout);
        assert_ne!(layout.open_space("a".into(), "/".into(), shell()), old);
        layout.adopt(PaneId(40), Vec::new(), "/".into());
        assert_eq!(
            layout.open_space("a".into(), "/".into(), shell()),
            PaneId(41)
        );
    }

    #[test]
    fn a_document_that_contradicts_itself_is_refused() {
        let mut layout = Layout::default();
        layout.open_space("a".into(), "/".into(), shell());
        let good = serde_json::to_value(&layout).unwrap();
        for (path, bad) in [
            ("/shown", 1),
            ("/next", 0),
            ("/spaces/0/shown", 1),
            ("/spaces/0/tabs/0/focused", 5),
            ("/spaces/0/panel/shown", 1),
        ] {
            let mut document = good.clone();
            *document.pointer_mut(path).unwrap() = bad.into();
            assert!(
                serde_json::from_value::<Layout>(document).is_err(),
                "{path}"
            );
        }
    }
}
