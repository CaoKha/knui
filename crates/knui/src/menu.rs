//! What the + buttons offer, and a right click in a page, on a space or on selected code. A menu is a window of its own, as
//! a page would cover it in this one.

use knui_core::PaneId;
use knui_wire::{MenuLine, QuestionId, Shortcut};
use rune::popup::{
    PopupActionSender, PopupAnchorRect, PopupDismissReason, PopupGrabPolicy, PopupHost, PopupId,
    PopupInputKind, PopupNotification, PopupOutcome, PopupPlacement, PopupSpec,
};
use rune::{
    Color, Cx, El, Icon, Key, KeyEvent, PointerPress, ScrollSpec, Spring, Tx, Waker, WindowHandle,
    col, el, icon, row, text,
};

use crate::icons;
use crate::look::{Look, PLAIN, SMALL};
use crate::programs::{self, Agent};
use crate::shell::{Place, State};
use crate::themes::{THEMES, Theme};
use crate::view::{LINE, button};
use crate::web::PageMenu;

const WIDTH: f32 = 220.0;
const ROW: f32 = 28.0;
/// The height of a line between rows, with the room around it.
const SEPARATOR: f32 = 9.0;
/// Around the rows.
const EDGE: f32 = 4.0;

/// Which + was pressed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Menu {
    Tabs,
    Panel,
}

#[derive(Clone, Copy)]
pub(crate) enum Pick {
    Terminal,
    Agent(&'static Agent),
    Page,
    Changes,
    Pulls,
    Issues,
}

/// What can be done with selected code.
#[derive(Clone, Copy)]
pub(crate) enum CodeDeed {
    Copy,
    /// To the agent in this pane.
    Send(PaneId),
}

/// What the user selected in the changes when the menu opened.
pub(crate) struct Selected {
    pub(crate) code: String,
    /// The same as an agent gets it.
    pub(crate) excerpt: String,
}

/// What can be done with a space.
#[derive(Clone, Copy)]
pub(crate) enum Deed {
    NewWorktree,
    OpenWorktree,
    RemoveWorktree,
    Close,
    /// With a field there.
    RenameTab(Place),
}

impl Deed {
    fn name(self) -> &'static str {
        match self {
            Self::NewWorktree => "New worktree",
            Self::OpenWorktree => "Open worktree",
            Self::RemoveWorktree => "Remove worktree",
            Self::Close => "Close space",
            Self::RenameTab(_) => "Rename tab",
        }
    }

    fn icon(self) -> &'static Icon {
        match self {
            Self::NewWorktree | Self::OpenWorktree => &icons::GIT_BRANCH,
            Self::RemoveWorktree | Self::Close => &icons::X,
            Self::RenameTab(_) => &icons::SQUARE_PEN,
        }
    }
}

impl Menu {
    /// The key of its button.
    fn key(self) -> &'static str {
        match self {
            Self::Tabs => "new-tab",
            Self::Panel => "new-view",
        }
    }

    pub(crate) fn picks(self) -> Vec<Pick> {
        match self {
            Self::Tabs => {
                let agents = programs::agents().map(Pick::Agent);
                [Pick::Terminal].into_iter().chain(agents).collect()
            }
            Self::Panel => vec![Pick::Page, Pick::Changes, Pick::Pulls, Pick::Issues],
        }
    }
}

impl Pick {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::Agent(agent) => agent.name,
            Self::Page => "Web page",
            Self::Changes => "Changes",
            Self::Pulls => "Pull requests",
            Self::Issues => "Issues",
        }
    }

    pub(crate) fn icon(self, look: &Look) -> Sign {
        match self {
            Self::Terminal => (&icons::TERMINAL, None),
            Self::Agent(agent) => icons::of_program(look, agent.program),
            Self::Page => (&icons::GLOBE, None),
            Self::Changes => (&icons::CHANGES, None),
            Self::Pulls => (&icons::PULL, None),
            Self::Issues => (&icons::ISSUE, None),
        }
    }

    /// The keys that do the same.
    fn keys(self) -> Option<(Shortcut, &'static str)> {
        match self {
            Self::Terminal => Some((Shortcut::NewTerminal, "Ctrl+Shift+T")),
            Self::Page => Some((Shortcut::NewPage, "Ctrl+Shift+B")),
            Self::Agent(_) | Self::Changes | Self::Pulls | Self::Issues => None,
        }
    }
}

