//! The state of a terminal: bytes of a program go in, and what its screen shows comes out. It doesn't
//! know who looks at it, what time it is, or how it is drawn.

#![forbid(unsafe_code)]

mod cell;
mod colour;
mod grid;
mod history;
mod modes;
mod parser;
mod status;
mod style;
mod terminal;

use serde::{Deserialize, Serialize};

pub use cell::{Letter, Letters, Line, Text};
pub use colour::{Slot, Theme};
pub use grid::{LineId, Screen};
pub use modes::{Caret, Modes, Mouse, MouseForm, Shape};
pub use status::{Activity, Report, Status};
pub use style::{Colour, Rgb, Style, Underline};
pub use terminal::{Changes, NAME, Terminal, VERSION};

/// In cells. A wide character always fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    columns: u16,
    rows: u16,
}

impl Size {
    /// The nearest size that is possible.
    pub const fn new(columns: u16, rows: u16) -> Self {
        Self {
            columns: if columns < 2 { 2 } else { columns },
            rows: if rows < 1 { 1 } else { rows },
        }
    }

    pub const fn columns(self) -> u16 {
        self.columns
    }

    pub const fn rows(self) -> u16 {
        self.rows
    }
}
