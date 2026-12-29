//! The dialog of the settings: its sections, and beside them what the shown one has. What the user
//! changes there counts at once.

use std::ptr;

use rune::{Color, El, Icon, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};

use crate::dialog::{area, in_the_middle};
use crate::icons;
use crate::look::{HEADING, Look, PLAIN, SMALL, TITLE, TOLD};
use crate::settings::Settings;
use crate::shell::{Part, State, Way};
use crate::themes::{THEMES, Theme};
use crate::view::{LINE, button};

/// How wide and high the dialog is, if there is room.
const SIZE: [f32; 2] = [800.0, 600.0];
/// How wide the list of the sections is, and how high one of them.
const SECTIONS: f32 = 160.0;
const SECTION: f32 = 32.0;
/// How wide a theme is, so that the longest name fits, and how high its picture.
const TILE: f32 = 142.0;
const PICTURE: f32 = 40.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Look,
}

impl Section {
    const ALL: [Self; 1] = [Self::Look];

    fn name(self) -> &'static str {
        match self {
            Self::Look => "Look",
        }
    }

    fn icon(self) -> &'static Icon {
        match self {
            Self::Look => &icons::PALETTE,
        }
    }
}

impl State {
    /// Takes the theme before or after the last one with an arrow.
    fn walk_themes(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let way = match event.key {
            Key::Right | Key::Down => Way::Next,
            Key::Left | Key::Up => Way::Previous,
            _ => return false,
        };
        let last = self.settings.theme();
        let at = THEMES.iter().position(|theme| ptr::eq(theme, last));
        let at = at.expect("the settings only have one of these");
        let theme = &THEMES[way.from(at, THEMES.len())];
        self.choose_theme(theme, tx);
        tx.scroll_into_view(tile_key(theme));
        true
    }
}

/// The gear that opens the dialog.
pub(crate) fn gear(look: &Look) -> El {
    button(look, &icons::SETTINGS, "Settings", State::open_preferences)
}

pub(crate) fn dialog(shown: Section, settings: &Settings) -> El {
    let look = settings.look();
    let [width, height] = SIZE;
    let title = text("Settings").font(TITLE).color(look.text);
    let sections = Section::ALL.map(|section| line(look, section, section == shown));
    let sections = col()
        .w(SECTIONS)
        .h_full()
        .padding(8.0)
        .gap(2.0)
        .border_sides([0.0, LINE, 0.0, 0.0], look.border)
        .child(row().h(SECTION).px(8.0).center_y().child(title))
        .children(sections);
    let (page, keys) = match shown {
        Section::Look => (themes(settings), State::walk_themes),
    };
    let page = col()
        .key("preferences-page")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(20.0)
        .gap(20.0)
        .scroll(ScrollSpec::default())
        .children(page);
    let area = area(look, width)
        .key(Part::PREFERENCES)
        .label("Settings")
        .focusable(true)
        .no_focus_ring()
        .on_key(keys)
        .h(height)
        .child(row().w_full().h_full().child(sections).child(page));
    in_the_middle(area)
}

fn line(look: &Look, section: Section, is_shown: bool) -> El {
    let colour = if is_shown { look.accent } else { look.dim };
    let line = row()
        .w_full()
        .h(SECTION)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .label(section.name())
        .a11y_selected(is_shown)
        .child(icon(section.icon(), 14.0).color(colour))
        .child(text(section.name()).font(PLAIN).color(look.text))
        .on_press(move |s: &mut State, _: &mut Tx| s.preferences = Some(section));
    if is_shown {
        line.fill(look.on())
    } else {
        line.hover_fill(look.hovered())
    }
}

/// The themes to choose from, and why the last one is not saved.
fn themes(settings: &Settings) -> Vec<El> {
    let look = settings.look();
    let group = |name: &'static str, light: bool| {
        let its = THEMES.iter().filter(move |theme| theme.look.light == light);
        let tiles = its.map(|theme| tile(look, theme, ptr::eq(theme, settings.theme())));
        col()
            .w_full()
            .gap(8.0)
            .child(text(name).font(HEADING).color(look.muted))
            .child(row().w_full().flex_wrap().gap(6.0).children(tiles))
    };
    let problem = settings.problem().map(|problem| {
        let problem = text(problem.to_owned()).font(TOLD).color(look.blocked);
        problem.wrap_anywhere().w_full()
    });
    let groups = [group("Dark", false), group("Light", true)];
    problem.into_iter().chain(groups).collect()
}

fn tile_key(theme: &Theme) -> String {
    format!("theme-{}", theme.name)
}

/// A theme as a small picture: a pane of it with text, and some of its colours.
fn tile(look: &Look, theme: &'static Theme, is_chosen: bool) -> El {
    let its = &theme.look;
    let [_, red, green, yellow, _, magenta, ..] = its.ansi;
    let dot = |colour: Color| el().size(6.0, 6.0).radius(3.0).fill(colour);
    let picture = col()
        .w_full()
        .h(PICTURE)
        .padding(6.0)
        .gap(6.0)
        .justify_end()
        .radius(6.0)
        .fill(its.surface)
        .border(LINE, look.border)
        .child(el().size(44.0, 3.0).radius(1.5).fill(its.text))
        .child(
            row()
                .gap(4.0)
                .children([its.accent, red, green, yellow, magenta].map(dot)),
        );
    let name = text(theme.title).font(SMALL);
    let name = name.color(if is_chosen { look.text } else { look.muted });
    let tile = col()
        .key(tile_key(theme))
        .role("button")
        .label(theme.title)
        .a11y_selected(is_chosen)
        .w(TILE)
        .padding(4.0)
        .gap(4.0)
        .items_center()
        .radius(8.0)
        .child(picture)
        .child(name)
        .on_press(move |s: &mut State, tx: &mut Tx| s.choose_theme(theme, tx));
    if is_chosen {
        tile.fill(look.on()).border(LINE, look.accent)
    } else {
        tile.hover_fill(look.hovered())
    }
}
