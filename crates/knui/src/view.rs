//! How the window looks, as DESIGN.md says.

use knui_core::{Direction, Node, Pane, PaneId, Space, State as Life, Tab};
use knui_wire::Shortcut;
use rune::{Cursor, Cx, El, Icon, TextEdit, Tx, col, el, icon, row, text};

use crate::dialog;
use crate::icons;
use crate::look::{HEADING, Look, NAME, PLAIN, SAID};
use crate::menu::{self, Menu};
use crate::page::field;
use crate::panel::{self, panel};
use crate::preferences;
use crate::shell::{Part, Place, State};
use crate::sidebar::{self, mark, most_urgent, sidebar};
use crate::terminal::Terminals;
use crate::usage;

/// The height of the window's top, with the tabs and the window's own buttons.
pub(crate) const TOP: f32 = 40.0;
/// The room around the panes and between them.
pub(crate) const GAP: f32 = 8.0;
const RADIUS: f32 = 8.0;
/// The height of the line that names a terminal.
const HEAD: f32 = 28.0;
pub(crate) const LINE: f32 = 1.0;
pub(crate) const TAB: f32 = 24.0;
/// The panel leaves this much to the tabs and panes.
const WORK: f32 = 360.0;
/// How narrow and how wide a tab gets. Without room only its icon is left.
const TAB_WIDTHS: [f32; 2] = [28.0, 144.0];
/// The shown one shows more of its name.
const SHOWN_WIDTHS: [f32; 2] = [96.0, 240.0];
/// What a tab needs more if a mark or a number follows its name.
const MARK: f32 = 20.0;

pub(crate) fn view(s: &State, cx: &mut Cx<State>) -> El {
    let main = match s.layout() {
        None => problem(s).unwrap_or_else(el),
        Some(layout) => match layout.shown_space() {
            None => message(
                s.look(),
                "A space is a folder with its terminals and pages.",
                "New space",
                |s: &mut State, tx: &mut Tx| s.new_space(tx),
            ),
            Some(space) => node(
                s,
                cx,
                space.shown_tab().root(),
                Focus::of(space.shown_tab()),
            )
            .w_full()
            .grow(1.0)
            .min_h(0.0),
        },
    };
    let sidebar = s.layout().filter(|_| !s.sidebar.hidden);
    let beside = WORK + sidebar.map_or(0.0, |_| sidebar::WIDTH);
    let room = cx.window_width() - beside;
    let space = s.layout().and_then(|layout| layout.shown_space());
    let panel = space.filter(|space| space.panel().is_open());
    let panel = panel.map(|space| self::panel(s, cx, space.panel(), room));
    let work = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(top(s, cx))
        .children(s.layout().and_then(|_| problem(s)))
        .children(dialog::failures(s))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pl(GAP)
                .pr(if panel.is_some() { 0.0 } else { GAP })
                .pb(GAP)
                .child(main),
        );
    let sidebar = sidebar.map(|layout| self::sidebar(s, layout, cx.chrome_insets().leading));
    // A page in the panel would cover the dialog and the card.
    let before_panel = row()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .children(sidebar)
        .child(work)
        .children(
            s.dialog
                .as_ref()
                .map(|asked| dialog::dialog(s.look(), asked)),
        )
        .children(s.usage.is_open().then(|| usage::card(s.look(), &s.usage)))
        .children(
            s.preferences
                .map(|section| preferences::dialog(section, &s.settings)),
        );
    row()
        .w_full()
        .h_full()
        .fill(s.look().chrome)
        .child(before_panel)
        .children(panel.into_iter().flatten())
        .child(Terminals::ruler())
        // A page would be laid out again for every frame that its pane takes to get there.
        .instant_changes()
        .on_window_focus(|s: &mut State, active, tx| s.activate(active, tx))
}

/// Why knui-server can't be used, or the settings.
fn problem(s: &State) -> Option<El> {
    let problem = text(s.core.problem().or(s.settings.problem())?.to_owned())
        .font(SAID)
        .wrap();
    Some(problem.w_full().px(16.0).py(8.0).color(s.look().blocked))
}

/// A small square with an icon.
pub(crate) fn button(
    look: &Look,
    sign: &'static Icon,
    label: &str,
    press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let sign = icon(sign, 14.0).color(look.dim).group_color(look.text);
    ghost(look, label, press).w(TAB).child(sign)
}

