//! The lines that went off the top of a screen, without their blank ends. They never change, so they are
//! packed: 4 bytes for each cell, and a style only where it becomes another one.

use std::collections::VecDeque;
use std::mem;
use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::cell::{Cell, Clusters, Content};
use crate::style::{Style, Styles};

/// Lines in a block. The memory of the oldest block goes to the newest.
const BLOCK: usize = 256;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Run {
    pub(crate) style: Style,
    pub(crate) cells: u16,
}

/// Where a line ends in its block. It starts where the one before it ends.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct End {
    contents: u32,
    runs: u32,
    clusters: u32,
    wraps: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Block {
    contents: Vec<Content>,
    runs: Vec<Run>,
    clusters: Clusters,
    ends: Vec<End>,
}

impl Block {
    /// The end of the last line, which is the start of the next one.
    fn end(&self) -> End {
        self.ends.last().copied().unwrap_or_default()
    }

    fn contents(&self, line: usize) -> Range<usize> {
        let start = line
            .checked_sub(1)
            .map_or(0, |line| self.ends[line].contents);
        start as usize..self.ends[line].contents as usize
    }

    fn runs(&self, line: usize) -> Range<usize> {
        let start = line.checked_sub(1).map_or(0, |line| self.ends[line].runs);
        start as usize..self.ends[line].runs as usize
    }

    /// How many cells the line has that isn't complete yet.
    fn width(&self) -> usize {
        self.contents.len() - self.end().contents as usize
    }

    /// Adds cells to the line that isn't complete yet, and takes their clusters.
    fn add(&mut self, cells: impl Iterator<Item = Content>, style: Style, clusters: &mut Clusters) {
        let start = self.contents.len();
        self.contents.extend(cells);
        // Most programs never write a mark.
        if !clusters.is_empty() {
            for content in &mut self.contents[start..] {
                *content = self.clusters.take(*content, clusters);
            }
        }
        let cells = (self.contents.len() - start) as u16;
        let line = self.end().runs as usize;
        match self.runs[line..].last_mut() {
            Some(run) if run.style == style => run.cells += cells,
            _ if cells > 0 => self.runs.push(Run { style, cells }),
            _ => {}
        }
    }

    fn finish(&mut self, wraps: bool) {
        self.ends.push(End {
            contents: self.contents.len() as u32,
            runs: self.runs.len() as u32,
            clusters: self.clusters.len() as u32,
            wraps,
        });
    }

    fn truncate(&mut self, lines: usize) {
        self.ends.truncate(lines);
        let end = self.end();
        self.contents.truncate(end.contents as usize);
        self.runs.truncate(end.runs as usize);
        self.clusters.truncate(end.clusters as usize);
    }
}

/// A place that has to stay at its letter when lines are wrapped again.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Point {
    /// In the lines before. The column can be the one after the last.
    Old { row: usize, column: usize },
    /// How many cells of a whole line are before it.
    Read { offset: usize },
    /// In the lines after. The column can be the one after the last.
    New { row: usize, column: usize },
    /// In the empty rows after the last line: how many are between them.
    After { rows: usize, column: usize },
}
#[derive(Serialize, Deserialize)]
pub(crate) struct History {
    /// All are full, but the last one.
    blocks: VecDeque<Block>,
    /// How many lines of the first block are forgotten.
    forgotten: usize,
    limit: usize,
}

