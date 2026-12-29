//! The terminals on screen: what knui-server sends for them, as rows that Rune draws.

use std::collections::HashMap;
use std::mem;
use std::rc::Rc;
use std::time::{Duration, Instant};

use knui_core::{
    Button, Caret, Colour, Frame, Input, Key, Mods, News, Palette, PaneId, Place, Reach, Row, Size,
    Theme, Viewer,
};
use rune::tok::TextStyle;
use rune::{
    Color, Drag, El, GridRow, Ime, KeyEvent, Phase, PointerButton, Shape, Span, Tx, Waker,
    WheelEvent, el, grid, text,
};

use crate::boxes;
use crate::look::{Look, TERMINAL};
use crate::shell::State;

/// How long after a lost connection to try again, while the server is there.
const RETRY: Duration = Duration::from_millis(100);
const BOLD: f32 = 700.0;
/// Room around the cells, in points.
const PADDING: f32 = 6.0;
/// What Rune reports for one step of a mouse wheel, in points.
const WHEEL_STEP: f32 = 120.0;
/// How many characters to measure for the width of one.
const RULER: usize = 1000;
pub(crate) struct Terminals {
    wake: Waker,
    /// None until the font has been measured.
    cell: Option<Cell>,
    views: HashMap<PaneId, View>,
    /// The terminal with the keyboard, while the window has it.
    focused: Option<PaneId>,
    /// What an input method is composing.
    composing: String,
    /// What the mouse selected last, for a middle click here or in another program.
    selected: String,
    /// What a terminal gets once it is attached.
    to_paste: Option<(PaneId, String)>,
}

/// The cell of a character: whole pixels, given in points.
#[derive(Clone, Copy, PartialEq)]
struct Cell {
    width: f32,
    height: f32,
    /// Pixels in a point.
    scale: f32,
    /// What the font's characters lack to be that wide.
    gap: f32,
}

/// A terminal that is or was on screen. The rows stay while it is not, so it comes back at once.
#[derive(Default)]
struct View {
    /// The room it has, in points.
    room: Option<[f32; 2]>,
    attached: Option<Link>,
    /// When it may be attached again.
    retry: Option<Instant>,
    columns: u16,
    rows: Vec<Rc<GridRow>>,
    caret: Option<(Place, Caret, Colour)>,
    /// The rows and the caret have the colours of the last theme.
    outdated: bool,
    scrolled: usize,
    history: usize,
    /// The part of a wheel step that is not sent yet.
    wheel: f32,
}

struct Link {
    terminal: Viewer,
    size: Size,
    focused: bool,
}

/// A terminal that should be on screen, and whether its program runs.
pub(crate) type Shown = (PaneId, bool);

impl Terminals {
    pub(crate) fn new(wake: Waker) -> Self {
        Self {
            wake,
            cell: None,
            views: HashMap::new(),
            focused: None,
            composing: String::new(),
            selected: String::new(),
            to_paste: None,
        }
    }

    pub(crate) fn palette(look: &Look) -> Palette {
        Palette {
            theme: Theme {
                foreground: to_rgb(look.text),
                background: to_rgb(look.surface),
                cursor: to_rgb(look.cursor),
                ansi: look.ansi.map(to_rgb),
            },
            selection: Colour(to_rgb(look.selection)),
        }
    }

    /// Forgets the terminals that `exists` doesn't know.
    pub(crate) fn retain(&mut self, exists: impl Fn(PaneId) -> bool) {
        self.views.retain(|pane, _| exists(*pane));
    }