/// A button that says what it does.
pub(crate) fn word(look: &Look, said: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let sign = text(said.to_owned()).font(HEADING).color(look.text);
    ghost(look, said, press)
        .px(8.0)
        .fill(look.raised)
        .child(sign)
}

fn ghost(look: &Look, label: &str, press: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row()
        .h(TAB)
        .center()
        .radius(6.0)
        .label(label.to_owned())
        .hover_group()
        .hover(look.hovered())
        .on_press(press)
}

/// The top of the window. What is free of it moves the window.
fn top(s: &State, cx: &Cx<State>) -> El {
    let space = s.layout().and_then(|layout| layout.shown_space());
    let toggle = s.sidebar.hidden.then(|| sidebar::toggle(s.look()));
    let new = space.map(|_| menu::plus(s.look(), Menu::Tabs, "New terminal or agent"));
    let toggle_panel = space
        .filter(|_| !s.has_panel())
        .map(|_| panel::toggle(s.look()));
    let buttons = cx.chrome_insets();
    let before = if s.sidebar.hidden {
        buttons.leading
    } else {
        0.0
    };
    // The panel has the end of the window, if it is open.
    let after = if s.has_panel() {
        0.0
    } else {
        GAP + buttons.trailing
    };
    row()
        .w_full()
        .h(TOP)
        .pl(GAP + before)
        .pr(after)
        .gap(4.0)
        .center_y()
        .window_drag()
        .children(toggle)
        .children(space.map(|space| strip("tabs", tabs(s, space))))
        .child(el().grow(1.0))
        .children(new)
        .children(toggle_panel)
}

/// A row of tabs that scrolls when there is no room for them all.
pub(crate) fn strip(key: &'static str, tabs: impl Iterator<Item = El>) -> El {
    row()
        .key(key)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .scroll_x()
        .children(tabs)
}

fn tabs(s: &State, space: &Space) -> impl Iterator<Item = El> {
    let tabs = space.tabs().iter().enumerate();
    tabs.map(|(at, tab)| self::tab(s, tab, at == space.shown()))
}

fn tab(s: &State, tab: &Tab, shown: bool) -> El {
    let focused = tab.focused();
    let activity = tab.root().panes().filter_map(|pane| s.activity(pane.id));
    let mut panes = tab.root().panes();
    let typed = panes.find_map(|pane| Some((pane.id, s.typed(pane.id)?)));
    let without = s.pane_title(focused);
    let title = match typed {
        Some((_, edit)) => Some(&*edit.text).filter(|text| !text.trim().is_empty()),
        None => tab.name(),
    };
    let label = Label {
        key: tab_key(tab),
        sign: s.pane_icon(focused, 12.0),
        title: title.unwrap_or(without),
        typed: typed
            .filter(|(pane, _)| s.typed_at(*pane) == Some(Place::Top))
            .map(|(pane, edit)| name_field(s.look(), pane, edit, without)),
        after: most_urgent(activity).map(|activity| mark(s.look(), activity)),
    };
    let label = label.tab(
        s.look(),
        shown,
        move |s, tx| s.go(focused, tx),
        move |s, tx| s.change(tx, |layout| layout.close_tab(focused)),
    );
    label.on_secondary_press(move |s: &mut State, at, tx| s.offer_name(focused, Place::Top, at, tx))
}

/// Takes a name for a tab, which is called `without` if it has none.
pub(crate) fn name_field(look: &Look, pane: PaneId, typed: &TextEdit, without: &str) -> El {
    field(look, typed)
        .key(Part::Typed.key(pane))
        .label("Name of the tab")
        .placeholder(without.to_owned(), look.dim)
        .on_edit_opt(|s: &mut State| s.typed_edit())
        .on_submit(move |s: &mut State, tx: &mut Tx| s.name_tab(pane, tx))
        .on_escape(State::leave_typed)
        .on_focus_change(move |s: &mut State, focused, tx| {
            // It is told so too when it moves, as the first pane of the tab closed.
            if !focused && tx.focused() != Some(&Part::Typed.key(pane)) {
                s.name_tab(pane, tx);
            }
        })
}

pub(crate) fn tab_key(tab: &Tab) -> String {
    let first = tab.root().panes().next().map_or(0, |pane| pane.id.0);
    format!("tab-{first}")
}