/// The + that opens a menu.
pub(crate) fn plus(look: &Look, menu: Menu, label: &str) -> El {
    let toggle = move |s: &mut State, button, scale| s.toggle_menu(menu, button, scale);
    opener(look, &icons::PLUS, label, menu.key(), toggle)
}

/// The gear that opens the menu of the themes.
pub(crate) fn gear(look: &Look) -> El {
    let toggle = |s: &mut State, button, scale| s.toggle_themes(button, scale);
    opener(look, &icons::SETTINGS, "Choose a theme", "themes", toggle)
}

/// A button that calls `toggle` with its place and the scale of the window.
fn opener(
    look: &Look,
    icon: &'static Icon,
    label: &str,
    key: &'static str,
    toggle: impl Fn(&mut State, [f32; 4], f32) + Copy + 'static,
) -> El {
    let press = move |_: &mut State, tx: &mut Tx| {
        // Rune does not tell the scale to what reads the layout.
        let scale = tx.scale();
        tx.read_layout(key, move |s: &mut State, button, tx| {
            if let Some(button) = button {
                toggle(s, button, scale);
            }
            tx.request_poll();
        });
    };
    button(look, icon, label, press).key(key)
}

/// The menu that is open, if any.
pub(crate) struct Menus {
    windows: PopupHost,
    open: Option<Open>,
}

struct Open {
    window: PopupId,
    menu: Offer,
}

/// What a menu offers.
pub(crate) enum Offer {
    /// Under a +.
    New(Menu, Vec<Pick>),
    /// What a page waits for, with Chromium's number for each row that can be chosen.
    OfPage(QuestionId, Vec<Option<i32>>),
    /// For a pane, or for its tab or space. None is a line between two.
    OfPane(PaneId, Vec<Option<Deed>>),
    /// The same.
    Themes(Vec<Option<&'static Theme>>),
    /// None is a line, or that there is no agent.
    OfCode(Selected, Vec<Option<CodeDeed>>),
}

pub(crate) enum Choice {
    New(Pick),
    /// None if the menu closed without one.
    OfPage(QuestionId, Option<i32>),
    OfPane(PaneId, Deed),
    Theme(&'static Theme),
    Copy(String),
    Send(PaneId, String),
}

impl Offer {
    /// The choice in a row, or that there was none.
    fn choice(self, row: Option<usize>) -> Option<Choice> {
        match self {
            Self::New(_, picks) => Some(Choice::New(*picks.get(row?)?)),
            Self::OfPage(question, ids) => {
                let chosen = row.and_then(|row| *ids.get(row)?);
                Some(Choice::OfPage(question, chosen))
            }
            Self::OfPane(pane, deeds) => Some(Choice::OfPane(pane, (*deeds.get(row?)?)?)),
            Self::Themes(themes) => Some(Choice::Theme((*themes.get(row?)?)?)),
            Self::OfCode(selected, deeds) => Some(match (*deeds.get(row?)?)? {
                CodeDeed::Copy => Choice::Copy(selected.code),
                CodeDeed::Send(pane) => Choice::Send(pane, selected.excerpt),
            }),
        }
    }
}

impl Menus {
    pub(crate) fn new(wake: Waker) -> Self {
        let mut windows = PopupHost::new();
        windows.set_waker(move || wake());
        Self {
            windows,
            open: None,
        }
    }

    /// Where the menus belong.
    pub(crate) fn bind(&mut self, window: WindowHandle) {
        self.windows.bind_window(window);
    }

    /// Opens a menu under its button.
    pub(crate) fn open_under(
        &mut self,
        look: &'static Look,
        menu: Menu,
        [x, y, width, height]: [f32; 4],
        scale: f32,
    ) {
        let left = match menu {
            // It is at the end of its bar, so the menu ends where it does.
            Menu::Tabs => x + width - WIDTH,
            Menu::Panel => x,
        };
        let button = PopupAnchorRect::new(left, y, WIDTH, height);
        let place = |size| PopupPlacement::below(button, size, EDGE);
        let picks = menu.picks();
        let rows = picks.iter().map(|pick| Row::of_pick(look, *pick)).collect();
        self.open(look, Offer::New(menu, picks), rows, place, scale);
    }

