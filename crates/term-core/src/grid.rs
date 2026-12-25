use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar;

use crate::bootstrap_echo::without_bootstrap_echo;
use crate::cell::{
    Cell, CellFlags, CellStyle, TAB_STOP, TermColor, TermLine, drop_blank_end, lines_to_text,
};

/// Stateful terminal character grid supporting ANSI SGR, cursor positioning,
/// scrolling regions (DECSTBM), wide characters (CJK/emoji), and scrollback.
#[derive(Clone, Debug)]
pub struct TerminalGrid {
    pub cols: usize,
    pub rows: usize,
    pub scrollback: VecDeque<TermLine>,
    pub max_scrollback: usize,
    pub screen: Vec<TermLine>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub pending_wrap: bool,
    pub cursor_visible: bool,
    pub style: CellStyle,
    /// Our remote bootstrap was (or will be) typed into this grid's shell: leave its echo out of
    /// every snapshot.
    pub hide_bootstrap_echo: bool,
    /// How many rows have left the screen at its top so far.
    pub(crate) rows_gone: usize,
    saved_cursor: Option<(usize, usize, CellStyle)>,
    scroll_top: usize,
    scroll_bottom: usize,
}

impl TerminalGrid {
    pub fn new(cols: usize, rows: usize, max_scrollback: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let screen = (0..rows).map(|_| TermLine::blank(cols)).collect();
        Self {
            cols,
            rows,
            scrollback: VecDeque::new(),
            max_scrollback,
            screen,
            cursor_row: 0,
            cursor_col: 0,
            pending_wrap: false,
            cursor_visible: true,
            style: CellStyle::default(),
            hide_bootstrap_echo: false,
            rows_gone: 0,
            saved_cursor: None,
            scroll_top: 0,
            scroll_bottom: rows - 1,
        }
    }

    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(1);
        let new_rows = new_rows.max(1);

        for line in &mut self.screen {
            line.cells.resize(new_cols, Cell::default());
        }
        if new_rows > self.rows {
            for _ in self.rows..new_rows {
                self.screen.push(TermLine::blank(new_cols));
            }
        } else if new_rows < self.rows {
            while self.screen.len() > new_rows {
                if self.cursor_row >= new_rows {
                    let top = self.screen.remove(0);
                    self.push_scrollback(top);
                    self.rows_gone += 1;
                    self.cursor_row = self.cursor_row.saturating_sub(1);
                } else {
                    self.screen.pop();
                }
            }
        }