    /// Keeps exactly the `shown` ones attached, and takes in what they sent. Returns whether any of
    /// them has to be drawn again.
    pub(crate) fn update(&mut self, shown: impl Iterator<Item = Shown>, tx: &mut Tx) -> bool {
        let shown: HashMap<PaneId, bool> = shown.collect();
        for (pane, view) in &mut self.views {
            if !shown.contains_key(pane) {
                view.attached = None;
                if mem::take(&mut view.outdated) {
                    view.rows.clear();
                    view.caret = None;
                }
            }
        }
        // The user went elsewhere before, or the program ended.
        self.to_paste
            .take_if(|(pane, _)| shown.get(pane) != Some(&true));
        let mut changed = false;
        for (pane, runs) in shown {
            let view = self.views.entry(pane).or_default();
            if let (Some(cell), Some(room)) = (self.cell, view.room) {
                let size = cell.fit(room);
                if runs {
                    view.attach(pane, size, &self.wake, tx);
                }
                view.tell(size, self.focused == Some(pane));
                let news = view.news(tx);
                // After the news, as they can say that it is not attached any more.
                if let Some(link) = &view.attached
                    && let Some((_, text)) = self.to_paste.take_if(|(to, _)| *to == pane)
                {
                    link.terminal.send(Input::Paste(text));
                }
                let Some(news) = news else { continue };
                if let Some(selected) = news.selected {
                    self.selected = selected;
                    tx.offer_primary_selection(|s: &State| s.terminals.selected.clone());
                }
                if let Some(copied) = news.copied {
                    tx.copy(copied);
                }
                if news.paste {
                    tx.read_primary_selection(move |s: &mut State, text, _| {
                        // On X11 Rune can come back with nothing, even for what this app offers.
                        let text = text.unwrap_or_else(|| s.terminals.selected.clone());
                        s.terminals.send(pane, Input::Paste(text));
                    });
                }
                if let Some(frame) = news.frame {
                    view.show(frame, cell);
                    changed = true;
                }
            }
        }
        changed
    }

    pub(crate) fn focus(&mut self, pane: Option<PaneId>) {
        self.focused = pane;
        self.composing.clear();
    }

    /// Pastes a text into a terminal that shows, or that goes on screen now.
    pub(crate) fn paste(&mut self, pane: PaneId, text: String) {
        self.to_paste = Some((pane, text));
    }

    pub(crate) fn send(&self, pane: PaneId, input: Input) {
        let link = self
            .views
            .get(&pane)
            .and_then(|view| view.attached.as_ref());
        if let Some(link) = link {
            link.terminal.send(input);
        }
    }

    /// Takes in what an input method does. Returns whether a terminal has the keyboard.
    pub(crate) fn compose(&mut self, event: &Ime) -> bool {
        let Some(pane) = self.focused else {
            return false;
        };
        match event {
            Ime::Preedit(text, ..) => self.composing.clone_from(text),
            Ime::Commit(text) => {
                self.composing.clear();
                self.send(pane, Input::Key(Key::Text(text.clone()), Mods::default()));
            }
            _ => {}
        }
        true
    }

    /// An element without a size that measures the font.
    pub(crate) fn ruler() -> El {
        let zeros = text("0".repeat(RULER))
            .font(TERMINAL)
            .opacity(0.0)
            .on_layout_tx(|s: &mut State, [_, _, width, _], tx| {
                let cell = Cell::new(width / RULER as f32, tx.scale());
                if s.terminals.cell != Some(cell) {
                    s.terminals.measured(cell);
                    tx.request_poll();
                }
            });
        el().absolute(0.0, 0.0)
            .size(0.0, 0.0)
            .child(zeros.absolute(0.0, 0.0))
    }

    fn measured(&mut self, cell: Cell) {
        // Every row was made for the old cell.
        for view in self.views.values_mut() {
            view.rows.clear();
            view.attached = None;
        }
        self.cell = Some(cell);
    }

    /// The terminals have other colours now, and send every row again by themselves.
    pub(crate) fn repaint(&mut self) {
        for view in self.views.values_mut() {
            view.outdated = true;
        }
    }

