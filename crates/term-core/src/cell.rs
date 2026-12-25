use std::ops::Range;

use serde::{Deserialize, Serialize};

/// Terminal color supporting default, 256-color palette, and 24-bit TrueColor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TermColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl TermColor {
    /// Convert to packed 0xRRGGBB using either Warp Dark or Solarized Light palette.
    pub fn to_rgb(self, is_foreground: bool) -> u32 {
        self.to_rgb_for_theme(is_foreground, false)
    }

    pub fn to_rgb_for_theme(self, is_foreground: bool, is_light: bool) -> u32 {
        match self {
            TermColor::Default => {
                if is_light {
                    if is_foreground { 0x50636a } else { 0xfdf6e3 }
                } else if is_foreground {
                    0xeceef2
                } else {
                    0x0d0e11
                }
            }
            TermColor::Rgb(r, g, b) => ((r as u32) << 16) | ((g as u32) << 8) | (b as u32),
            TermColor::Indexed(idx) => indexed_color_to_rgb(idx, is_light),
        }
    }
}

/// Bitflag attributes for a terminal cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CellFlags(pub u16);

impl CellFlags {
    pub const BOLD: u16 = 1 << 0;
    pub const DIM: u16 = 1 << 1;
    pub const ITALIC: u16 = 1 << 2;
    pub const UNDERLINE: u16 = 1 << 3;
    pub const INVERSE: u16 = 1 << 4;
    pub const STRIKETHROUGH: u16 = 1 << 5;
    pub const WIDE_CHAR: u16 = 1 << 6;
    pub const WIDE_CHAR_SPACER: u16 = 1 << 7;
    /// A space that was printed. A cell that nothing was ever printed into looks just the same.
    pub const SPACE: u16 = 1 << 8;
    /// One of the cells that a tab character has skipped.
    pub const TAB: u16 = 1 << 9;

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn contains(self, flag: u16) -> bool {
        (self.0 & flag) != 0
    }

    pub fn insert(&mut self, flag: u16) {
        self.0 |= flag;
    }

    pub fn remove(&mut self, flag: u16) {
        self.0 &= !flag;
    }

    pub const fn is_spacer(self) -> bool {
        self.contains(Self::WIDE_CHAR_SPACER)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct CellStyle {
    pub fg: TermColor,
    pub bg: TermColor,
    pub flags: CellFlags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: TermColor,
    pub bg: TermColor,
    pub flags: CellFlags,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: TermColor::Default,
            bg: TermColor::Default,
            flags: CellFlags::empty(),
        }
    }
}

impl Cell {
    pub fn with_style(ch: char, style: CellStyle) -> Self {
        Self {
            ch,
            fg: style.fg,
            bg: style.bg,
            flags: style.flags,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ch == ' '
            && self.bg == TermColor::Default
            && !self.flags.contains(CellFlags::INVERSE)
            && !self.flags.contains(CellFlags::UNDERLINE)
    }
}

/// Coalesced text run with uniform styling, ideal for fast GPUI rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledRun {
    pub text: String,
    pub fg: TermColor,
    pub bg: TermColor,
    pub flags: CellFlags,
}

/// How far it is from one tab stop to the next.
pub(crate) const TAB_STOP: usize = 8;

/// Text of `lines` for reading or searching. Rows that continue the one above are joined with it.
pub fn lines_to_text(lines: &[TermLine]) -> String {
    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 && !lines[idx - 1].wrapped {
            out.push('\n');
        }
        // A space that is the last to fit into a row still belongs between two words.
        out.push_str(&line.text_until(match line.wrapped {
            true => line.printed_len(),
            false => line.trimmed_len(),
        }));
    }
    out
}

