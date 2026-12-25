use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::clicks::{Pointed, Reach, run_at};
use crate::syntax::{SyntaxSpan, highlight_shell};
use crate::vim::{EditorAction, EditorKeyEvent, VimMode, VimPending};

#[derive(Clone, Debug)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
}

/// Warp-style rich text editor input buffer with multi-line editing, mouse cursor
/// placement & drag selection, undo/redo stack, inline ghost-text autosuggestion,
/// shell syntax highlighting, and full Vim mode support.
#[derive(Clone, Debug)]
pub struct InputEditor {
    text: String,
    /// Byte index on a valid UTF-8 grapheme boundary.
    cursor: usize,
    /// Where the selection started. Never the same as the cursor: an empty selection would swallow
    /// the next character that is typed (it grows along with the cursor).
    anchor: Option<usize>,
    /// What was selected by clicking more than once. Dragging goes on from there.
    clicked: Option<(Reach, Range<usize>)>,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    /// Where the word that is being typed ends. Typing on there belongs to the same undo step.
    typing_at: Option<usize>,
    pub vim_enabled: bool,
    pub vim_mode: VimMode,
    vim_pending: VimPending,
    yank_register: String,
    /// Inline ghost-text suffix shown dimmed after cursor when cursor is at end of buffer.
    pub autosuggestion: Option<String>,
}

impl Default for InputEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl InputEditor {
    pub fn new() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            anchor: None,
            clicked: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            typing_at: None,
            vim_enabled: false,
            vim_mode: VimMode::Insert,
            vim_pending: VimPending::None,
            yank_register: String::new(),
            autosuggestion: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection_range(&self) -> Option<Range<usize>> {
        let a = self.anchor?;
        if a == self.cursor {
            None
        } else if a < self.cursor {
            Some(a..self.cursor)
        } else {
            Some(self.cursor..a)
        }
    }

    pub fn selected_text(&self) -> Option<&str> {
        let r = self.selection_range()?;
        Some(&self.text[r])
    }

    pub fn set_vim_enabled(&mut self, enabled: bool) {
        self.vim_enabled = enabled;
        self.vim_mode = VimMode::Insert;
        self.vim_pending = VimPending::None;
    }

    pub fn toggle_vim_mode(&mut self) {
        self.set_vim_enabled(!self.vim_enabled);
    }

    pub fn set_text(&mut self, value: impl Into<String>) {
        self.push_undo();
        self.text = value.into();
        self.cursor = self.text.len();
        self.anchor = None;
        self.vim_pending = VimPending::None;
    }

    pub fn clear(&mut self) {
        if !self.text.is_empty() {
            self.push_undo();
        }
        self.text.clear();
        self.cursor = 0;
        self.anchor = None;
        self.autosuggestion = None;
        self.vim_pending = VimPending::None;
        if self.vim_enabled {
            self.vim_mode = VimMode::Insert;
        }
    }

    /// See [`highlight_shell`].
    pub fn syntax_spans(&self, escape: char) -> Vec<SyntaxSpan> {
        highlight_shell(&self.text, escape)
    }

    /// Return suffix of autosuggestion to render dimmed right after the text
    /// (only when cursor is at the end of a single-line or multi-line buffer).
    pub fn ghost_suffix(&self) -> Option<&str> {
        if self.cursor != self.text.len() || self.text.is_empty() {
            return None;
        }
        let suggestion = self.autosuggestion.as_deref()?;
        suggestion
            .strip_prefix(&self.text)
            .filter(|suffix| !suffix.is_empty())
    }

    pub fn accept_autosuggestion(&mut self) -> bool {
        if let Some(suffix) = self.ghost_suffix().map(ToOwned::to_owned) {
            self.insert_str(&suffix);
            self.autosuggestion = None;
            true
        } else {
            false
        }
    }

    pub fn accept_autosuggestion_word(&mut self) -> bool {
        if let Some(suffix) = self.ghost_suffix().map(ToOwned::to_owned) {
            let mut end = 0;
            let mut seen_non_ws = false;
            for (idx, ch) in suffix.char_indices() {
                if ch.is_whitespace() {
                    if seen_non_ws {
                        end = idx;
                        break;
                    }
                } else {
                    seen_non_ws = true;
                }
                end = idx + ch.len_utf8();
            }
            if end > 0 {
                self.insert_str(&suffix[..end]);
                return true;
            }
        }
        false
    }