    pub(crate) fn element(&self, look: &Look, pane: PaneId) -> El {
        let area = el()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .clip_rounded(0.0)
            .focusable(true)
            .no_focus_ring()
            .cursor(rune::Cursor::Text)
            .pointer_buttons([PointerButton::Middle, PointerButton::Secondary])
            .on_layout_tx(move |s: &mut State, [_, _, width, height], tx| {
                s.terminals.resize(pane, [width, height], tx)
            })
            .on_key(move |s: &mut State, event, tx| s.terminals.key(pane, event, tx))
            .on_drag(move |s: &mut State, drag, tx| s.terminals.mouse(pane, drag, tx))
            .on_wheel(move |s: &mut State, wheel, _| s.terminals.wheel(pane, wheel));
        let (Some(cell), Some(view)) = (self.cell, self.views.get(&pane)) else {
            return area;
        };
        let mut rows = grid(view.columns, cell.width, cell.height, view.rows.clone())
            .absolute(PADDING, PADDING)
            .size(
                f32::from(view.columns) * cell.width,
                view.rows.len() as f32 * cell.height,
            );
        if let Some((place, ..)) = view.caret {
            rows = rows.grid_caret(place.column, place.row);
        }
        area.child(rows)
            .children(self.caret(look, pane, view, cell))
            .children(view.scroll_mark(look))
    }

    fn caret(&self, look: &Look, pane: PaneId, view: &View, cell: Cell) -> Option<El> {
        let (place, caret, colour) = view.caret?;
        let left = PADDING + f32::from(place.column) * cell.width;
        let top = PADDING + f32::from(place.row) * cell.height;
        let line = 2.0_f32.max(1.0 / cell.scale);
        let box_ = el().absolute(left, top).size(cell.width, cell.height);
        let mark = match caret {
            Caret::Block => box_,
            Caret::Hollow => box_.border(1.0, to_color(colour)),
            Caret::Beam => el()
                .absolute(left, top)
                .size(line, cell.height)
                .fill(to_color(colour)),
            Caret::Underline => el()
                .absolute(left, top + cell.height - line)
                .size(cell.width, line)
                .fill(to_color(colour)),
        };
        if self.focused != Some(pane) {
            return Some(mark);
        }
        let mark = mark.ime_cursor().ime_purpose(rune::ImePurpose::Terminal);
        if self.composing.is_empty() {
            return Some(mark);
        }
        let composing = text(self.composing.clone())
            .font(cell.font())
            .color(look.text)
            .fill(look.raised)
            .border_sides([0.0, 0.0, 1.0, 0.0], look.text)
            .absolute(0.0, 0.0);
        Some(mark.child(composing))
    }

    fn resize(&mut self, pane: PaneId, room: [f32; 2], tx: &mut Tx) {
        self.views.entry(pane).or_default().room = Some(room);
        tx.request_poll();
    }

    fn key(&mut self, pane: PaneId, event: &KeyEvent, tx: &mut Tx) -> bool {
        let Some((key, mods)) = to_key(event) else {
            return false;
        };
        if let Key::Text(letter) = &key
            && mods.ctrl
            && mods.shift
            && !mods.alt
        {
            match letter.as_str() {
                "c" | "C" => {
                    self.send(pane, Input::Copy);
                    return true;
                }
                "v" | "V" => {
                    paste(pane, tx);
                    return true;
                }
                _ => {}
            }
        }
        if key == Key::Insert && mods.shift {
            paste(pane, tx);
            return true;
        }
        self.send(pane, Input::Key(key, mods));
        // What it changes comes from the program. Drawing before that would only delay it by a frame.
        tx.live_only();
        true
    }

    fn size(&self, pane: PaneId) -> Option<Size> {
        Some(self.views.get(&pane)?.attached.as_ref()?.size)
    }

    fn mouse(&mut self, pane: PaneId, drag: &mut Drag, tx: &mut Tx) {
        let Some(size) = self.size(pane) else { return };
        let Some(cell) = self.cell else { return };
        let button = match tx.button() {
            PointerButton::Primary => Button::Left,
            PointerButton::Middle => Button::Middle,
            PointerButton::Secondary => Button::Right,
            _ => return,
        };
        let (at, right_half) = cell.place(drag.x, drag.y, size);
        let mods = to_mods(tx.mods());
        let input = match drag.phase {
            Phase::Down => Input::Press {
                at,
                right_half,
                button,
                reach: match drag.clicks {
                    0 | 1 => Reach::Characters,
                    2 => Reach::Words,
                    _ => Reach::Lines,
                },
                mods,
            },
            Phase::Move => Input::Drag {
                at,
                right_half,
                button,
                mods,
            },
            Phase::Up => Input::Release { at, button, mods },
        };
        self.send(pane, input);
        tx.live_only();
    }