/// Leave out the blank rows that come last.
pub(crate) fn drop_blank_end(lines: &mut Vec<TermLine>) {
    while lines.last().is_some_and(TermLine::is_empty) {
        lines.pop();
    }
    if let Some(last) = lines.last_mut().filter(|last| last.wrapped) {
        last.end_here();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermLine {
    pub cells: Vec<Cell>,
    pub wrapped: bool,
}

impl TermLine {
    pub fn blank(cols: usize) -> Self {
        Self {
            cells: vec![Cell::default(); cols],
            wrapped: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cells.iter().all(Cell::is_empty)
    }

    /// Index of the last non-empty cell + 1.
    pub fn trimmed_len(&self) -> usize {
        self.cells
            .iter()
            .rposition(|c| !c.is_empty())
            .map_or(0, |i| i + 1)
    }

    /// Like [`Self::trimmed_len`], but with the spaces and tabs that were printed at the end.
    pub fn printed_len(&self) -> usize {
        let blanks = CellFlags::SPACE | CellFlags::TAB | CellFlags::WIDE_CHAR_SPACER;
        self.cells
            .iter()
            .rposition(|c| !c.is_empty() || c.flags.contains(blanks))
            .map_or(0, |i| i + 1)
    }

    /// Where the last character that can be seen ends.
    pub fn text_len(&self) -> usize {
        let is_seen = |c: &Cell| !c.ch.is_whitespace() && c.ch != '\0';
        let last = self.cells.iter().rposition(is_seen);
        last.map_or(0, |i| {
            let is_wide = self.cells[i].flags.contains(CellFlags::WIDE_CHAR);
            (i + 1 + usize::from(is_wide)).min(self.cells.len())
        })
    }

    /// Give back the memory of the cells at the end of the row that nothing was printed into.
    pub fn shrink(&mut self) {
        self.cells.truncate(self.printed_len());
        self.cells.shrink_to_fit();
    }

    /// It does not go on in the next row, and the blanks at its end are no text. With such blanks
    /// zsh gets from an unfinished line of output to a new one for its prompt.
    pub(crate) fn end_here(&mut self) {
        let len = self.trimmed_len();
        self.cells[len..].fill(Cell::default());
        self.wrapped = false;
    }

    pub fn to_plain_text(&self) -> String {
        self.text_until(self.trimmed_len())
    }

    fn text_until(&self, len: usize) -> String {
        let cells = self.cells[..len].iter();
        let cells = cells.filter(|cell| !cell.flags.is_spacer());
        cells.map(|cell| cell.ch).collect()
    }

    /// What was printed into `cols`, for copying. Other than in [`Self::to_plain_text`], a tab is one
    /// here, even if not all of it is in there.
    pub fn copied_text(&self, cols: Range<usize>) -> String {
        let is_tab = |cell: &Cell| cell.flags.contains(CellFlags::TAB);
        let end = cols.end.min(self.cells.len());
        let mut out = String::with_capacity(end.saturating_sub(cols.start));
        let mut col = cols.start;
        while col < end {
            let cell = &self.cells[col];
            let stop = (col / TAB_STOP + 1) * TAB_STOP;
            // Something can have been printed over a part of it later.
            let skipped = self.cells.get(col..stop);
            if skipped.is_some_and(|cells| cells.iter().all(is_tab)) {
                out.push('\t');
                col = stop;
                continue;
            }
            if !cell.flags.is_spacer() {
                out.push(if cell.ch == '\0' { ' ' } else { cell.ch });
            }
            col += 1;
        }
        out
    }

    /// Group contiguous cells with identical styling into runs.
    pub fn to_styled_runs(&self) -> Vec<StyledRun> {
        let len = self.trimmed_len();
        if len == 0 {
            return Vec::new();
        }
        let mut runs: Vec<StyledRun> = Vec::new();
        for cell in &self.cells[..len] {
            if cell.flags.is_spacer() {
                continue;
            }
            // Normalize out metadata bits so contiguous runs coalesce cleanly.
            let visual_flags = CellFlags(
                cell.flags.0
                    & !(CellFlags::WIDE_CHAR
                        | CellFlags::WIDE_CHAR_SPACER
                        | CellFlags::SPACE
                        | CellFlags::TAB),
            );
            let (fg, bg) = if visual_flags.contains(CellFlags::INVERSE) {
                (
                    if cell.bg == TermColor::Default {
                        TermColor::Rgb(0x13, 0x16, 0x1f)
                    } else {
                        cell.bg
                    },
                    if cell.fg == TermColor::Default {
                        TermColor::Rgb(0xe2, 0xe8, 0xf0)
                    } else {
                        cell.fg
                    },
                )
            } else {
                (cell.fg, cell.bg)
            };

            if let Some(last) = runs.last_mut()
                && last.fg == fg
                && last.bg == bg
                && last.flags == visual_flags
            {
                last.text.push(cell.ch);
                continue;
            }
            let mut text = String::with_capacity(16);
            text.push(cell.ch);
            runs.push(StyledRun {
                text,
                fg,
                bg,
                flags: visual_flags,
            });
        }
        runs
    }
}

fn indexed_color_to_rgb(idx: u8, is_light: bool) -> u32 {
    // Authentic Warp Dark Mode ANSI 16 palette (from Warp default_themes.rs)
    const DARK_ANSI_16: [u32; 16] = [
        0x616161, // 0 Black
        0xff8272, // 1 Red
        0xb4fa72, // 2 Green
        0xfefdc2, // 3 Yellow
        0xa5d5fe, // 4 Blue
        0xff8ffd, // 5 Magenta
        0xd0d1fe, // 6 Cyan
        0xf1f1f1, // 7 White
        0x8e8e8e, // 8 Bright Black
        0xffc4bd, // 9 Bright Red
        0xd6fcb9, // 10 Bright Green
        0xfefdd5, // 11 Bright Yellow
        0xc1e3fe, // 12 Bright Blue
        0xffb1fe, // 13 Bright Magenta
        0xe5e6fe, // 14 Bright Cyan
        0xfeffff, // 15 Bright White
    ];

    // Authentic Warp Solarized Light ANSI 16 palette (from Warp default_themes.rs)
    const LIGHT_ANSI_16: [u32; 16] = [
        0x073642, // 0 Black
        0xdc322f, // 1 Red
        0x859900, // 2 Green
        0xb58900, // 3 Yellow
        0x268bd2, // 4 Blue
        0xd33682, // 5 Magenta
        0x2aa198, // 6 Cyan
        0x657b83, // 7 White (high-contrast on cream)
        0x586e75, // 8 Bright Black
        0xcb4b16, // 9 Bright Red
        0x586e75, // 10 Bright Green
        0x657b83, // 11 Bright Yellow
        0x268bd2, // 12 Bright Blue
        0x6c71c4, // 13 Bright Magenta
        0x2aa198, // 14 Bright Cyan
        0x073642, // 15 Bright White
    ];

    match idx {
        0..=15 => {
            if is_light {
                LIGHT_ANSI_16[idx as usize]
            } else {
                DARK_ANSI_16[idx as usize]
            }
        }
        16..=231 => {
            let n = idx - 16;
            let r = n / 36;
            let g = (n % 36) / 6;
            let b = n % 6;
            let level = |v: u8| if v == 0 { 0u32 } else { 55 + v as u32 * 40 };
            (level(r) << 16) | (level(g) << 8) | level(b)
        }
        232..=255 => {
            let v = 8 + (idx - 232) as u32 * 10;
            (v << 16) | (v << 8) | v
        }
    }
}
