//! The right side of the window: the pages of the space.

use knui_core::{Page, PaneId, Panel as Saved, View, ViewId};
use rune::{Cursor, Cx, El, Tx, col, el, row, text};

use crate::icons;
use crate::look::{HEADING, LOOK, PLAIN};
use crate::menu::{self, Menu, Pick as Choice};
use crate::shell::{self, State};
use crate::view::{self, GAP, LINE, Label, TOP, button, card, strip};
use crate::{page, web};

const WIDTH: f32 = 540.0;
const LEAST: f32 = 360.0;
/// How wide the lines of an empty panel are.
const OFFER: f32 = 200.0;

pub(crate) struct Panel {
    width: f32,
}

impl Default for Panel {
    fn default() -> Self {
        Self { width: WIDTH }
    }
}

/// The panel, and before it the gap whose dragging makes it wider. It gets `room` at most, if it fits in
/// that.
pub(crate) fn panel(s: &State, cx: &Cx<State>, saved: &Saved, room: f32) -> [El; 2] {
    let most = room.max(LEAST);
    let width = s.panel.width.min(most);
    let gap = el()
        .key("panel-gap")
        .w(GAP)
        .h_full()
        .cursor(Cursor::ResizeColumn)
        .on_drag(move |s: &mut State, drag, _| {
            s.keyboard.set_pressed(drag.phase != rune::Phase::Up);
            if drag.phase == rune::Phase::Down {
                drag.data = width;
                return;
            }
            s.panel.width = (drag.data - drag.dx).clamp(LEAST, most);
        });
    let body = match saved.shown() {
        Some(View::Page(saved)) => page(s, saved),
        None => offers(),
    };
    let panel = col()
        .w(width)
        .h_full()
        .border_sides([0.0, 0.0, 0.0, LINE], LOOK.border)
        .child(head(s, saved, cx.chrome_insets().trailing))
        .child(body.w_full().grow(1.0).min_h(0.0));
    [gap, panel]
}

/// The tabs, and what belongs to the shown one. `buttons` is the room for the window's own.
fn head(s: &State, saved: &Saved, buttons: f32) -> El {
    let shown = saved.shown().map(View::id);
    let tabs = saved.views().iter();
    let tabs = tabs.map(|view| tab(s, view, shown == Some(view.id())));
    row()
        .w_full()
        .h(TOP)
        .pl(GAP)
        .pr(GAP + buttons)
        .gap(4.0)
        .center_y()
        .window_drag()
        .child(strip("views", tabs))
        .child(menu::plus(Menu::Panel, "New page"))
        .child(el().grow(1.0))
        .child(toggle())
}

fn tab(s: &State, View::Page(page): &View, shown: bool) -> El {
    let id = page.id;
    let label = Label {
        key: tab_key(ViewId::Page(id)),
        sign: s.pane_icon(id, 12.0),
        title: s.pane_title(id),
        after: None,
    };
    label.tab(
        shown,
        move |s, tx| s.go(id, tx),
        move |s, tx| s.change(tx, |layout| layout.close(id)),
    )
}

pub(crate) fn tab_key(id: ViewId) -> String {
    match id {
        ViewId::Page(page) => format!("view-{}", page.0),
    }
}

fn page(s: &State, saved: &Page) -> El {
    // None until the engine is told of it, a moment later.
    let page = s.web.page(shell::page(saved.id));
    let shown = page.map(|page| [page::head(s, saved.id, page), content(s, saved.id, page)]);
    let card = card().w_full().children(shown.into_iter().flatten());
    col().px(GAP).pb(GAP).child(card)
}

fn content(s: &State, id: PaneId, page: &web::Page) -> El {
    if !s.web.has_engine() {
        return view::waiting(
            id,
            "The web engine stopped. If it never started, its sandbox isn't set up: see the README.",
            "Start again",
        );
    }
    if page.crashed {
        return view::waiting(id, "This page crashed.", "Reload");
    }
    view::focusable(el().w_full().grow(1.0), id).native_view(&page.view)
}

/// What an empty panel can show.
fn offers() -> El {
    let look = &*LOOK;
    let offer = |choice: Choice| {
        row()
            .key(choice.name())
            .w(OFFER)
            .h(32.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .hover_fill(look.hovered())
            .child(menu::sign(choice.icon(), 16.0))
            .child(text(choice.name()).font(PLAIN).color(look.text))
            .on_press(move |s: &mut State, tx: &mut Tx| s.pick(choice, tx))
    };
    let title = text("Open here").font(HEADING).color(look.dim);
    col()
        .center()
        .gap(4.0)
        .child(row().w(OFFER).px(12.0).child(title))
        .children(Menu::Panel.picks().into_iter().map(offer))
}

pub(crate) fn toggle() -> El {
    button(
        &icons::PANEL_RIGHT,
        "Show or hide the panel",
        |s: &mut State, tx| s.toggle_panel(tx),
    )
}