    fn wheel(&mut self, pane: PaneId, wheel: WheelEvent) -> bool {
        let (Some(cell), Some(size)) = (self.cell, self.size(pane)) else {
            return false;
        };
        let Some(view) = self.views.get_mut(&pane) else {
            return false;
        };
        view.wheel += wheel.dy / WHEEL_STEP;
        let steps = view.wheel.trunc();
        view.wheel -= steps;
        if steps != 0.0 {
            let (at, _) = cell.place(wheel.x, wheel.y, size);
            let mods = to_mods(wheel.mods);
            let steps = steps as i32;
            self.send(pane, Input::Wheel { at, steps, mods });
        }
        true
    }
}

impl View {
    fn attach(&mut self, pane: PaneId, size: Size, wake: &Waker, tx: &mut Tx) {
        if self.attached.is_some() {
            return;
        }
        if let Some(retry) = self.retry {
            let wait = retry.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                tx.wake_after(wait);
                return;
            }
        }
        self.retry = None;
        self.attached = Some(Link {
            terminal: Viewer::open(pane, size, wake.clone()),
            size,
            focused: false,
        });
    }

    /// Tells the terminal its size and whether it has the keyboard, if that changed.
    fn tell(&mut self, size: Size, focused: bool) {
        let Some(link) = &mut self.attached else {
            return;
        };
        if size != link.size {
            link.size = size;
            link.terminal.send(Input::Resize(size));
        }
        if focused != link.focused {
            link.focused = focused;
            link.terminal.send(Input::Focus(focused));
        }
    }

    /// What its terminal sent. Lets go of one that has ended.
    fn news(&mut self, tx: &mut Tx) -> Option<News> {
        let news = self.attached.as_ref()?.terminal.news()?;
        if news.ended.is_some() {
            self.attached = None;
            self.retry = Some(Instant::now() + RETRY);
            tx.wake_after(RETRY);
        }
        Some(news)
    }

    fn show(&mut self, frame: Frame, cell: Cell) {
        let Frame {
            size,
            rows,
            caret,
            scrolled,
            history,
        } = frame;
        self.rows.resize_with(size.rows().into(), || {
            Rc::new(GridRow::new("", Vec::new(), cell.font()))
        });
        for (index, row) in rows {
            if let Some(slot) = self.rows.get_mut(usize::from(index)) {
                *slot = Rc::new(cell.row(row));
            }
        }
        self.columns = size.columns();
        self.caret = caret;
        self.outdated = false;
        self.scrolled = scrolled;
        self.history = history;
    }

    /// Where the rows are in the history, while they aren't at its end.
    fn scroll_mark(&self, look: &Look) -> Option<El> {
        if self.scrolled == 0 {
            return None;
        }
        let all = (self.history + self.rows.len()) as f32;
        let part = self.rows.len() as f32 / all;
        let above = (self.history - self.scrolled.min(self.history)) as f32 / all;
        let mark = el()
            .w_full()
            .grow(part)
            .min_h(16.0)
            .radius(2.0)
            .fill(look.dim);
        Some(
            rune::col()
                .pin(None, Some(2.0), Some(2.0), Some(2.0))
                .w(4.0)
                .child(el().grow(above))
                .child(mark)
                .child(el().grow((1.0 - above - part).max(0.0))),
        )
    }
}

impl Cell {
    fn new(advance: f32, scale: f32) -> Self {
        let whole = |points: f32| (points * scale).round().max(1.0) / scale;
        let width = whole(advance);
        Self {
            width,
            height: whole(TERMINAL.size * 1.35),
            scale,
            gap: width - advance,
        }
    }

    /// How many cells fit.
    fn fit(self, [width, height]: [f32; 2]) -> Size {
        let count = |room: f32, one: f32| ((room - 2.0 * PADDING) / one).clamp(0.0, 1000.0) as u16;
        Size::new(count(width, self.width), count(height, self.height))
    }

    fn font(self) -> TextStyle {
        TERMINAL.lh(self.height).tracking(self.gap)
    }