    /// Opens the menu of a page. Returns whether it is there.
    pub(crate) fn open_page(&mut self, look: &'static Look, menu: PageMenu, scale: f32) -> bool {
        let (x, y) = (menu.at.0 as f32, menu.at.1 as f32);
        // A window that a page opened can be left of this one, where Rune takes no place. Else it has to
        // know the place, as the menu goes on the monitor that has it.
        let place = |size| {
            PopupPlacement::at_point(x.max(0.0), y.max(0.0), size).offset(x.min(0.0), y.min(0.0))
        };
        let (ids, rows) = menu.lines.into_iter().map(Row::of_page).unzip();
        self.open(look, Offer::OfPage(menu.id, ids), rows, place, scale)
    }

    /// Opens a menu of deeds at the pointer.
    pub(crate) fn open_deeds(
        &mut self,
        look: &'static Look,
        pane: PaneId,
        deeds: Vec<Option<Deed>>,
        at: PointerPress,
        scale: f32,
    ) {
        let place = |size| PopupPlacement::at_point(at.x, at.y, size);
        let row = |deed: &Option<Deed>| deed.map_or(Row::Separator, Row::of_deed);
        let rows = deeds.iter().map(row).collect();
        self.open(look, Offer::OfPane(pane, deeds), rows, place, scale);
    }

    /// Opens a menu for selected code at the pointer. `agents` are those that can get it, by their icon
    /// and title.
    pub(crate) fn open_code(
        &mut self,
        look: &'static Look,
        selected: Selected,
        agents: Vec<(PaneId, Sign, String)>,
        at: PointerPress,
        scale: f32,
    ) {
        let place = |size| PopupPlacement::at_point(at.x, at.y, size);
        let copy = Row::plain(Some((&icons::COPY, None)), "Copy".to_owned(), true);
        let mut offers = vec![(Some(CodeDeed::Copy), copy), (None, Row::Separator)];
        if agents.is_empty() {
            let none = Row::plain(None, "No agent in this space".to_owned(), false);
            offers.push((None, none));
        }
        offers.extend(agents.into_iter().map(|(pane, sign, title)| {
            let row = Row::plain(Some(sign), format!("Send to {title}"), true);
            (Some(CodeDeed::Send(pane)), row)
        }));
        let (deeds, rows) = offers.into_iter().unzip();
        self.open(look, Offer::OfCode(selected, deeds), rows, place, scale);
    }

    /// Opens the menu of the themes over its button, the dark ones first.
    pub(crate) fn open_themes(
        &mut self,
        chosen: &'static Theme,
        [x, y, width, height]: [f32; 4],
        scale: f32,
    ) {
        let button = PopupAnchorRect::new(x, y, width, height);
        let place = |size| above(button, size);
        let of = |light| THEMES.iter().filter(move |theme| theme.look.light == light);
        let themes: Vec<_> = of(false)
            .map(Some)
            .chain([None])
            .chain(of(true).map(Some))
            .collect();
        let row = |theme: &Option<&Theme>| {
            theme.map_or(Row::Separator, |theme| Row::of_theme(theme, chosen))
        };
        let rows = themes.iter().map(row).collect();
        self.open(&chosen.look, Offer::Themes(themes), rows, place, scale);
    }

    /// `scale` is that of the window.
    fn open(
        &mut self,
        look: &'static Look,
        menu: Offer,
        rows: Vec<Row>,
        place: impl FnOnce((f32, f32)) -> PopupPlacement,
        scale: f32,
    ) -> bool {
        self.windows.set_scale_factor(scale);
        let height: f32 = rows.iter().map(Row::height).sum();
        let place = place((WIDTH, height + 2.0 * (EDGE + LINE)));
        // Rune only takes the keyboard for a press that it knows of. X11 has no number for one.
        let press = self
            .windows
            .record_input_serial(0, 0, PopupInputKind::Pointer);
        let window = PopupSpec::new(place)
            .grab(PopupGrabPolicy::PreferGrab)
            .trigger_serial(press);
        let rows = |sender| Rows {
            look,
            rows,
            lit: None,
            sender,
        };
        match self.windows.open_stateful(&window, rows, view) {
            PopupOutcome::Native(handle) => {
                let window = handle.id();
                self.open = Some(Open { window, menu });
                true
            }
            PopupOutcome::FallbackInWindow(reason) => {
                eprintln!("knui: no menu: {reason:?}");
                false
            }
        }
    }