/// What a tab shows of what is in it.
pub(crate) struct Label<'a> {
    pub(crate) key: String,
    pub(crate) sign: El,
    pub(crate) title: &'a str,
    /// The field over the title while the user types it.
    pub(crate) typed: Option<El>,
    pub(crate) after: Option<El>,
}

/// The sign of something. While the pointer is over what it stands for, it is the button that closes that.
fn closer(look: &Look, sign: El, title: &str, close: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let cross = row()
        .absolute(0.0, 0.0)
        .size(16.0, 16.0)
        .center()
        .radius(4.0)
        .label(format!("Close {title}"))
        .hover_fill(look.on())
        .group_opacity(0.0, 1.0)
        .child(icon(&icons::X, 12.0).color(look.text))
        .on_press(close);
    let sign = row()
        .size(16.0, 16.0)
        .center()
        .group_opacity(1.0, 0.0)
        .child(sign);
    el().size(16.0, 16.0).child(sign).child(cross)
}

impl Label<'_> {
    /// Under the pointer its icon becomes the button that closes it.
    pub(crate) fn tab(
        self,
        look: &Look,
        shown: bool,
        go: impl Fn(&mut State, &mut Tx) + 'static,
        close: impl Fn(&mut State, &mut Tx) + Copy + 'static,
    ) -> El {
        let [least, most] = if shown { SHOWN_WIDTHS } else { TAB_WIDTHS };
        let least = least + self.after.as_ref().map_or(0.0, |_| MARK);
        let sign = closer(look, self.sign, self.title, close);
        let title = text(self.title.to_owned())
            .font(HEADING)
            .color(if shown { look.text } else { look.muted })
            .group_color(look.text)
            .truncate()
            .grow(1.0)
            .min_w(0.0);
        let title = match self.typed {
            // The title below it makes the tab as wide as it will be, so that no tab moves under the pointer.
            Some(field) => row()
                .grow(1.0)
                .min_w(0.0)
                .pr(2.0)
                .child(title.opacity(0.0))
                .child(field.absolute(0.0, 0.0).w_full()),
            None => title,
        };
        let tab = row()
            .key(self.key)
            .hover_group()
            .h(TAB)
            .min_w(least)
            .max_w(most)
            .shrink()
            .pl(6.0)
            .pr(8.0)
            .gap(4.0)
            .center_y()
            .radius(6.0)
            .child(sign)
            .child(title)
            .children(self.after)
            .on_press(go)
            .on_middle_press(close);
        if shown {
            tab.fill(look.on())
        } else {
            tab.hover_fill(look.hovered())
        }
    }
}

/// Which pane has the keyboard, and whether others are beside it.
#[derive(Clone, Copy)]
struct Focus {
    pane: PaneId,
    beside_others: bool,
}

impl Focus {
    fn of(tab: &Tab) -> Self {
        Self {
            pane: tab.focused(),
            beside_others: matches!(tab.root(), Node::Split { .. }),
        }
    }
}

fn node(s: &State, cx: &Cx<State>, node: &Node, focus: Focus) -> El {
    let (direction, share, first, second) = match node {
        Node::Pane(pane) => return self::pane(s, pane, focus),
        Node::Split {
            direction,
            share,
            first,
            second,
        } => (*direction, *share, first, second),
    };
    let after = second.panes().next().map_or(focus.pane, |pane| pane.id);
    let split = match direction {
        Direction::Right => row(),
        Direction::Down => col(),
    };
    let side = |node: &Node, share: f32| {
        self::node(s, cx, node, focus)
            .grow(share)
            .min_w(0.0)
            .min_h(0.0)
    };
    let key = format!("split-{}", after.0);
    // None in its first frame.
    let size = cx.layout_size(&key).unwrap_or([f32::INFINITY; 2]);
    split
        .key(key)
        .child(side(first, share))
        .child(gap(direction, after, share, size))
        .child(side(second, 1.0 - share))
}