impl History {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            blocks: VecDeque::new(),
            forgotten: 0,
            limit,
        }
    }

    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    pub(crate) fn len(&self) -> usize {
        let last = |block: &Block| (self.blocks.len() - 1) * BLOCK + block.ends.len();
        self.blocks.back().map_or(0, last) - self.forgotten
    }

    /// The block for the next line.
    fn open(&mut self) -> &mut Block {
        if self
            .blocks
            .back()
            .is_none_or(|block| block.ends.len() == BLOCK)
        {
            let old = self.forgotten.checked_sub(BLOCK).and_then(|forgotten| {
                self.forgotten = forgotten;
                self.blocks.pop_front()
            });
            let mut block = old.unwrap_or_default();
            block.truncate(0);
            self.blocks.push_back(block);
        }
        self.blocks.back_mut().expect("it was just added")
    }

    /// Takes a row that leaves the screen, with its clusters. There can be more than the
    /// limit, until [`Self::forget`].
    pub(crate) fn push(
        &mut self,
        mut cells: &[Cell],
        wraps: bool,
        styles: &Styles,
        clusters: &mut Clusters,
    ) {
        while !wraps
            && let [rest @ .., last] = cells
            && *last == Cell::default()
        {
            cells = rest;
        }
        let block = self.open();
        for run in cells.chunk_by(|a, b| a.style == b.style) {
            let contents = run.iter().map(|cell| cell.content);
            block.add(contents, styles[run[0].style], clusters);
        }
        block.finish(wraps);
    }

    /// Forgets the oldest lines above the limit.
    pub(crate) fn forget(&mut self) {
        self.forgotten += self.len().saturating_sub(self.limit);
        // One of them stays for the next lines.
        while self.forgotten >= 2 * BLOCK {
            self.forgotten -= BLOCK;
            self.blocks.pop_front();
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::new(self.limit);
    }

    /// The cells of a line, their styles, their clusters, and whether it wraps.
    pub(crate) fn line(&self, line: usize) -> (&[Content], &[Run], &Clusters, bool) {
        let line = self.forgotten + line;
        let (block, line) = (&self.blocks[line / BLOCK], line % BLOCK);
        (
            &block.contents[block.contents(line)],
            &block.runs[block.runs(line)],
            &block.clusters,
            block.ends[line].wraps,
        )
    }

    /// Puts a line in the cells of a row, as much as fits, and takes its clusters. Returns whether it wraps.
    pub(crate) fn load(
        &mut self,
        line: usize,
        cells: &mut [Cell],
        styles: &mut Styles,
        clusters: &mut Clusters,
    ) -> bool {
        let line = self.forgotten + line;
        let (block, line) = (&mut self.blocks[line / BLOCK], line % BLOCK);
        let mut contents = block.contents[block.contents(line)].iter();
        let mut free = cells.iter_mut();
        for run in &block.runs[block.runs(line)] {
            let style = styles.id(run.style);
            let contents = contents.by_ref().take(run.cells.into());
            // In this order, for the first one is asked once more at the end.
            for (content, cell) in contents.zip(free.by_ref()) {
                let content = clusters.take(*content, &mut block.clusters);
                *cell = Cell { content, style };
            }
        }
        block.ends[line].wraps
    }

    pub(crate) fn truncate(&mut self, lines: usize) {
        let lines = self.forgotten + lines;
        self.blocks.truncate(lines.div_ceil(BLOCK));
        if let Some(block) = self.blocks.get_mut(lines / BLOCK) {
            block.truncate(lines % BLOCK);
        }
    }

    /// Wraps all lines again, from one width to another.
    pub(crate) fn rewrap(&mut self, from: usize, to: usize, points: &mut [Point]) {
        let mut new = Wrapper {
            lines: Self::new(self.limit),
            columns: to,
            start: 0,
            offset: 0,
        };
        let mut wrapped = false;
        let first = mem::take(&mut self.forgotten);
        let blocks = mem::take(&mut self.blocks).into_iter().enumerate();
        for (at, mut block) in blocks {
            for line in 0..block.ends.len() {
                let Some(row) = (at * BLOCK + line).checked_sub(first) else {
                    continue;
                };
                wrapped = block.ends[line].wraps;
                let contents = &block.contents[block.contents(line)];
                let blank = Content::BLANK;
                let text = match wrapped {
                    // The last one is blank if a wide character didn't fit, and now it can.
                    true if contents.get(from - 1) == Some(&blank) => from - 1,
                    true => contents.len(),
                    false => contents
                        .iter()
                        .rposition(|cell| *cell != blank)
                        .map_or(0, |at| at + 1),
                };
                for point in &mut *points {
                    if let Point::Old { row: old, column } = *point
                        && old == row
                    {
                        // After the end of a whole line it stays as far from the text as it is.
                        let column = if wrapped { column.min(text) } else { column };
                        let offset = new.offset + column;
                        *point = Point::Read { offset };
                    }
                }
                let mut column = 0;
                for run in &block.runs[block.runs(line)] {
                    let cells = &contents[column..][..run.cells.into()];
                    let text = text.saturating_sub(column).min(cells.len());
                    let (cells, tail) = cells.split_at(text);
                    new.add(cells, run.style, &mut block.clusters, points);
                    if !wrapped {
                        new.add_tail(tail, run.style);
                    }
                    column += usize::from(run.cells);
                }
                if !wrapped {
                    new.finish(false, points);
                }
            }
        }
        if wrapped {
            new.finish(false, points);
        }
        *self = new.lines;
    }
}

/// Fills lines of another width.
struct Wrapper {
    lines: History,
    columns: usize,
    /// How many cells of the whole line there are so far, and before the line that isn't complete yet.
    offset: usize,
    start: usize,
}

impl Wrapper {
    /// Adds text to the whole line. Both halves of a wide character come together.
    fn add(
        &mut self,
        mut cells: &[Content],
        style: Style,
        clusters: &mut Clusters,
        points: &mut [Point],
    ) {
        while !cells.is_empty() {
            let free = self.columns - self.lines.open().width();
            if free == 0 {
                let last = self.lines.open().contents.last_mut();
                last.expect("the line is full").fill();
                self.finish(true, points);
                continue;
            }
            let fits = match cells.get(free) {
                Some(&Content::REST) => free - 1,
                _ => free.min(cells.len()),
            };
            let (now, later) = cells.split_at(fits);
            let block = self.lines.open();
            block.add(now.iter().copied(), style, clusters);
            if fits < free && !later.is_empty() {
                block.add([Content::BLANK].into_iter(), style, clusters);
                self.offset += fits;
                self.finish(true, points);
            } else {
                self.offset += fits;
            }
            cells = later;
        }
    }

    /// Adds coloured cells after the text, as many as fit: they are never worth another line.
    fn add_tail(&mut self, cells: &[Content], style: Style) {
        let block = self.lines.open();
        let fits = cells.len().min(self.columns - block.width());
        let cells = std::iter::repeat_n(Content::BLANK, fits);
        block.add(cells, style, &mut Clusters::default());
    }

    fn finish(&mut self, wraps: bool, points: &mut [Point]) {
        let row = self.lines.len();
        for point in points {
            if let Point::Read { offset } = *point
                && (offset < self.offset || !wraps)
            {
                // Only the end of a full row is after its last cell.
                let last = self.columns - usize::from(offset > self.offset);
                let column = (offset - self.start).min(last);
                *point = Point::New { row, column };
            }
        }
        self.lines.open().finish(wraps);
        self.start = self.offset;
        if !wraps {
            (self.start, self.offset) = (0, 0);
        }
    }
}