    /// The cell of a terminal nearest to a point of its pane, and whether the point is in its right half.
    fn place(self, x: f32, y: f32, size: Size) -> (Place, bool) {
        let column = ((x - PADDING) / self.width).max(0.0);
        let row = ((y - PADDING) / self.height).max(0.0);
        let place = Place {
            column: (column as u16).min(size.columns() - 1),
            row: (row as u16).min(size.rows() - 1),
        };
        (place, column.fract() >= 0.5)
    }

    fn row(self, row: Row) -> GridRow {
        let Row {
            text,
            runs,
            glyphs,
            fills,
            wraps,
        } = row;
        let mut shape = Shape::new();
        let mut spans = Vec::with_capacity(runs.len());
        for run in runs {
            let color = to_color(run.ink.colour);
            if run.ink.strike {
                // Each byte is one column.
                let left = run.start as f32 * self.width;
                let width = (run.end - run.start) as f32 * self.width;
                let line = self.scale.round().max(1.0) / self.scale;
                let top = (self.height * self.scale / 2.0).round() / self.scale;
                shape = shape.rect([left, top, width, line], color);
            }
            spans.push(Span {
                weight: run.ink.bold.then_some(BOLD),
                color: Some(color),
                underline: run.ink.underline.then_some(color),
                italic: run.ink.italic,
                ..Span::new(run.start, run.end)
            });
        }
        let mut built = GridRow::new(text, spans, self.font()).wraps(wraps);
        for fill in fills {
            built = built.fill(fill.start, fill.end, to_color(fill.colour));
        }
        for glyph in glyphs {
            let color = to_color(glyph.ink.colour);
            let place = boxes::Place {
                x: f32::from(glyph.column) * self.width,
                width: self.width,
                height: self.height,
                scale: self.scale,
            };
            let character = glyph.text.chars().next().unwrap_or(' ');
            let drawn;
            (shape, drawn) = boxes::draw(shape, character, place, color);
            if !drawn {
                let style = TextStyle {
                    weight: if glyph.ink.bold {
                        BOLD
                    } else {
                        TERMINAL.weight
                    },
                    italic: glyph.ink.italic,
                    ..self.font()
                };
                built = built.cell(glyph.column, glyph.width, glyph.text, style, color);
            }
        }
        built.shape(shape)
    }
}

/// Reads the clipboard into a terminal.
fn paste(pane: PaneId, tx: &mut Tx) {
    tx.read_clipboard(move |s: &mut State, content, _| {
        s.terminals
            .send(pane, Input::Paste(content.text().to_owned()));
    });
}

fn to_mods(mods: rune::Mods) -> Mods {
    Mods {
        shift: mods.shift,
        alt: mods.alt,
        ctrl: mods.ctrl,
    }
}

/// None for keys that no terminal program gets.
fn to_key(event: &KeyEvent) -> Option<(Key, Mods)> {
    if event.mods.logo {
        return None;
    }
    let key = match &event.key {
        rune::Key::Text(typed) => Key::Text(typed.clone()),
        rune::Key::Command(typed) => Key::Text(typed.to_string()),
        rune::Key::Enter => Key::Enter,
        rune::Key::Tab => Key::Tab,
        rune::Key::Backspace => Key::Backspace,
        rune::Key::Escape => Key::Escape,
        rune::Key::Up => Key::Up,
        rune::Key::Down => Key::Down,
        rune::Key::Left => Key::Left,
        rune::Key::Right => Key::Right,
        rune::Key::Home => Key::Home,
        rune::Key::End => Key::End,
        rune::Key::Insert => Key::Insert,
        rune::Key::Delete => Key::Delete,
        rune::Key::PageUp => Key::PageUp,
        rune::Key::PageDown => Key::PageDown,
        rune::Key::Function(number @ 1..=12) => Key::Function(*number),
        _ => return None,
    };
    Some((key, to_mods(event.mods)))
}

fn to_color(Colour([red, green, blue]): Colour) -> Color {
    Color::srgb_u8(red, green, blue)
}

pub(crate) fn to_rgb(color: Color) -> [u8; 3] {
    // The sRGB transfer function.
    let part = |linear: f32| {
        let encoded = if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        (encoded * 255.0).round() as u8
    };
    [part(color.r), part(color.g), part(color.b)]
}