        // A full row gets room again: go on behind its last character instead of on top of it.
        if self.pending_wrap && new_cols > self.cols {
            self.cursor_col += 1;
        }
        self.cols = new_cols;
        self.rows = new_rows;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.cursor_row = self.cursor_row.min(new_rows - 1);
        self.cursor_col = self.cursor_col.min(new_cols - 1);
        self.pending_wrap = false;
    }

    pub fn reset(&mut self) {
        self.scrollback.clear();
        self.screen = (0..self.rows).map(|_| TermLine::blank(self.cols)).collect();
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.pending_wrap = false;
        self.cursor_visible = true;
        self.style = CellStyle::default();
        self.saved_cursor = None;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows.saturating_sub(1);
    }

    fn push_scrollback(&mut self, mut line: TermLine) {
        if self.max_scrollback == 0 {
            return;
        }
        // Nothing prints into it any more.
        line.shrink();
        if self.scrollback.len() >= self.max_scrollback {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(line);
    }

    /// Prints from now on what `other` would, at the same column.
    pub(crate) fn go_on_like(&mut self, other: &Self) {
        self.cursor_row = other.cursor_row;
        self.cursor_col = other.cursor_col;
        self.pending_wrap = other.pending_wrap;
        self.cursor_visible = other.cursor_visible;
        self.style = other.style;
    }

    /// Shows what `other` does from the row `first` on. If that is not all of it, then there has been
    /// nothing before.
    pub(crate) fn show_rows_of(&mut self, other: &Self, first: usize) {
        let below = |row: usize| row.saturating_sub(first);
        self.go_on_like(other);
        self.cursor_row = below(other.cursor_row);
        self.saved_cursor = other
            .saved_cursor
            .map(|(row, col, style)| (below(row), col, style));
        self.scroll_top = other.scroll_top;
        self.scroll_bottom = other.scroll_bottom;
        self.screen = other.screen[first..].to_vec();
        self.screen.resize(other.rows, TermLine::blank(other.cols));
        if first > 0 {
            self.scrollback.clear();
            self.rows_gone = 0;
        }
    }

    /// Whether only a part of the screen scrolls.
    pub(crate) fn has_scroll_region(&self) -> bool {
        (self.scroll_top, self.scroll_bottom) != (0, self.rows - 1)
    }

    /// Everything above the row with the cursor goes away, and that row stays where it is.
    pub(crate) fn clear_above_cursor(&mut self) {
        self.scrollback.clear();
        self.screen[..self.cursor_row].fill(TermLine::blank(self.cols));
    }

    /// What had been printed before comes above everything else, as much of it as there is room for.
    pub fn put_above(&mut self, mut lines: Vec<TermLine>) {
        let room = self.max_scrollback.saturating_sub(self.scrollback.len());
        lines.drain(..lines.len().saturating_sub(room));
        lines.iter_mut().for_each(TermLine::shrink);
        lines.extend(std::mem::take(&mut self.scrollback));
        self.scrollback = lines.into();
    }

    pub fn put_char(&mut self, ch: char) {
        let width = ch.width().unwrap_or(1);
        if width == 0 {
            return;
        }

        if self.pending_wrap || (width == 2 && self.cursor_col + 1 >= self.cols) {
            let row = &mut self.screen[self.cursor_row];
            row.wrapped = true;
            // The space it ends with stands between two words, then.
            let last = row.cells.last_mut();
            if let Some(last) = last.filter(|last| self.pending_wrap && last.is_empty()) {
                last.flags.insert(CellFlags::SPACE);
            }
            self.cursor_col = 0;
            self.pending_wrap = false;
            self.linefeed();
        }

        let mut cell = Cell::with_style(ch, self.style);
        if width == 2 {
            cell.flags.insert(CellFlags::WIDE_CHAR);
        } else if ch == ' ' {
            cell.flags.insert(CellFlags::SPACE);
        }
        self.screen[self.cursor_row].cells[self.cursor_col] = cell;

        if width == 2 && self.cursor_col + 1 < self.cols {
            let mut spacer = Cell::with_style(' ', self.style);
            spacer.flags.insert(CellFlags::WIDE_CHAR_SPACER);
            self.screen[self.cursor_row].cells[self.cursor_col + 1] = spacer;
        }

        if self.cursor_col + width >= self.cols {
            self.cursor_col = self.cols - 1;
            self.pending_wrap = true;
            // The next character tells whether it goes on in the next row this time.
            let row = &mut self.screen[self.cursor_row];
            row.wrapped = false;
            if ch == ' ' {
                // This is how programs clear the rest of a row.
                row.end_here();
            }
        } else {
            self.cursor_col += width;
        }
    }

    pub fn carriage_return(&mut self) {
        self.cursor_col = 0;
        self.pending_wrap = false;
    }

    pub fn backspace(&mut self) {
        self.pending_wrap = false;
        self.cursor_col = self.cursor_col.saturating_sub(1);
    }

    pub fn tab(&mut self) {
        self.pending_wrap = false;
        let next = (self.cursor_col / TAB_STOP + 1) * TAB_STOP;
        let next = next.min(self.cols - 1);
        let skipped = &mut self.screen[self.cursor_row].cells[self.cursor_col..next];
        // It can also only be a way to get past something.
        if skipped.iter().all(|cell| *cell == Cell::default()) {
            for cell in skipped {
                cell.flags.insert(CellFlags::TAB);
            }
        }
        self.cursor_col = next;
    }

    pub fn linefeed(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_bottom {
            self.scroll_up(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    pub fn reverse_index(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_top {
            self.scroll_down(1);
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
        }
    }

    /// What the row above `row` went on with is not there any more.
    fn end_row_above(&mut self, row: usize) {
        let above = match row {
            0 => self.scrollback.back_mut(),
            _ => self.screen.get_mut(row - 1),
        };
        if let Some(line) = above.filter(|line| line.wrapped) {
            line.end_here();
        }
    }

    pub fn scroll_up(&mut self, count: usize) {
        let top = self.scroll_top;
        let bottom = self.scroll_bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        if top > 0 {
            self.end_row_above(top);
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);
        for _ in 0..n {
            let removed = self.screen.remove(top);
            if top == 0 && bottom == self.rows - 1 {
                self.push_scrollback(removed);
                self.rows_gone += 1;
            }
            self.screen.insert(bottom, TermLine::blank(self.cols));
        }
    }

    pub fn scroll_down(&mut self, count: usize) {
        let top = self.scroll_top;
        let bottom = self.scroll_bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);
        self.end_row_above(top);
        for _ in 0..n {
            self.screen.remove(bottom);
            self.screen.insert(top, TermLine::blank(self.cols));
        }
        self.screen[bottom].wrapped = false;
    }

    pub fn set_scroll_region(&mut self, top_1based: usize, bottom_1based: usize) {
        let top = top_1based.saturating_sub(1).min(self.rows - 1);
        let bottom = if bottom_1based == 0 {
            self.rows - 1
        } else {
            bottom_1based.saturating_sub(1).min(self.rows - 1)
        };
        if top < bottom {
            self.scroll_top = top;
            self.scroll_bottom = bottom;
        } else {
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
        }
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.pending_wrap = false;
    }

    pub fn move_cursor(&mut self, row_1based: usize, col_1based: usize) {
        self.cursor_row = row_1based.saturating_sub(1).min(self.rows - 1);
        self.cursor_col = col_1based.saturating_sub(1).min(self.cols - 1);
        self.pending_wrap = false;
    }

    pub fn move_up(&mut self, n: usize) {
        self.pending_wrap = false;
        self.cursor_row = self
            .cursor_row
            .saturating_sub(n.max(1))
            .max(self.scroll_top);
    }

    pub fn move_down(&mut self, n: usize) {
        self.pending_wrap = false;
        self.cursor_row = (self.cursor_row + n.max(1)).min(self.scroll_bottom);
    }

    pub fn move_right(&mut self, n: usize) {
        self.pending_wrap = false;
        self.cursor_col = (self.cursor_col + n.max(1)).min(self.cols - 1);
    }

    pub fn move_left(&mut self, n: usize) {
        self.pending_wrap = false;
        self.cursor_col = self.cursor_col.saturating_sub(n.max(1));
    }

    pub fn set_col(&mut self, col_1based: usize) {
        self.pending_wrap = false;
        self.cursor_col = col_1based.saturating_sub(1).min(self.cols - 1);
    }

    pub fn set_row(&mut self, row_1based: usize) {
        self.pending_wrap = false;
        self.cursor_row = row_1based.saturating_sub(1).min(self.rows - 1);
    }

    pub fn erase_in_display(&mut self, mode: u16) {
        let blank = Cell {
            bg: self.style.bg,
            ..Cell::default()
        };
        match mode {
            0 => {
                // Cursor to end of screen
                if self.cursor_col == 0 {
                    self.end_row_above(self.cursor_row);
                }
                self.erase_in_line(0);
                for r in (self.cursor_row + 1)..self.rows {
                    self.screen[r].cells.fill(blank);
                    self.screen[r].wrapped = false;
                }
            }
            1 => {
                // Beginning of screen to cursor
                self.end_row_above(0);
                for r in 0..self.cursor_row {
                    self.screen[r].cells.fill(blank);
                    self.screen[r].wrapped = false;
                }
                for cell in &mut self.screen[self.cursor_row].cells[..=self.cursor_col] {
                    *cell = blank;
                }
            }
            2 | 3 => {
                // Whole screen (3 also clears scrollback)
                if mode == 3 {
                    self.scrollback.clear();
                }
                self.end_row_above(0);
                for line in &mut self.screen {
                    line.cells.fill(blank);
                    line.wrapped = false;
                }
            }
            _ => {}
        }
    }

    pub fn erase_in_line(&mut self, mode: u16) {
        let blank = Cell {
            bg: self.style.bg,
            ..Cell::default()
        };
        let ends_row_above = match mode {
            // With a space zsh gets into the next row, and clears that before it goes on there.
            0 => self.cursor_col == 0 && self.screen[self.cursor_row].text_len() > 0,
            _ => mode == 2,
        };
        if ends_row_above {
            self.end_row_above(self.cursor_row);
        }
        let row = &mut self.screen[self.cursor_row];
        match mode {
            // The cursor is behind the last character of the row.
            0 if self.pending_wrap => {}
            0 => {
                row.cells[self.cursor_col..].fill(blank);
                row.wrapped = false;
            }
            1 => row.cells[..=self.cursor_col].fill(blank),
            2 => {
                row.cells.fill(blank);
                row.wrapped = false;
            }
            _ => {}
        }
    }

    pub fn erase_chars(&mut self, count: usize) {
        let blank = Cell {
            bg: self.style.bg,
            ..Cell::default()
        };
        let end = (self.cursor_col + count.max(1)).min(self.cols);
        let row = &mut self.screen[self.cursor_row];
        row.cells[self.cursor_col..end].fill(blank);
        row.wrapped &= end < self.cols;
    }

    pub fn insert_lines(&mut self, count: usize) {
        if self.cursor_row < self.scroll_top || self.cursor_row > self.scroll_bottom {
            return;
        }
        let n = count.max(1).min(self.scroll_bottom - self.cursor_row + 1);
        self.end_row_above(self.cursor_row);
        for _ in 0..n {
            self.screen.remove(self.scroll_bottom);
            self.screen
                .insert(self.cursor_row, TermLine::blank(self.cols));
        }
        self.screen[self.scroll_bottom].wrapped = false;
    }

    pub fn delete_lines(&mut self, count: usize) {
        if self.cursor_row < self.scroll_top || self.cursor_row > self.scroll_bottom {
            return;
        }
        let n = count.max(1).min(self.scroll_bottom - self.cursor_row + 1);
        self.end_row_above(self.cursor_row);
        for _ in 0..n {
            self.screen.remove(self.cursor_row);
            self.screen
                .insert(self.scroll_bottom, TermLine::blank(self.cols));
        }
    }

    pub fn insert_chars(&mut self, count: usize) {
        let n = count.max(1).min(self.cols - self.cursor_col);
        let row = &mut self.screen[self.cursor_row];
        for _ in 0..n {
            row.cells.pop();
            row.cells.insert(self.cursor_col, Cell::default());
        }
        row.wrapped = false;
    }

    pub fn delete_chars(&mut self, count: usize) {
        let n = count.max(1).min(self.cols - self.cursor_col);
        let row = &mut self.screen[self.cursor_row];
        for _ in 0..n {
            row.cells.remove(self.cursor_col);
            row.cells.push(Cell::default());
        }
        row.wrapped = false;
    }

    pub fn save_cursor(&mut self) {
        self.saved_cursor = Some((self.cursor_row, self.cursor_col, self.style));
    }

    pub fn restore_cursor(&mut self) {
        if let Some((row, col, style)) = self.saved_cursor {
            self.cursor_row = row.min(self.rows - 1);
            self.cursor_col = col.min(self.cols - 1);
            self.style = style;
            self.pending_wrap = false;
        }
    }

    pub fn apply_sgr(&mut self, params: &[u16]) {
        if params.is_empty() {
            self.style = CellStyle::default();
            return;
        }

        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => self.style = CellStyle::default(),
                1 => self.style.flags.insert(CellFlags::BOLD),
                2 => self.style.flags.insert(CellFlags::DIM),
                3 => self.style.flags.insert(CellFlags::ITALIC),
                4 => self.style.flags.insert(CellFlags::UNDERLINE),
                7 => self.style.flags.insert(CellFlags::INVERSE),
                9 => self.style.flags.insert(CellFlags::STRIKETHROUGH),
                22 => {
                    self.style.flags.remove(CellFlags::BOLD);
                    self.style.flags.remove(CellFlags::DIM);
                }
                23 => self.style.flags.remove(CellFlags::ITALIC),
                24 => self.style.flags.remove(CellFlags::UNDERLINE),
                27 => self.style.flags.remove(CellFlags::INVERSE),
                29 => self.style.flags.remove(CellFlags::STRIKETHROUGH),
                30..=37 => self.style.fg = TermColor::Indexed((params[i] - 30) as u8),
                38 => {
                    if let Some((color, consumed)) = parse_extended_color(&params[i + 1..]) {
                        self.style.fg = color;
                        i += consumed;
                    }
                }
                39 => self.style.fg = TermColor::Default,
                40..=47 => self.style.bg = TermColor::Indexed((params[i] - 40) as u8),
                48 => {
                    if let Some((color, consumed)) = parse_extended_color(&params[i + 1..]) {
                        self.style.bg = color;
                        i += consumed;
                    }
                }
                49 => self.style.bg = TermColor::Default,
                90..=97 => self.style.fg = TermColor::Indexed((params[i] - 90 + 8) as u8),
                100..=107 => self.style.bg = TermColor::Indexed((params[i] - 100 + 8) as u8),
                _ => {}
            }
            i += 1;
        }
    }

    /// Return all lines (scrollback + active screen), optionally trimming trailing blank rows.
    pub fn snapshot_lines(&self, trim_trailing_empty: bool) -> Vec<TermLine> {
        let (mut lines, _) = self.visible_rows();
        if trim_trailing_empty {
            drop_blank_end(&mut lines);
        }
        lines
    }

    /// Return scrollback + active screen lines, preserving at least through the cursor's row
    /// so Classic Mode always renders the live prompt line and cursor, together with that cursor's
    /// (row, column) within the returned lines.
    pub fn snapshot_with_cursor(&self) -> (Vec<TermLine>, (usize, usize)) {
        let (mut lines, cursor) = self.visible_rows();
        while lines.len() > cursor.0 + 1 && lines.last().is_some_and(TermLine::is_empty) {
            lines.pop();
        }
        (lines, cursor)
    }

    /// What stands in front of the cursor, in its line.
    pub fn text_before_cursor(&self) -> String {
        let line = self.screen.get(self.cursor_row).map(|line| &line.cells[..]);
        let cells = line.unwrap_or_default().iter().take(self.cursor_col);
        let cells = cells.filter(|cell| !cell.flags.is_spacer());
        cells.map(|cell| cell.ch).collect()
    }

    fn visible_rows(&self) -> (Vec<TermLine>, (usize, usize)) {
        let rows = self.scrollback.iter().chain(&self.screen);
        let cursor = (self.scrollback.len() + self.cursor_row, self.cursor_col);
        if self.hide_bootstrap_echo {
            without_bootstrap_echo(rows, cursor)
        } else {
            (rows.cloned().collect(), cursor)
        }
    }

    /// Extract plain text suitable for copying or filtering.
    pub fn plain_text(&self, trim_trailing_empty: bool) -> String {
        lines_to_text(&self.snapshot_lines(trim_trailing_empty))
    }

    pub fn line_count(&self, trim_trailing_empty: bool) -> usize {
        let total = self.scrollback.len() + self.screen.len();
        if !trim_trailing_empty {
            return total;
        }
        let mut trailing = 0;
        for line in self.screen.iter().rev() {
            if line.is_empty() {
                trailing += 1;
            } else {
                return total - trailing;
            }
        }
        for line in self.scrollback.iter().rev() {
            if line.is_empty() {
                trailing += 1;
            } else {
                break;
            }
        }
        total - trailing
    }
}

fn parse_extended_color(rest: &[u16]) -> Option<(TermColor, usize)> {
    match *rest.first()? {
        5 if rest.len() >= 2 => Some((TermColor::Indexed(rest[1] as u8), 2)),
        2 if rest.len() >= 4 => Some((
            TermColor::Rgb(rest[1] as u8, rest[2] as u8, rest[3] as u8),
            4,
        )),
        _ => None,
    }
}