    /// Closes the menu that is open, and returns what it offered.
    pub(crate) fn close(&mut self) -> Option<Offer> {
        let open = self.open.take()?;
        let reason = PopupDismissReason::Programmatic;
        self.windows.dismiss(open.window, reason);
        Some(open.menu)
    }

    /// The question of the page whose menu is open.
    pub(crate) fn question(&self) -> Option<QuestionId> {
        match self.open.as_ref()?.menu {
            Offer::OfPage(question, _) => Some(question),
            Offer::New(..) | Offer::OfPane(..) | Offer::Themes(_) | Offer::OfCode(..) => None,
        }
    }

    /// The window got the keyboard, or lost it.
    pub(crate) fn activate(&mut self, active: bool) {
        self.windows.handle_parent_focus_changed(active);
    }

    /// What the user chose, if anything.
    pub(crate) fn update(&mut self, tx: &mut Tx) -> Option<Choice> {
        let news = self.windows.poll_events();
        let picked = self.windows.drain_actions();
        self.windows.schedule_retry_wake(tx);
        let window = self.open.as_ref()?.window;
        let picked = picked.iter().find(|action| action.popup_id() == window);
        let picked = picked.and_then(|action| action.id().parse().ok());
        let closed = news.iter().any(|news| match news {
            PopupNotification::Dismissed { id, .. }
            | PopupNotification::FallbackRequired { id, .. } => *id == window,
            _ => false,
        });
        if !closed && picked.is_none() {
            return None;
        }
        self.open.take()?.menu.choice(picked)
    }
}

/// An icon, in its own colour if it has one.
pub(crate) type Sign = (&'static Icon, Option<Color>);

/// A row of a menu.
enum Row {
    Separator,
    Choice {
        icon: Option<Sign>,
        name: String,
        /// The keys that do the same.
        keys: Option<(Shortcut, &'static str)>,
        usable: bool,
        /// Whether it deletes something.
        deletes: bool,
        /// Whether it is so already.
        chosen: bool,
    },
}

impl Row {
    fn plain(icon: Option<Sign>, name: String, usable: bool) -> Self {
        Self::Choice {
            icon,
            name,
            keys: None,
            usable,
            deletes: false,
            chosen: false,
        }
    }

    fn of_pick(look: &Look, pick: Pick) -> Self {
        Self::Choice {
            icon: Some(pick.icon(look)),
            name: pick.name().to_owned(),
            keys: pick.keys(),
            usable: true,
            deletes: false,
            chosen: false,
        }
    }

    fn of_theme(theme: &Theme, chosen: &Theme) -> Self {
        Self::Choice {
            icon: None,
            name: theme.title.to_owned(),
            keys: None,
            usable: true,
            deletes: false,
            chosen: theme.name == chosen.name,
        }
    }

    fn of_deed(deed: Deed) -> Self {
        Self::Choice {
            icon: Some((deed.icon(), None)),
            name: deed.name().to_owned(),
            keys: None,
            usable: true,
            deletes: matches!(deed, Deed::RemoveWorktree),
            chosen: false,
        }
    }

    /// With Chromium's number for it.
    fn of_page(line: MenuLine) -> (Option<i32>, Self) {
        match line {
            MenuLine::Separator => (None, Self::Separator),
            MenuLine::Choice { id, name, usable } => (Some(id), Self::plain(None, name, usable)),
        }
    }

    fn height(&self) -> f32 {
        match self {
            Self::Separator => SEPARATOR,
            Self::Choice { .. } => ROW,
        }
    }

    fn is_usable(&self) -> bool {
        matches!(self, Self::Choice { usable: true, .. })
    }
}

/// Over a button. Without room it is lower, but never covers the button: a second click there closes it.
fn above(button: PopupAnchorRect, size: (f32, f32)) -> PopupPlacement {
    let above = PopupPlacement::above(button, size, EDGE);
    above.slide_y(false).resize_y(true)
}

/// What a menu's window knows.
struct Rows {
    look: &'static Look,
    rows: Vec<Row>,
    /// The row under the pointer, or chosen with the keys.
    lit: Option<usize>,
    /// Says which row was picked.
    sender: PopupActionSender,
}

impl Rows {
    fn pick(&mut self, at: usize, tx: &mut Tx) {
        self.sender.emit_and_dismiss(at.to_string(), tx);
    }

    /// Scrolls to the row that the keys chose.
    fn reveal(&self, tx: &mut Tx) {
        if let Some(at) = self.lit {
            tx.scroll_into_view(line_key(at));
        }
    }

    fn key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let mut usable = (0..self.rows.len()).filter(|at| self.rows[*at].is_usable());
        match &event.key {
            Key::Down => {
                let first = usable.clone().next();
                self.lit = usable.find(|at| Some(*at) > self.lit).or(first);
                self.reveal(tx);
            }
            Key::Up => {
                let last = usable.clone().next_back();
                let above = |at: &usize| self.lit.is_some_and(|lit| *at < lit);
                self.lit = usable.rfind(above).or(last);
                self.reveal(tx);
            }
            Key::Enter => {
                if let Some(at) = self.lit {
                    self.pick(at, tx);
                }
            }
            _ => {
                let Some(shortcut) = crate::shortcut(event) else {
                    return false;
                };
                let does = |row: &Row| match row {
                    Row::Choice { keys, .. } => keys.is_some_and(|(keys, _)| keys == shortcut),
                    Row::Separator => false,
                };
                if let Some(at) = self.rows.iter().position(does) {
                    self.pick(at, tx);
                }
            }
        }
        true
    }
}

fn view(rows: &Rows, _: &mut Cx<Rows>) -> El {
    let look = rows.look;
    let lines = rows.rows.iter().enumerate();
    col()
        .key("menu")
        .w_full()
        .h_full()
        .padding(EDGE)
        .radius(8.0)
        .fill(look.surface)
        .border(LINE, look.border)
        .focusable(true)
        .no_focus_ring()
        .autofocus()
        .on_key(Rows::key)
        // Where it has less room than it needs.
        .scroll(ScrollSpec::default())
        .children(lines.map(|(at, row)| line(look, at, row, rows.lit == Some(at))))
}

fn line_key(at: usize) -> String {
    format!("line-{at}")
}

fn line(look: &Look, at: usize, shown: &Row, lit: bool) -> El {
    let Row::Choice {
        icon,
        name,
        keys,
        usable,
        deletes,
        chosen,
    } = shown
    else {
        let line = el().w_full().h(LINE).fill(look.on());
        return col().w_full().py((SEPARATOR - LINE) / 2.0).child(line);
    };
    let line = row()
        .key(line_key(at))
        .w_full()
        .h(ROW)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(4.0)
        // Time stands still in a menu's window, so a light that fades in would never show.
        .motion(Spring::NONE)
        .children(icon.map(|icon| sign(look, icon, 16.0)))
        .child(
            text(name.clone())
                .font(PLAIN)
                .color(if *deletes { look.error } else { look.text })
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .children(keys.map(|(_, keys)| text(keys).font(SMALL).color(look.dim)))
        .children(chosen.then(|| sign(look, (&icons::CHECK, None), 14.0).label("Chosen")));
    if !usable {
        return line.opacity(0.4);
    }
    let line = line
        .on_hover_change(move |rows: &mut Rows, over, _| {
            if over {
                rows.lit = Some(at);
            } else {
                rows.lit.take_if(|lit| *lit == at);
            }
        })
        .on_press(move |rows: &mut Rows, tx: &mut Tx| rows.pick(at, tx));
    if lit { line.fill(look.on()) } else { line }
}

pub(crate) fn sign(look: &Look, (sign, colour): Sign, size: f32) -> El {
    icon(sign, size).color(colour.unwrap_or(look.muted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_over_its_button_never_covers_it() {
        let button = PopupAnchorRect::new(8.0, 480.0, 24.0, 24.0);
        for height in [508.0, 700.0, 1080.0] {
            let screen = PopupAnchorRect::new(0.0, 0.0, 960.0, height);
            let place = above(button, (220.0, 523.0)).resolve_in_bounds(screen, 2.0);
            let is_over = place.rect().bottom() <= button.y();
            assert!(is_over || place.rect().y() >= button.bottom(), "{height}");
        }
    }
}