    /// Remember the line as it is, so that everything [`Self::try_out`] shows from here on is a
    /// single undo step.
    pub fn checkpoint(&mut self) {
        self.push_undo();
    }

    /// Show other text in place of the line without an undo step of its own.
    pub fn try_out(&mut self, text: impl Into<String>, cursor: usize) {
        self.text = text.into();
        self.cursor = self.clamp_boundary(cursor);
        self.anchor = None;
        self.autosuggestion = None;
    }

    /// Go back to the last [`Self::checkpoint`] as if nothing had been tried out.
    pub fn roll_back(&mut self) {
        if let Some(snap) = self.undo_stack.pop() {
            self.restore(snap);
        }
    }

    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let is_key = s.chars().count() == 1;
        if !(is_key && self.continues_word(s)) {
            self.push_undo();
        }
        if let Some(r) = self.selection_range() {
            self.text.replace_range(r.clone(), s);
            self.cursor = r.start + s.len();
            self.anchor = None;
        } else {
            self.text.insert_str(self.cursor, s);
            self.cursor += s.len();
            self.anchor = None;
        }
        self.typing_at = is_key.then_some(self.cursor);
    }

    /// Whether `key` goes on with the word that was typed last, or with the space after it.
    fn continues_word(&self, key: &str) -> bool {
        let after_space = self.text[..self.cursor].ends_with(char::is_whitespace);
        self.typing_at == Some(self.cursor)
            && self.anchor.is_none()
            && (key.starts_with(char::is_whitespace) || !after_space)
    }

    pub fn insert_newline(&mut self) {
        self.insert_str("\n");
    }

    pub fn backspace(&mut self) {
        if let Some(r) = self.selection_range() {
            self.push_undo();
            self.text.replace_range(r.clone(), "");
            self.cursor = r.start;
            self.anchor = None;
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let prev = self.prev_grapheme(self.cursor);
        self.push_undo();
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = None;
    }

    pub fn delete_forward(&mut self) {
        if let Some(r) = self.selection_range() {
            self.push_undo();
            self.text.replace_range(r.clone(), "");
            self.cursor = r.start;
            self.anchor = None;
            return;
        }
        if self.cursor >= self.text.len() {
            return;
        }
        let next = self.next_grapheme(self.cursor);
        self.push_undo();
        self.text.replace_range(self.cursor..next, "");
        self.anchor = None;
    }

    pub fn delete_word_backward(&mut self) {
        if self.selection_range().is_some() {
            self.backspace();
            return;
        }
        let target = self.prev_word_boundary(self.cursor);
        if target < self.cursor {
            self.push_undo();
            self.text.replace_range(target..self.cursor, "");
            self.cursor = target;
            self.anchor = None;
        }
    }

    pub fn delete_to_line_start(&mut self) {
        let start = self.line_start_byte(self.cursor);
        if start < self.cursor {
            self.push_undo();
            self.text.replace_range(start..self.cursor, "");
            self.cursor = start;
            self.anchor = None;
        }
    }

    pub fn delete_to_line_end(&mut self) {
        let end = self.line_end_byte(self.cursor);
        if self.cursor < end {
            self.push_undo();
            self.text.replace_range(self.cursor..end, "");
            self.anchor = None;
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = (!self.text.is_empty()).then_some(0);
        self.cursor = self.text.len();
    }

    /// The mouse was pressed, for the `clicks`th time in a row.
    pub fn press(&mut self, at: Pointed, clicks: usize, extend: bool) {
        self.clicked = None;
        if clicks < 2 {
            self.move_to(at.gap, extend);
            return;
        }
        let line = self.line_around(at.on);
        let reach = Reach::of(clicks, &self.text[line]);
        let range = self.reached(reach, at.on);
        self.select(range.start, range.end);
        self.clicked = Some((reach, range));
    }

    /// The mouse is dragged there. After a double click the selection grows word by word, and after
    /// more of them line by line.
    pub fn drag(&mut self, at: Pointed) {
        let clicked = self.clicked.clone();
        // The text can have become another one in the meantime.
        let clicked = clicked.filter(|(_, from)| self.text.get(from.clone()).is_some());
        let Some((reach, from)) = clicked else {
            self.move_to(at.gap, true);
            return;
        };
        let to = self.reached(reach, at.on);
        match to.start < from.start {
            true => self.select(from.end.max(to.end), to.start),
            false => self.select(from.start, from.end.max(to.end)),
        }
    }

    fn select(&mut self, anchor: usize, cursor: usize) {
        self.anchor = (anchor != cursor).then_some(anchor);
        self.cursor = cursor;
    }

    fn line_around(&self, pos: usize) -> Range<usize> {
        let pos = self.clamp_boundary(pos);
        self.line_start_byte(pos)..self.line_end_byte(pos)
    }

    /// As much of the line that `pos` is in.
    fn reached(&self, reach: Reach, pos: usize) -> Range<usize> {
        let line = self.line_around(pos);
        let text = &self.text[line.clone()];
        let word = run_at(text, pos - line.start, kind_of);
        let range = reach.range(text, word);
        line.start + range.start..line.start + range.end
    }

    /// Position cursor from 0-based (line, column_in_chars) — used for mouse clicks & drags.
    pub fn set_cursor_line_col(&mut self, target_line: usize, target_col: usize, extend: bool) {
        let mut current_line = 0usize;
        let mut line_start = 0usize;
        for (i, ch) in self.text.char_indices() {
            if current_line == target_line {
                break;
            }
            if ch == '\n' {
                current_line += 1;
                line_start = i + 1;
            }
        }
        if current_line < target_line {
            // Clicked below last line
            self.move_to(self.text.len(), extend);
            return;
        }
        let line_end = self.line_end_byte(line_start);
        let slice = &self.text[line_start..line_end];
        let mut byte_offset = line_start;
        for (col, (rel_i, ch)) in slice.char_indices().enumerate() {
            if col >= target_col {
                byte_offset = line_start + rel_i;
                self.move_to(byte_offset, extend);
                return;
            }
            byte_offset = line_start + rel_i + ch.len_utf8();
        }
        self.move_to(byte_offset, extend);
    }

    /// 0-based (line, column_in_chars) of the current cursor.
    pub fn cursor_line_col(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor];
        let line = before.bytes().filter(|&b| b == b'\n').count();
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let col = before[line_start..].chars().count();
        (line, col)
    }

    pub fn line_count(&self) -> usize {
        self.text.bytes().filter(|&b| b == b'\n').count() + 1
    }

    pub fn lines(&self) -> Vec<&str> {
        self.text.split('\n').collect()
    }

    /// Put the cursor at a byte index, or the end of the selection if it is to `extend`.
    pub fn set_cursor(&mut self, pos: usize, extend: bool) {
        self.move_to(pos, extend);
    }

    pub fn move_left(&mut self, extend: bool) {
        if !extend && let Some(r) = self.selection_range() {
            self.cursor = r.start;
            self.anchor = None;
            return;
        }
        let prev = self.prev_grapheme(self.cursor);
        self.move_to(prev, extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && let Some(r) = self.selection_range() {
            self.cursor = r.end;
            self.anchor = None;
            return;
        }
        let next = self.next_grapheme(self.cursor);
        self.move_to(next, extend);
    }

    pub fn move_word_left(&mut self, extend: bool) {
        let target = self.prev_word_boundary(self.cursor);
        self.move_to(target, extend);
    }

    pub fn move_word_right(&mut self, extend: bool) {
        let target = self.next_word_boundary(self.cursor);
        self.move_to(target, extend);
    }

    pub fn move_line_start(&mut self, extend: bool) {
        let target = self.line_start_byte(self.cursor);
        self.move_to(target, extend);
    }

    pub fn move_line_end(&mut self, extend: bool) {
        let target = self.line_end_byte(self.cursor);
        self.move_to(target, extend);
    }

    pub fn move_up(&mut self, extend: bool) -> bool {
        let (line, col) = self.cursor_line_col();
        if line == 0 {
            return false;
        }
        self.set_cursor_line_col(line - 1, col, extend);
        true
    }

    pub fn move_down(&mut self, extend: bool) -> bool {
        let (line, col) = self.cursor_line_col();
        if line + 1 >= self.line_count() {
            return false;
        }
        self.set_cursor_line_col(line + 1, col, extend);
        true
    }

    pub fn undo(&mut self) -> bool {
        if let Some(snap) = self.undo_stack.pop() {
            self.redo_stack.push(self.snapshot());
            self.restore(snap);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(snap) = self.redo_stack.pop() {
            self.undo_stack.push(self.snapshot());
            self.restore(snap);
            true
        } else {
            false
        }
    }

    /// Main keyboard dispatcher supporting macOS IDE shortcuts + optional Vim mode.
    pub fn handle_key(&mut self, ev: &EditorKeyEvent) -> EditorAction {
        let key = ev.key.as_str();

        // Global Cmd shortcuts (always active on macOS, even in Vim Normal mode).
        if ev.cmd {
            return match key {
                "a" => {
                    self.select_all();
                    EditorAction::Handled
                }
                "c" => {
                    if let Some(sel) = self.selected_text() {
                        EditorAction::Copy(sel.to_string())
                    } else if !self.text.is_empty() {
                        EditorAction::Copy(self.text.clone())
                    } else {
                        EditorAction::Ignored
                    }
                }
                "x" => {
                    if let Some(r) = self.selection_range() {
                        let cut = self.text[r.clone()].to_string();
                        self.push_undo();
                        self.text.replace_range(r.clone(), "");
                        self.cursor = r.start;
                        self.anchor = None;
                        EditorAction::Cut(cut)
                    } else {
                        EditorAction::Ignored
                    }
                }
                "v" => EditorAction::RequestPaste,
                "z" if ev.shift => {
                    self.redo();
                    EditorAction::Handled
                }
                "z" => {
                    self.undo();
                    EditorAction::Handled
                }
                "left" => {
                    self.move_line_start(ev.shift);
                    EditorAction::Handled
                }
                "right" => {
                    self.move_line_end(ev.shift);
                    EditorAction::Handled
                }
                "backspace" => {
                    self.delete_to_line_start();
                    EditorAction::Handled
                }
                "k" => EditorAction::ClearScreen,
                _ => EditorAction::Ignored,
            };
        }

        // Universal Ctrl shortcuts
        if ev.ctrl {
            return match key {
                "c" => EditorAction::Interrupt,
                "r" if self.vim_enabled && self.vim_mode == VimMode::Normal => {
                    self.redo();
                    EditorAction::Handled
                }
                "r" => EditorAction::HistorySearch,
                "l" => EditorAction::ClearScreen,
                "a" => {
                    self.move_line_start(false);
                    EditorAction::Handled
                }
                "e" => {
                    self.move_line_end(false);
                    EditorAction::Handled
                }
                "u" => {
                    self.delete_to_line_start();
                    EditorAction::Handled
                }
                "k" => {
                    self.delete_to_line_end();
                    EditorAction::Handled
                }
                "w" => {
                    self.delete_word_backward();
                    EditorAction::Handled
                }
                "[" if self.vim_enabled => {
                    self.enter_vim_normal();
                    EditorAction::Handled
                }
                _ => EditorAction::Ignored,
            };
        }

        // Dispatch to Vim Normal / Visual when Vim mode is enabled.
        if self.vim_enabled {
            match self.vim_mode {
                VimMode::Normal => return self.handle_vim_normal(ev),
                VimMode::Visual | VimMode::VisualLine => return self.handle_vim_visual(ev),
                VimMode::Insert => {
                    if key == "escape" {
                        self.enter_vim_normal();
                        return EditorAction::Handled;
                    }
                }
            }
        }

        // Insert / Standard IDE mode
        match key {
            "enter" => {
                if ev.shift || ev.alt {
                    self.insert_newline();
                    EditorAction::Handled
                } else {
                    EditorAction::Submit
                }
            }
            "tab" => EditorAction::TriggerCompletion,
            "backspace" => {
                if ev.alt {
                    self.delete_word_backward();
                } else {
                    self.backspace();
                }
                EditorAction::Handled
            }
            "delete" => {
                self.delete_forward();
                EditorAction::Handled
            }
            "left" => {
                if ev.alt {
                    self.move_word_left(ev.shift);
                } else {
                    self.move_left(ev.shift);
                }
                EditorAction::Handled
            }
            "right" => {
                if !ev.shift && self.cursor == self.text.len() && self.ghost_suffix().is_some() {
                    if ev.alt {
                        self.accept_autosuggestion_word();
                    } else {
                        self.accept_autosuggestion();
                    }
                    return EditorAction::AcceptAutosuggestion;
                }
                if ev.alt {
                    self.move_word_right(ev.shift);
                } else {
                    self.move_right(ev.shift);
                }
                EditorAction::Handled
            }
            "up" => {
                if !ev.shift && !self.move_up(false) {
                    EditorAction::HistoryPrev
                } else {
                    if ev.shift {
                        self.move_up(true);
                    }
                    EditorAction::Handled
                }
            }
            "down" => {
                if !ev.shift && !self.move_down(false) {
                    EditorAction::HistoryNext
                } else {
                    if ev.shift {
                        self.move_down(true);
                    }
                    EditorAction::Handled
                }
            }
            "home" => {
                self.move_line_start(ev.shift);
                EditorAction::Handled
            }
            "end" => {
                if !ev.shift && self.cursor == self.text.len() && self.ghost_suffix().is_some() {
                    self.accept_autosuggestion();
                    return EditorAction::AcceptAutosuggestion;
                }
                self.move_line_end(ev.shift);
                EditorAction::Handled
            }
            _ => {
                if let Some(ch) = &ev.key_char
                    && !ch.is_empty()
                    && !ch.chars().all(|c| c.is_control())
                {
                    self.insert_str(ch);
                    return EditorAction::Handled;
                }
                EditorAction::Ignored
            }
        }
    }

    fn enter_vim_normal(&mut self) {
        self.vim_mode = VimMode::Normal;
        self.vim_pending = VimPending::None;
        self.anchor = None;
        if self.cursor > self.line_start_byte(self.cursor)
            && self.cursor == self.line_end_byte(self.cursor)
        {
            self.cursor = self.prev_grapheme(self.cursor);
        }
    }

    fn handle_vim_normal(&mut self, ev: &EditorKeyEvent) -> EditorAction {
        let key = ev.key.as_str();
        let ch = ev.key_char.as_deref().and_then(|s| s.chars().next());

        if key == "escape" {
            self.vim_pending = VimPending::None;
            self.anchor = None;
            return EditorAction::Handled;
        }
        if key == "enter" {
            return EditorAction::Submit;
        }
        if key == "up" {
            if !self.move_up(false) {
                return EditorAction::HistoryPrev;
            }
            return EditorAction::Handled;
        }
        if key == "down" {
            if !self.move_down(false) {
                return EditorAction::HistoryNext;
            }
            return EditorAction::Handled;
        }
        if key == "left" {
            self.move_left(false);
            return EditorAction::Handled;
        }
        if key == "right" {
            self.move_right(false);
            return EditorAction::Handled;
        }

        let Some(c) = ch else {
            return EditorAction::Ignored;
        };

        // Handle pending multi-key Vim sequences (dd, dw, cw, ciw, yy, gg, r<ch>)
        match self.vim_pending {
            VimPending::Replace => {
                self.vim_pending = VimPending::None;
                if self.cursor < self.text.len() {
                    let next = self.next_grapheme(self.cursor);
                    self.push_undo();
                    self.text.replace_range(self.cursor..next, &c.to_string());
                    self.anchor = None;
                }
                return EditorAction::Handled;
            }
            VimPending::Goto => {
                self.vim_pending = VimPending::None;
                if c == 'g' {
                    self.cursor = 0;
                }
                return EditorAction::Handled;
            }
            VimPending::TextObject { op, modifier } => {
                self.vim_pending = VimPending::None;
                if let Some(range) = self.text_object_range(c, modifier == 'a') {
                    self.apply_vim_operator(op, range);
                }
                return EditorAction::Handled;
            }
            VimPending::Delete | VimPending::Change | VimPending::Yank => {
                let op = match self.vim_pending {
                    VimPending::Delete => 'd',
                    VimPending::Change => 'c',
                    VimPending::Yank => 'y',
                    _ => unreachable!(),
                };
                if c == 'i' || c == 'a' {
                    self.vim_pending = VimPending::TextObject { op, modifier: c };
                    return EditorAction::Handled;
                }
                self.vim_pending = VimPending::None;
                let range = match c {
                    x if x == op => {
                        // dd, cc, yy -> whole current line
                        let start = self.line_start_byte(self.cursor);
                        let end = self.line_end_byte(self.cursor);
                        let full_end = if end < self.text.len() && op != 'c' {
                            end + 1
                        } else {
                            end
                        };
                        Some(start..full_end)
                    }
                    'w' | 'e' => Some(self.cursor..self.next_word_boundary(self.cursor)),
                    'b' => Some(self.prev_word_boundary(self.cursor)..self.cursor),
                    '$' => Some(self.cursor..self.line_end_byte(self.cursor)),
                    '0' | '^' => Some(self.line_start_byte(self.cursor)..self.cursor),
                    _ => None,
                };
                if let Some(r) = range {
                    self.apply_vim_operator(op, r);
                }
                return EditorAction::Handled;
            }
            VimPending::None => {}
        }

        match c {
            // Navigation
            'h' => self.move_left(false),
            'l' => self.move_right(false),
            'k' => {
                if !self.move_up(false) {
                    return EditorAction::HistoryPrev;
                }
            }
            'j' => {
                if !self.move_down(false) {
                    return EditorAction::HistoryNext;
                }
            }
            'w' | 'W' => self.move_word_right(false),
            'b' | 'B' => self.move_word_left(false),
            'e' | 'E' => {
                let end = self.next_word_end(self.cursor);
                self.cursor = end;
            }
            '0' => self.move_line_start(false),
            '^' => {
                let mut pos = self.line_start_byte(self.cursor);
                let end = self.line_end_byte(self.cursor);
                while pos < end && self.text.as_bytes()[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                self.cursor = pos;
            }
            '$' => self.move_line_end(false),
            'G' => self.cursor = self.text.len(),
            'g' => self.vim_pending = VimPending::Goto,

            // Enter Insert mode variants
            'i' => self.vim_mode = VimMode::Insert,
            'a' => {
                if self.cursor < self.line_end_byte(self.cursor) {
                    self.cursor = self.next_grapheme(self.cursor);
                }
                self.vim_mode = VimMode::Insert;
            }
            'I' => {
                self.move_line_start(false);
                self.vim_mode = VimMode::Insert;
            }
            'A' => {
                self.move_line_end(false);
                self.vim_mode = VimMode::Insert;
            }
            'o' => {
                self.move_line_end(false);
                self.insert_newline();
                self.vim_mode = VimMode::Insert;
            }
            'O' => {
                self.move_line_start(false);
                self.insert_newline();
                self.move_left(false);
                self.vim_mode = VimMode::Insert;
            }

            // Visual modes
            'v' => {
                self.anchor = Some(self.cursor);
                self.vim_mode = VimMode::Visual;
            }
            'V' => {
                self.anchor = Some(self.line_start_byte(self.cursor));
                self.cursor = self.line_end_byte(self.cursor);
                self.vim_mode = VimMode::VisualLine;
            }

            // Editing operators
            'd' => self.vim_pending = VimPending::Delete,
            'c' => self.vim_pending = VimPending::Change,
            'y' => self.vim_pending = VimPending::Yank,
            'r' => self.vim_pending = VimPending::Replace,
            'x' => {
                if self.cursor < self.text.len() {
                    let next = self.next_grapheme(self.cursor);
                    self.apply_vim_operator('d', self.cursor..next);
                }
            }
            'X' => {
                if self.cursor > 0 {
                    let prev = self.prev_grapheme(self.cursor);
                    self.apply_vim_operator('d', prev..self.cursor);
                }
            }
            'D' => {
                let end = self.line_end_byte(self.cursor);
                self.apply_vim_operator('d', self.cursor..end);
            }
            'C' => {
                let end = self.line_end_byte(self.cursor);
                self.apply_vim_operator('c', self.cursor..end);
            }
            'p' => {
                if !self.yank_register.is_empty() {
                    let y = self.yank_register.clone();
                    if self.cursor < self.line_end_byte(self.cursor) {
                        self.cursor = self.next_grapheme(self.cursor);
                    }
                    self.insert_str(&y);
                }
            }
            'P' => {
                if !self.yank_register.is_empty() {
                    let y = self.yank_register.clone();
                    self.insert_str(&y);
                }
            }
            'u' => {
                self.undo();
            }
            _ => return EditorAction::Ignored,
        }
        EditorAction::Handled
    }

    fn handle_vim_visual(&mut self, ev: &EditorKeyEvent) -> EditorAction {
        let key = ev.key.as_str();
        if key == "escape" {
            self.anchor = None;
            self.vim_mode = VimMode::Normal;
            return EditorAction::Handled;
        }
        let Some(c) = ev.key_char.as_deref().and_then(|s| s.chars().next()) else {
            return EditorAction::Ignored;
        };
        match c {
            'h' => self.move_left(true),
            'l' => self.move_right(true),
            'k' => {
                self.move_up(true);
            }
            'j' => {
                self.move_down(true);
            }
            'w' => self.move_word_right(true),
            'b' => self.move_word_left(true),
            '0' => self.move_line_start(true),
            '$' => self.move_line_end(true),
            'd' | 'x' => {
                if let Some(r) = self.selection_range() {
                    self.apply_vim_operator('d', r);
                }
                self.vim_mode = VimMode::Normal;
            }
            'c' => {
                if let Some(r) = self.selection_range() {
                    self.apply_vim_operator('c', r);
                }
            }
            'y' => {
                if let Some(r) = self.selection_range() {
                    let copied = self.text[r.clone()].to_string();
                    self.yank_register = copied.clone();
                    self.anchor = None;
                    self.vim_mode = VimMode::Normal;
                    return EditorAction::Copy(copied);
                }
            }
            _ => return EditorAction::Ignored,
        }
        EditorAction::Handled
    }

    fn apply_vim_operator(&mut self, op: char, range: Range<usize>) {
        let start = range.start.min(self.text.len());
        let end = range.end.min(self.text.len());
        if start >= end {
            if op == 'c' {
                self.vim_mode = VimMode::Insert;
            }
            return;
        }
        let slice = self.text[start..end].to_string();
        self.yank_register = slice;
        match op {
            'y' => {
                self.anchor = None;
            }
            'd' => {
                self.push_undo();
                self.text.replace_range(start..end, "");
                self.cursor = start.min(self.text.len());
                self.anchor = None;
            }
            'c' => {
                self.push_undo();
                self.text.replace_range(start..end, "");
                self.cursor = start.min(self.text.len());
                self.anchor = None;
                self.vim_mode = VimMode::Insert;
            }
            _ => {}
        }
    }

    fn text_object_range(&self, obj: char, around: bool) -> Option<Range<usize>> {
        match obj {
            'w' | 'W' => {
                let word = run_at(&self.text, self.cursor, kind_of);
                let (mut s, mut e) = (word.start, word.end);
                if around {
                    while e < self.text.len() && self.text.as_bytes()[e] == b' ' {
                        e += 1;
                    }
                    if e == self.text.len() {
                        while s > 0 && self.text.as_bytes()[s - 1] == b' ' {
                            s -= 1;
                        }
                    }
                }
                Some(s..e)
            }
            '"' | '\'' | '`' => {
                let b = obj as u8;
                let left =
                    self.text[..=self.cursor.min(self.text.len().saturating_sub(1))].rfind(obj)?;
                let right_rel = self.text[left + 1..].find(obj)?;
                let right = left + 1 + right_rel;
                let _ = b;
                if around {
                    Some(left..right + 1)
                } else {
                    Some((left + 1)..right)
                }
            }
            '(' | ')' | '[' | ']' | '{' | '}' => {
                let (open, close) = match obj {
                    '(' | ')' => ('(', ')'),
                    '[' | ']' => ('[', ']'),
                    _ => ('{', '}'),
                };
                let left =
                    self.text[..=self.cursor.min(self.text.len().saturating_sub(1))].rfind(open)?;
                let right_rel = self.text[left + 1..].find(close)?;
                let right = left + 1 + right_rel;
                if around {
                    Some(left..right + 1)
                } else {
                    Some((left + 1)..right)
                }
            }
            _ => None,
        }
    }

    fn move_to(&mut self, pos: usize, extend: bool) {
        let pos = self.clamp_boundary(pos);
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = pos;
        // A click that wobbles, or a drag back to where it started.
        if self.anchor == Some(pos) {
            self.anchor = None;
        }
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(self.snapshot());
        if self.undo_stack.len() > 200 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.typing_at = None;
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
        }
    }

    fn restore(&mut self, snap: Snapshot) {
        self.text = snap.text;
        self.cursor = snap.cursor.min(self.text.len());
        self.anchor = snap.anchor.map(|a| a.min(self.text.len()));
        self.typing_at = None;
    }

    fn clamp_boundary(&self, mut pos: usize) -> usize {
        pos = pos.min(self.text.len());
        while pos > 0 && !self.text.is_char_boundary(pos) {
            pos -= 1;
        }
        pos
    }

    fn prev_grapheme(&self, pos: usize) -> usize {
        let slice = &self.text[..pos];
        slice
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_grapheme(&self, pos: usize) -> usize {
        if pos >= self.text.len() {
            return self.text.len();
        }
        let slice = &self.text[pos..];
        slice
            .grapheme_indices(true)
            .nth(1)
            .map_or(self.text.len(), |(i, _)| pos + i)
    }

    fn line_start_byte(&self, pos: usize) -> usize {
        self.text[..pos].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end_byte(&self, pos: usize) -> usize {
        self.text[pos..]
            .find('\n')
            .map_or(self.text.len(), |rel| pos + rel)
    }

    fn prev_word_boundary(&self, pos: usize) -> usize {
        let bytes = &self.text[..pos];
        let mut idx = pos;
        let mut chars = bytes.char_indices().rev().peekable();
        while let Some(&(i, ch)) = chars.peek() {
            if ch.is_whitespace() {
                idx = i;
                chars.next();
            } else {
                break;
            }
        }
        let first_is_word = chars.peek().is_some_and(|&(_, ch)| is_word_char(ch));
        while let Some(&(i, ch)) = chars.peek() {
            if !ch.is_whitespace() && is_word_char(ch) == first_is_word {
                idx = i;
                chars.next();
            } else {
                break;
            }
        }
        idx
    }

    fn next_word_boundary(&self, pos: usize) -> usize {
        if pos >= self.text.len() {
            return self.text.len();
        }
        let slice = &self.text[pos..];
        let mut chars = slice.char_indices().peekable();
        let first_is_ws = chars.peek().is_some_and(|&(_, c)| c.is_whitespace());
        if !first_is_ws {
            let first_is_word = chars.peek().is_some_and(|&(_, c)| is_word_char(c));
            while let Some(&(_, c)) = chars.peek() {
                if !c.is_whitespace() && is_word_char(c) == first_is_word {
                    chars.next();
                } else {
                    break;
                }
            }
        }
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        chars.peek().map_or(self.text.len(), |&(rel, _)| pos + rel)
    }

    fn next_word_end(&self, pos: usize) -> usize {
        if pos >= self.text.len() {
            return self.text.len();
        }
        let start = self.next_grapheme(pos);
        let slice = &self.text[start..];
        let mut chars = slice.char_indices().peekable();
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        let mut last = start;
        let is_w = chars.peek().is_some_and(|&(_, c)| is_word_char(c));
        while let Some(&(rel, c)) = chars.peek() {
            if !c.is_whitespace() && is_word_char(c) == is_w {
                last = start + rel;
                chars.next();
            } else {
                break;
            }
        }
        last
    }
}

/// The characters of a word are of one kind, and so are those between two words.
fn kind_of(ch: char) -> (bool, bool) {
    (ch.is_whitespace(), is_word_char(ch))
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '-'
}