/// The gap between the panes of a split of a size. Dragging it moves it. It has room of its own, as a
/// page's window would cover it.
fn gap(direction: Direction, after: PaneId, share: f32, [width, height]: [f32; 2]) -> El {
    let gap = el().key(format!("gap-{}", after.0));
    let gap = match direction {
        Direction::Right => gap.w(GAP).h_full().cursor(Cursor::ResizeColumn),
        Direction::Down => gap.h(GAP).w_full().cursor(Cursor::ResizeRow),
    };
    gap.on_drag(move |s: &mut State, drag, tx| {
        if drag.phase == rune::Phase::Down {
            drag.data = share;
            return;
        }
        let moved = match direction {
            Direction::Right => drag.dx / width,
            Direction::Down => drag.dy / height,
        };
        let share = drag.data + moved;
        s.change(tx, |layout| layout.set_share(after, share));
    })
}

fn pane(s: &State, pane: &Pane, focus: Focus) -> El {
    let id = pane.id;
    // The panes beside the one with the keyboard step back.
    let quiet = focus.beside_others && focus.pane != id;
    card(s.look())
        .hover_group_pointer()
        .child(head(s, id, quiet))
        .child(terminal(s, id))
}

/// What a terminal or a page is on.
pub(crate) fn card(look: &Look) -> El {
    col().h_full().radius(RADIUS).fill(look.surface)
}

/// Names a terminal. Its buttons show under the pointer.
fn head(s: &State, id: PaneId, quiet: bool) -> El {
    let look = s.look();
    let title = text(s.pane_title(id).to_owned())
        .font(NAME)
        .color(look.text)
        .truncate()
        .min_w(0.0);
    let folder = text(s.pane_folder(id))
        .font(PLAIN)
        .color(look.dim)
        .truncate()
        .grow(1.0)
        .min_w(0.0);
    let name = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(s.pane_icon(id, 14.0))
        .child(title)
        .child(folder.ml(4.0));
    let name = if quiet {
        name.group_opacity(0.5, 1.0)
    } else {
        name
    };
    let run = |shortcut| {
        move |s: &mut State, tx: &mut Tx| {
            s.go(id, tx);
            s.run(shortcut, tx);
        }
    };
    let tools = row()
        .gap(4.0)
        .group_opacity(0.0, 1.0)
        .child(button(
            look,
            &icons::SPLIT_RIGHT,
            "Terminal to the right",
            run(Shortcut::SplitRight),
        ))
        .child(button(
            look,
            &icons::SPLIT_DOWN,
            "Terminal below",
            run(Shortcut::SplitDown),
        ))
        .child(close(look, id));
    row()
        .w_full()
        .h(HEAD)
        .pl(8.0)
        .pr(4.0)
        .gap(8.0)
        .center_y()
        .child(name)
        .child(tools)
        .on_background_press(move |s: &mut State, tx: &mut Tx| s.go(id, tx))
}

fn close(look: &Look, id: PaneId) -> El {
    button(
        look,
        &icons::X,
        "Close this pane",
        move |s: &mut State, tx| {
            s.change(tx, |layout| layout.close(id));
        },
    )
}

/// What a pane shows instead of a program or a page that ended. It keeps the keyboard, or the next key
/// would go elsewhere.
pub(crate) fn waiting(look: &Look, id: PaneId, said: &str, button: &str) -> El {
    let again = move |s: &mut State, tx: &mut Tx| s.reload(id, tx);
    focusable(message(look, said, button, again), id)
}

fn terminal(s: &State, id: PaneId) -> El {
    match s.terminal(id).map(|terminal| &terminal.known.state) {
        Some(Life::Failed(why)) => waiting(s.look(), id, why, "Try again"),
        Some(Life::Ended { code }) => {
            let said = match code {
                Some(code) => format!("The program ended with code {code}."),
                None => "The program was stopped.".to_owned(),
            };
            waiting(s.look(), id, &said, "Start again")
        }
        _ => focusable(s.terminals.element(s.look(), id), id),
    }
}

/// An element that has the keyboard when the pane has it. Also a page that Rune has no window for yet.
pub(crate) fn focusable(area: El, id: PaneId) -> El {
    area.key(Part::Content.key(id))
        .focusable(true)
        .no_focus_ring()
        .on_focus_change(move |s: &mut State, focused, tx| s.focus_changed(id, focused, tx))
}

fn message(
    look: &Look,
    said: &str,
    button: &str,
    press: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let button = text(button.to_owned())
        .font(SAID)
        .color(look.accent)
        .on_press(press);
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(12.0)
        .child(text(said.to_owned()).font(PLAIN).color(look.text))
        .child(button)
}
