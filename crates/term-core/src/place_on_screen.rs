//! Finds out where something belongs in a block that a console of Windows tells about.
//!
//! Such a console has a screen of its own. Older ones do not pass on what a program prints, but tell what
//! has changed at which place of that screen, and newer ones do so for programs that ask to have something
//! put at a place. A block has only what its own command has printed, so it begins somewhere further down.

use crate::grid::TerminalGrid;

/// Where the running block is on the screen of the console.
#[derive(Clone, Debug, Default)]
pub(crate) struct PlaceOnScreen {
    /// The row that the block begins in, counted from the very first one that the screen had.
    first_row: usize,
    /// The same when the block was new.
    began: usize,
    /// What was in the rows above it then. The last one has the command.
    above: Vec<String>,
    /// The cursor has been at the top of the screen, so everything may be new.
    was_at_top: bool,
}

impl PlaceOnScreen {
    /// A new `block` begins where the cursor of the `screen` is.
    pub fn start(&mut self, block: &mut TerminalGrid, screen: &TerminalGrid) {
        let row = screen.rows_gone + screen.cursor_row;
        let above = &screen.screen[..screen.cursor_row];
        *self = Self {
            first_row: row,
            began: row,
            above: above.iter().map(|line| line.to_plain_text()).collect(),
            was_at_top: false,
        };
        block.go_on_like(screen);
        block.cursor_row = 0;
    }

    /// The command is not on the screen any more, but the block stays where it is.
    pub fn forget_command(&mut self) {
        self.above.clear();
    }

    /// The row of the block that the cursor of the screen is in, unless it is above it.
    fn row_in(&self, block: &TerminalGrid, screen: &TerminalGrid) -> Option<usize> {
        let row = screen.rows_gone + screen.cursor_row;
        let row = row.checked_sub(self.first_row + block.rows_gone)?;
        Some(row.min(block.rows - 1))
    }

    /// Does the same on the screen and, where that belongs to it, in the block.
    pub fn apply(
        &mut self,
        block: &mut TerminalGrid,
        screen: &mut TerminalGrid,
        mut change: impl FnMut(&mut TerminalGrid),
    ) {
        let was_in_block = self.row_in(block, screen).is_some();
        if was_in_block {
            change(block);
        }
        change(screen);
        if let Some(row) = self.row_in(block, screen) {
            if !was_in_block {
                block.go_on_like(screen);
            }
            block.cursor_row = row;
        }
        self.was_at_top |= screen.cursor_row == 0;
    }

    /// Looks again where the block begins, as not every program goes on below its command. It can clear
    /// the screen, or use all of it and put everything back in the end. A console also lays out its lines
    /// anew when it gets another width.
    ///
    /// `is_complete` when the console has told everything for now. An older one hides the cursor before.
    pub fn settle(&mut self, block: &mut TerminalGrid, screen: &TerminalGrid, is_complete: bool) {
        let now = (self.first_row + block.rows_gone).saturating_sub(screen.rows_gone);
        if now == 0 && !is_complete {
            return;
        }
        let first = self.find(now, screen, is_complete);
        self.was_at_top &= !is_complete;
        if first != now {
            block.show_rows_of(screen, first);
            self.first_row = (screen.rows_gone + first).saturating_sub(block.rows_gone);
        }
    }

    /// The row on the screen that the block begins in. So far it has been `now`.
    fn find(&self, now: usize, screen: &TerminalGrid, is_complete: bool) -> usize {
        if screen.has_scroll_region() {
            return 0;
        }
        let is_cursor_above = is_complete && screen.cursor_row < now;
        let Some(command) = self.above.last().filter(|text| !text.is_empty()) else {
            return if is_cursor_above { 0 } else { now };
        };

        let began = self.began.saturating_sub(screen.rows_gone);
        let has = |row: usize, text: &String| {
            let line = screen.screen.get(row);
            !text.is_empty() && line.is_some_and(|line| line.to_plain_text() == *text)
        };
        let elsewhere = (1..=screen.cursor_row).rev().filter(|_| self.was_at_top);
        let below_command = [began, now]
            .into_iter()
            .chain(elsewhere)
            .filter(|&row| row > 0 && (row <= screen.cursor_row || !is_complete))
            .find(|&row| has(row - 1, command));
        if let Some(row) = below_command {
            return if is_complete { row } else { now };
        }

        let mut before = self.above.iter().rev().zip((0..began).rev());
        let is_something_left = before.any(|(text, row)| has(row, text));
        if is_something_left && !is_cursor_above {
            now
        } else {
            0
        }
    }
}
