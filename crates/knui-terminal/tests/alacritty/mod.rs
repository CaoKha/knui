//! Alacritty's terminal beside this one, and what isn't the same in both.

#![allow(dead_code, reason = "each test uses another part of it")]

use std::sync::mpsc::{self, Receiver, Sender};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, GridCell};
use alacritty_terminal::index::{Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb};
use knui_terminal::{
    Caret, Colour, Letter, LineId, Modes, Mouse, MouseForm, Shape, Size, Slot, Style, Terminal,
    Text, Theme, Underline,
};

pub struct Listener(Sender<Event>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

pub struct Dimension(pub Size);

impl Dimensions for Dimension {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.rows().into()
    }
    fn columns(&self) -> usize {
        self.0.columns().into()
    }
}

pub struct Alacritty {
    pub term: Term<Listener>,
    parser: Processor,
    events: Receiver<Event>,
}

impl Alacritty {
    pub fn new(size: Size, history: usize) -> Self {
        let config = Config {
            scrolling_history: history,
            kitty_keyboard: true,
            ..Config::default()
        };
        let (sender, events) = mpsc::channel();
        Self {
            term: Term::new(config, &Dimension(size), Listener(sender)),
            parser: Processor::new(),
            events,
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
        self.repair();
    }

    pub fn resize(&mut self, size: Size) {
        self.term.resize(Dimension(size));
        self.repair();
    }

    /// Alacritty leaves halves of wide characters behind, and these later damage what is next to them.
    /// Here a half without the other one is blank.
    fn repair(&mut self) {
        let (rows, columns) = (self.term.screen_lines(), self.term.columns());
        for row in -(self.history() as isize)..rows as isize {
            let cells = &mut self.term.grid_mut()[Line(row as i32)][..];
            for column in 0..columns {
                let flags = |column: usize| cells.get(column).map_or(Flags::empty(), |c| c.flags);
                let wide = flags(column).contains(Flags::WIDE_CHAR);
                let half = flags(column).contains(Flags::WIDE_CHAR_SPACER);
                let after = flags(column + 1).contains(Flags::WIDE_CHAR_SPACER);
                let before = column > 0 && flags(column - 1).contains(Flags::WIDE_CHAR);
                // It is only true for the last one, but it moves along with its cell.
                if column + 1 < columns {
                    cells[column].flags.remove(Flags::WRAPLINE);
                }
                if wide && !after {
                    cells[column].clear_wide();
                }
                if half {
                    cells[column].c = ' ';
                    cells[column].flags.set(Flags::WIDE_CHAR_SPACER, before);
                }
            }
        }
    }

    pub fn has(&self, mode: TermMode) -> bool {
        self.term.mode().contains(mode)
    }

    pub fn cursor(&self) -> (usize, usize, bool) {
        let cursor = &self.term.grid().cursor;
        let Point { line, column } = cursor.point;
        (line.0 as usize, column.0, cursor.input_needs_wrap)
    }

    pub fn history(&self) -> usize {
        self.term.grid().history_size()
    }

    /// Negative ones are in the history.
    pub fn row(&self, row: isize) -> &[Cell] {
        &self.term.grid()[Line(row as i32)][..]
    }

    /// In insert mode it moves these wrongly, and then damages what is next to them.
    pub fn has_wide(&self) -> bool {
        let rows = 0..self.term.screen_lines() as isize;
        rows.flat_map(|row| self.row(row))
            .any(|cell| cell.flags.contains(Flags::WIDE_CHAR))
    }

    /// Nothing shows, not even a colour.
    pub fn is_empty(&self) -> bool {
        let rows = 0..self.term.screen_lines() as isize;
        rows.flat_map(|row| self.row(row)).all(GridCell::is_empty)
    }

    fn colour(&self, place: usize) -> [u8; 3] {
        let own = self.term.colors()[place].map(|rgb| [rgb.r, rgb.g, rgb.b]);
        own.unwrap_or_else(|| Theme::default().colour(slot(place)))
    }

    pub fn answers(&mut self) -> (String, Option<String>) {
        let (mut answers, mut copied) = (String::new(), None);
        for event in self.events.try_iter() {
            match event {
                Event::PtyWrite(answer) => answers.push_str(&answer),
                Event::ColorRequest(place, answer) => {
                    let [r, g, b] = self.colour(place);
                    answers.push_str(&answer(Rgb { r, g, b }));
                }
                Event::ClipboardStore(_, text) => copied = Some(text),
                _ => {}
            }
        }
        (answers, copied)
    }
}

fn colour(colour: Color) -> Colour {
    match colour {
        Color::Named(NamedColor::Foreground | NamedColor::Background) => Colour::Default,
        Color::Named(name) => Colour::Index(name as u8),
        Color::Indexed(index) => Colour::Index(index),
        Color::Spec(rgb) => Colour::Rgb([rgb.r, rgb.g, rgb.b]),
    }
}

fn style(cell: &Cell) -> Style {
    let has = |flag| cell.flags.contains(flag);
    let lines = [
        (Flags::UNDERLINE, Underline::Single),
        (Flags::DOUBLE_UNDERLINE, Underline::Double),
        (Flags::UNDERCURL, Underline::Curly),
        (Flags::DOTTED_UNDERLINE, Underline::Dotted),
        (Flags::DASHED_UNDERLINE, Underline::Dashed),
    ];
    Style {
        foreground: colour(cell.fg),
        background: colour(cell.bg),
        underline_colour: cell.underline_color().map(colour),
        underline: lines
            .into_iter()
            .find(|(flag, _)| has(*flag))
            .map_or(Underline::None, |(_, line)| line),
        bold: has(Flags::BOLD),
        dim: has(Flags::DIM),
        italic: has(Flags::ITALIC),
        inverse: has(Flags::INVERSE),
        hidden: has(Flags::HIDDEN),
        strike: has(Flags::STRIKEOUT),
    }
}

/// The modes that both show. The others have an effect on the cells.
fn modes(theirs: &Alacritty) -> Modes {
    let has = |mode| theirs.has(mode);
    let mut modes = Modes::default();
    modes.cursor = has(TermMode::SHOW_CURSOR);
    modes.alternate_screen = has(TermMode::ALT_SCREEN);
    modes.application_cursor = has(TermMode::APP_CURSOR);
    modes.application_keypad = has(TermMode::APP_KEYPAD);
    modes.bracketed_paste = has(TermMode::BRACKETED_PASTE);
    modes.focus = has(TermMode::FOCUS_IN_OUT);
    let mice = [
        (TermMode::MOUSE_REPORT_CLICK, Mouse::Clicks),
        (TermMode::MOUSE_DRAG, Mouse::Drags),
        (TermMode::MOUSE_MOTION, Mouse::Moves),
    ];
    modes.mouse = mice
        .into_iter()
        .find(|(mode, _)| has(*mode))
        .map(|(_, mouse)| mouse);
    let forms = [
        (TermMode::SGR_MOUSE, MouseForm::Sgr),
        (TermMode::UTF8_MOUSE, MouseForm::Utf8),
    ];
    let form = forms.into_iter().find(|(mode, _)| has(*mode));
    modes.mouse_form = form.map_or(MouseForm::Bytes, |(_, form)| form);
    modes.alternate_scroll = has(TermMode::ALTERNATE_SCROLL);
    modes
}

fn visible(modes: Modes) -> impl PartialEq + std::fmt::Debug {
    (
        (
            modes.cursor,
            modes.alternate_screen,
            modes.application_cursor,
        ),
        (modes.application_keypad, modes.bracketed_paste, modes.focus),
        (modes.mouse, modes.mouse_form, modes.alternate_scroll),
    )
}

/// What a letter and Alacritty's cell for it have in common.
fn is_same(letter: Letter<'_>, cell: &Cell) -> bool {
    let marks = cell.zerowidth().unwrap_or_default();
    let text = match letter.text {
        Text::Blank => cell.c == ' ' && marks.is_empty(),
        Text::Letter(letter) => cell.c == letter && marks.is_empty(),
        Text::Cluster(text) => {
            let all = std::iter::once(&cell.c).chain(marks);
            // A tab over a space with marks is a tab for Alacritty.
            let blank = |letter| if letter == '\t' { ' ' } else { letter };
            let all = all.copied().map(blank);
            // This one takes 64 bytes of them at most, and that is never less than this.
            let (text, all) = (text.chars().map(blank), all.take(16));
            text.take(16).eq(all) && !marks.is_empty()
        }
    };
    let width = if cell.flags.contains(Flags::WIDE_CHAR) {
        2
    } else {
        1
    };
    text && letter.width == width && letter.style == style(cell)
}

/// Says what isn't the same.
pub fn difference(ours: &Terminal, theirs: &Alacritty) -> Option<String> {
    let top = ours.top();
    let history = top.number - ours.first().number;
    if history != theirs.history() as u64 {
        return Some(format!(
            "history: ours {history}, theirs {}",
            theirs.history()
        ));
    }
    for row in -(history as isize)..ours.size().rows() as isize {
        let id = LineId {
            number: top.number.strict_add_signed(row as i64),
            ..top
        };
        let (line, cells) = (ours.line(id).expect("it is on the screen"), theirs.row(row));
        let mut columns = 0;
        for letter in line.letters() {
            let cell = &cells[usize::from(letter.column)];
            columns += usize::from(letter.width);
            if !is_same(letter, cell) {
                return Some(format!("row {row}: ours {letter:?}\ntheirs {cell:?}"));
            }
        }
        let wraps = cells
            .last()
            .expect("there are at least two")
            .flags
            .contains(Flags::WRAPLINE);
        if line.wraps() != wraps || columns != cells.len() {
            return Some(format!(
                "row {row} wraps: ours {}, theirs {wraps}",
                line.wraps()
            ));
        }
    }
    let ((id, column), (row, their_column, _)) = (ours.cursor(), theirs.cursor());
    if (id.number - top.number, usize::from(column)) != (row as u64, their_column) {
        return Some(format!(
            "cursor: ours {id:?} {column}, theirs {row} {their_column}"
        ));
    }
    other_difference(ours, theirs)
}

/// The same without the empty rows. A new size can leave other ones here than in Alacritty.
pub fn difference_in_text(ours: &Terminal, theirs: &Alacritty) -> Option<String> {
    let blank = |letter: &Letter| match letter.text {
        Text::Blank => true,
        Text::Letter(letter) => letter.is_whitespace(),
        Text::Cluster(_) => false,
    };
    let top = ours.top();
    let end = top.number + u64::from(ours.size().rows());
    let rows = (ours.first().number..end).map(|number| LineId { number, ..top });
    let line = |id| ours.line(id).expect("it is remembered");
    let rows: Vec<_> = rows
        .filter(|id| !line(*id).letters().all(|letter| blank(&letter)))
        .collect();
    let their_rows = -(theirs.history() as isize)..theirs.term.screen_lines() as isize;
    let blank_cell = |cell: &Cell| cell.c.is_whitespace() && cell.zerowidth().is_none();
    let their_rows: Vec<_> = their_rows
        .filter(|row| !theirs.row(*row).iter().all(blank_cell))
        .collect();
    for (id, row) in rows.iter().zip(&their_rows) {
        for letter in line(*id).letters() {
            let cell = &theirs.row(*row)[usize::from(letter.column)];
            if !is_same(letter, cell) && !(blank(&letter) && blank_cell(cell)) {
                return Some(format!("row {row}: ours {letter:?}\ntheirs {cell:?}"));
            }
        }
    }
    let ((id, column), (row, their_column, _)) = (ours.cursor(), theirs.cursor());
    let cursor = (rows.partition_point(|row| *row < id), usize::from(column));
    let above = their_rows.partition_point(|other| *other < row as isize);
    if (rows.len(), cursor) != (their_rows.len(), (above, their_column)) {
        return Some(format!(
            "rows and cursor: ours {} {cursor:?}, theirs {} {:?}",
            rows.len(),
            their_rows.len(),
            (above, their_column)
        ));
    }
    other_difference(ours, theirs)
}

/// In what isn't a cell.
fn other_difference(ours: &Terminal, theirs: &Alacritty) -> Option<String> {
    if visible(ours.modes()) != visible(modes(theirs)) {
        return Some(format!(
            "modes: ours {:?}\ntheirs {:?}",
            ours.modes(),
            theirs.term.mode()
        ));
    }
    if ours.exact_keys() != theirs.has(TermMode::DISAMBIGUATE_ESC_CODES) {
        return Some(format!("exact keys: ours {}", ours.exact_keys()));
    }
    let caret = theirs.term.cursor_style();
    let shape = match caret.shape {
        CursorShape::Underline => Shape::Underline,
        CursorShape::Beam => Shape::Beam,
        _ => Shape::Block,
    };
    let blinking = caret.blinking;
    if ours.caret() != (Caret { shape, blinking }) {
        return Some(format!("caret: ours {:?}, theirs {caret:?}", ours.caret()));
    }
    (0..=NamedColor::Cursor as usize)
        .find(|place| ours.colour(slot(*place)) != theirs.colour(*place))
        .map(|place| format!("colour {:?}", slot(place)))
}

/// Where Alacritty keeps each colour.
fn slot(place: usize) -> Slot {
    match place {
        0..256 => Slot::Index(place as u8),
        256 => Slot::Foreground,
        257 => Slot::Background,
        _ => Slot::Cursor,
    }
}

/// Our answers without what Alacritty doesn't answer, or says about itself.
pub fn answers(ours: &mut Terminal) -> String {
    let answers = String::from_utf8(ours.take_answers()).expect("answers are text");
    [
        ("\x1b[?62;22;52c", "\x1b[?6c"),
        ("\x1b[?2048;2$y", "\x1b[?2048;0$y"),
        (NAME, ""),
        (LISTENS, ""),
    ]
    .into_iter()
    .fold(answers, |answers, (ours, theirs)| {
        answers.replace(ours, theirs)
    })
}

/// What a program gets when it asks who this is, and whether anybody listens to its reports.
pub const NAME: &str = "\x1bP>|ghostty 1.3.2-dev\x1b\\";
pub const LISTENS: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x07";

pub fn write(terminal: &mut Terminal, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        bytes = terminal.write(bytes);
    }
}
