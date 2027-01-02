//! The completion list above the input line.
//!
//! Tab fills in the first candidate, Tab again the next one, and Space keeps the one that is shown.
//! The highlighted candidate is always the one that stands in the line, so Enter runs exactly what
//! can be read there.

use std::ops::Range;
use std::sync::Arc;

use term_completer::{
    CompletionEnv, CompletionItem, CompletionKind, CompletionResult, Dialect, clause_of_new_word,
};
use term_core::{CommandRisk, classify_command, classify_powershell};
use term_editor::InputEditor;

use crate::popover::ListWindow;

/// The input line at some moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Line {
    text: String,
    cursor: usize,
}

impl Line {
    fn of(editor: &InputEditor) -> Self {
        Self {
            text: editor.text().to_string(),
            cursor: editor.cursor(),
        }
    }

    fn is(&self, editor: &InputEditor) -> bool {
        self.cursor == editor.cursor() && self.text == editor.text()
    }
}

/// What typing `text` into the command in `editor` stands for. Input methods for Chinese type `～` where
/// `~` is meant. It looks the same, but a shell does not know it for the home folder. In names and in
/// quotes it stays, and in a command that destroys something: that has to hit nothing but what was typed.
pub fn half_width<'a>(text: &'a str, editor: &InputEditor, dialect: Dialect) -> &'a str {
    let line = editor.text();
    let cursor = editor.cursor();
    let place = editor.selection_range().unwrap_or(cursor..cursor);
    let means_home = text == "～"
        && clause_of_new_word(&line[..place.start], dialect).is_some_and(|clause| {
            let command = format!("{clause}~{}", &line[place.end..]);
            let found = match dialect {
                Dialect::PowerShell => classify_powershell(&command),
                _ => classify_command(&command),
            };
            found.risk != CommandRisk::HighRisk
        });
    if means_home { "~" } else { text }
}

/// Which way Tab goes through the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Next,
    Prev,
}

/// What is left to do for the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Then {
    /// Only show the new state.
    Redraw,
    /// The line says something new: look for candidates and a suggestion again.
    Refresh,
}

/// Candidates for the word at the cursor, and which of them is being tried out in the line.
#[derive(Default)]
pub struct CompletionMenu {
    items: Vec<CompletionItem>,
    /// Bytes of `line` that a candidate takes the place of.
    range: Range<usize>,
    guess: bool,
    last_word: bool,
    /// There could be more `items`, but nobody has asked for them so far.
    is_partial: bool,
    /// The line that `items` were made for. `None` as long as nothing has been looked up.
    line: Option<Line>,
    /// The line as the menu last saw or left it.
    seen: Line,
    /// Number of the latest request, and whether its answer is still to come.
    request: u64,
    pending: bool,
    open: bool,
    /// The candidate that stands in the line right now.
    filled: Option<usize>,
    window: ListWindow,
    /// Tab was pressed before the candidates had arrived.
    wanted: Option<Step>,
    /// The line right after a word was completed including the space that follows it. One more space,
    /// typed out of habit, is dropped then.
    finished: Option<Line>,
}

impl CompletionMenu {
    pub fn is_open(&self) -> bool {
        self.open && !self.items.is_empty()
    }

    /// Whether candidates are being waited for, even if nothing has been typed.
    pub fn is_wanted(&self) -> bool {
        self.open || self.wanted.is_some()
    }

    /// Where to look for candidates. Typing alone is no reason to run something on a host that keeps
    /// a record of it.
    pub fn look_up_in(&self, env: Arc<dyn CompletionEnv>) -> Arc<dyn CompletionEnv> {
        let quiet = (!self.is_wanted()).then(|| env.quiet()).flatten();
        quiet.unwrap_or(env)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn is_current(&self, editor: &InputEditor) -> bool {
        self.line.as_ref().is_some_and(|line| line.is(editor))
    }

    /// The line with candidate `idx` in it.
    fn preview(&self, idx: usize) -> (String, usize) {
        let text = self.line.as_ref().map_or("", |line| line.text.as_str());
        self.items[idx].applied_to(text, &self.range)
    }

    pub fn items(&self) -> &[CompletionItem] {
        &self.items
    }

    /// The candidate that stands in the line.
    pub fn filled(&self) -> Option<usize> {
        self.filled
    }

    pub fn filled_item(&self) -> Option<&CompletionItem> {
        self.items.get(self.filled?)
    }

    /// The bytes in the line that the candidate on trial takes up. It ends at the cursor.
    pub fn filled_range(&self, cursor: usize) -> Option<Range<usize>> {
        let item = self.filled_item()?;
        let start = cursor.checked_sub(item.insert_text.len())?;
        Some(start..cursor)
    }

    pub fn visible_rows(&self) -> Range<usize> {
        self.window.rows(self.items.len())
    }

    /// Where in the line the word starts that is being completed.
    pub fn word_start(&self) -> usize {
        self.range.start
    }

    /// Move the visible part by `rows`. Returns whether anything moved.
    pub fn scroll(&mut self, rows: f32) -> bool {
        self.window.scroll(rows, self.items.len())
    }

    /// Forget everything, for example because the line was run.
    pub fn close(&mut self) {
        *self = Self {
            request: self.request + 1,
            ..Self::default()
        };
    }

    /// Put the list away and leave the line as it is.
    pub fn hide(&mut self) {
        self.open = false;
        self.filled = None;
        self.wanted = None;
    }

    /// The line changed or the cursor moved. Returns the number that has to come back with the new
    /// candidates. The list stays open while a word is being narrowed down.
    pub fn ask(&mut self, editor: &InputEditor) -> u64 {
        let typed_on = editor.text() != self.seen.text;
        let moved = !typed_on && editor.cursor() != self.seen.cursor;
        let done = self.filled_item().is_some_and(|item| !item.is_dir());
        if moved || done {
            self.open = false;
        }
        if typed_on || moved {
            self.wanted = None;
        }
        self.filled = None;
        self.seen = Line::of(editor);
        self.request += 1;
        self.pending = true;
        self.request
    }

    /// True when `request` still matches the latest request and the current editor state.
    pub fn is_waiting_for(&self, request: u64, editor: &InputEditor) -> bool {
        request == self.request && self.seen.is(editor)
    }

    /// Take over the candidates that belong to request number `request`.
    pub fn receive(
        &mut self,
        request: u64,
        result: CompletionResult,
        editor: &mut InputEditor,
    ) -> Option<Then> {
        if !self.is_waiting_for(request, editor) {
            return None;
        }
        self.pending = false;
        self.line = Some(self.seen.clone());
        self.range = result.replace_range;
        self.guess = result.guess;
        self.last_word = result.last_word;
        self.is_partial = result.is_partial;
        self.items = result.items;
        self.window = ListWindow::default();
        self.open &= !self.items.is_empty();
        let suggestion_matches_candidate =
            editor.autosuggestion.as_deref().is_some_and(|suggested| {
                (0..self.items.len()).any(|idx| {
                    let item = &self.items[idx];
                    !item.replaces_whole_line
                        && suggested
                            .strip_prefix(self.preview(idx).0.as_str())
                            .is_some_and(|rest| {
                                item.is_dir() || rest.is_empty() || rest.starts_with(' ')
                            })
                })
            });
        // Whenever a path-taking command (e.g. `cat`, `cd`, `vim`) or path token (`~/.ssh/`, `/etc/`,
        // `./...`, or relative filename) has had its target directory genuinely listed, reject any
        // history autosuggestion whose child entry does not exist in that directory right now —
        // even when 0 files matched the typed prefix!
        let stale_path_suggestion = result.expects_path
            && !self.is_partial
            && result.path_dir_listed
            && self.items.len() < 200
            && !suggestion_matches_candidate
            && is_refuted_path_suggestion(
                editor.text(),
                &self.range,
                editor.autosuggestion.as_deref(),
            );
        if editor.autosuggestion.is_none() || stale_path_suggestion {
            editor.autosuggestion = result.inline_preview;
        } else {
            self.prefer_suggested(editor);
        }
        Some(match self.wanted.take() {
            Some(step) => self.step(step, editor),
            None => Then::Redraw,
        })
    }

    /// The word that the grey suggestion goes on with is the most likely one: offer it first, so that
    /// Tab gives what can already be read there.
    fn prefer_suggested(&mut self, editor: &InputEditor) {
        let Some(suggested) = editor.autosuggestion.as_deref() else {
            return;
        };
        let found = (0..self.items.len()).find(|&idx| {
            let item = &self.items[idx];
            !item.replaces_whole_line
                && suggested
                    .strip_prefix(self.preview(idx).0.as_str())
                    .is_some_and(|rest| item.is_dir() || rest.is_empty() || rest.starts_with(' '))
        });
        if let Some(idx) = found {
            self.items[..=idx].rotate_right(1);
        }
    }

    /// Tab: fill in the first candidate, or the one after the current one.
    pub fn step(&mut self, step: Step, editor: &mut InputEditor) -> Then {
        let count = self.items.len();
        if let Some(current) = self.filled {
            let next = match step {
                Step::Next => (current + 1) % count,
                Step::Prev => (current + count - 1) % count,
            };
            self.show(next, editor);
            return Then::Redraw;
        }
        if self.pending || !self.is_current(editor) || self.is_partial {
            // Goes on by itself in `receive`.
            let asked = self.pending && self.seen.is(editor);
            self.wanted = Some(step);
            return if asked { Then::Redraw } else { Then::Refresh };
        }
        // Without anything that really fits, what is suggested in grey is the better answer.
        if (count == 0 || self.guess) && !self.open && editor.accept_autosuggestion() {
            return Then::Refresh;
        }
        match (count, step) {
            (0, _) => {
                self.open = false;
                Then::Redraw
            }
            _ if self.guess && !self.open => {
                self.open = true;
                Then::Redraw
            }
            (1, _) => {
                editor.checkpoint();
                self.show(0, editor);
                if self.enter_dir() {
                    if self.last_word {
                        self.finished = Some(self.seen.clone());
                    }
                } else {
                    self.keep(editor);
                    self.finished = Some(self.seen.clone());
                }
                Then::Refresh
            }
            (_, Step::Next) => {
                editor.checkpoint();
                self.show(0, editor);
                Then::Redraw
            }
            (_, Step::Prev) => {
                editor.checkpoint();
                self.show(count - 1, editor);
                Then::Redraw
            }
        }
    }

    fn show(&mut self, idx: usize, editor: &mut InputEditor) {
        let (text, cursor) = self.preview(idx);
        editor.try_out(text, cursor);
        self.seen = Line::of(editor);
        self.filled = Some(idx);
        self.open = true;
        self.window.reveal(idx);
    }

    /// Typed text goes into the line, unless it does something to the list.
    pub fn type_text(&mut self, text: &str, editor: &mut InputEditor, dialect: Dialect) -> Then {
        let is_file = |item: &CompletionItem| {
            matches!(item.kind, CompletionKind::Directory | CompletionKind::File)
        };
        let can_be_name = self
            .items
            .iter()
            .any(|item| is_file(item) && item.label.starts_with('～'));
        let text = if can_be_name {
            text
        } else {
            half_width(text, editor, dialect)
        };
        self.type_over(text, editor, dialect).unwrap_or_else(|| {
            editor.insert_str(text);
            Then::Refresh
        })
    }

    /// Gives the menu the first say about typed text. `None` when it is ordinary input.
    fn type_over(
        &mut self,
        text: &str,
        editor: &mut InputEditor,
        dialect: Dialect,
    ) -> Option<Then> {
        let mut slashes = dialect.separators().iter();
        let finished = self.finished.take().is_some_and(|line| line.is(editor));
        match text {
            " " if self.filled.is_some() => {
                self.keep(editor);
                Some(Then::Refresh)
            }
            " " if finished => {
                self.open = false;
                Some(Then::Redraw)
            }
            " " => {
                self.hide();
                None
            }
            _ if slashes.any(|slash| text == slash.to_string()) && self.enter_dir() => {
                Some(Then::Refresh)
            }
            _ => None,
        }
    }

    /// Space: keep the candidate that stands in the line and go on with the next word.
    fn keep(&mut self, editor: &mut InputEditor) {
        let whole = self
            .filled_item()
            .is_none_or(|item| item.replaces_whole_line || (item.is_dir() && self.last_word));
        if !whole {
            let (mut text, cursor) = (editor.text().to_string(), editor.cursor());
            if !text[cursor..].starts_with(' ') {
                text.insert(cursor, ' ');
            }
            editor.try_out(text, cursor + 1);
        }
        self.hide();
        self.seen = Line::of(editor);
    }

    /// Keep the directory that stands in the line and list what is in it.
    pub fn enter_dir(&mut self) -> bool {
        if !self.filled_item().is_some_and(CompletionItem::is_dir) {
            return false;
        }
        self.filled = None;
        self.open = true;
        true
    }

    /// Escape: put back what had been typed.
    pub fn cancel(&mut self, editor: &mut InputEditor) -> Then {
        let undo = self.filled.is_some();
        self.hide();
        if !undo {
            return Then::Redraw;
        }
        editor.roll_back();
        self.seen = Line::of(editor);
        Then::Refresh
    }

    /// A click on a row.
    pub fn pick(&mut self, idx: usize, editor: &mut InputEditor) -> Then {
        if self.filled.is_none() {
            if idx >= self.items.len() || !self.is_current(editor) {
                return Then::Redraw;
            }
            editor.checkpoint();
        }
        self.show(idx, editor);
        if !self.enter_dir() {
            self.keep(editor);
        }
        Then::Refresh
    }

    /// The small arrow next to the line: show the list without choosing anything.
    pub fn toggle(&mut self, editor: &InputEditor) -> Then {
        if self.is_open() {
            self.hide();
            return Then::Redraw;
        }
        self.open = true;
        if self.is_current(editor) && !self.is_partial {
            Then::Redraw
        } else {
            Then::Refresh
        }
    }
}

/// True when `suggested` proposes a path child inside the directory already listed for `typed_line[range]`,
/// so its absence from the completion items proves that the file/directory does not exist right now.
fn is_refuted_path_suggestion(
    typed_line: &str,
    range: &Range<usize>,
    suggested: Option<&str>,
) -> bool {
    let Some(suggested) = suggested else {
        return false;
    };
    let typed_tok = typed_line.get(range.clone()).unwrap_or("");
    let suggested_tok = suggested
        .get(range.start..)
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("");
    if suggested_tok.is_empty() || suggested_tok.starts_with(['-', '$', '\'', '"']) {
        return false;
    }
    let (typed_dir_prefix, typed_partial) = match typed_tok.rfind(['/', '\\']) {
        Some(slash_idx) => (&typed_tok[..=slash_idx], &typed_tok[slash_idx + 1..]),
        None => ("", typed_tok),
    };
    let child = if !typed_dir_prefix.is_empty() {
        let Some(rest) = suggested_tok.strip_prefix(typed_dir_prefix) else {
            return false;
        };
        rest.split(['/', '\\']).next().unwrap_or("")
    } else if typed_tok == "~" {
        let Some(rest) = suggested_tok
            .strip_prefix("~/")
            .or_else(|| suggested_tok.strip_prefix("~\\"))
        else {
            return false;
        };
        rest.split(['/', '\\']).next().unwrap_or("")
    } else {
        if suggested_tok.starts_with(['/', '\\', '~'])
            || suggested_tok.as_bytes().get(1).is_some_and(|&b| b == b':')
        {
            return false;
        }
        suggested_tok.split(['/', '\\']).next().unwrap_or("")
    };
    !child.is_empty()
        && child != "."
        && child != ".."
        && (!child.starts_with('.') || typed_partial.starts_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use term_completer::{CompletionEngine, DirEntryInfo, HistoryStore};

    /// A place with a few directories. What is run there gets noted down.
    #[derive(Clone, Default)]
    struct Disk {
        ran: Arc<Mutex<Vec<String>>>,
        is_recorded: bool,
        is_quiet: bool,
        left_out: Arc<Mutex<bool>>,
        /// There is a folder called `～` as well.
        has_wide_tilde: bool,
        /// With another one than usual, this is the drive `C:` of a computer with Windows.
        dialect: Dialect,
    }

    #[async_trait]
    impl CompletionEnv for Disk {
        async fn list_dir(&self, dir: &str) -> anyhow::Result<Vec<DirEntryInfo>> {
            let entry = |name: &str| DirEntryInfo {
                name: name.trim_end_matches('/').into(),
                is_dir: name.ends_with('/'),
            };
            let dir = dir.trim_start_matches("C:").replace('\\', "/");
            Ok(match dir.trim_end_matches(['/', '.']) {
                "/h" => ["Pictures/", "Projects/"].map(entry).to_vec(),
                "/h/.ssh" => vec![entry("authorized_keys")],
                "/w" if self.has_wide_tilde => vec![entry("～/"), entry("main.rs")],
                "/w/～" => vec![entry("old/")],
                "/w" => [
                    "Desktop/",
                    "Documents/",
                    "Downloads/",
                    "main.rs",
                    "notes.md",
                ]
                .map(entry)
                .to_vec(),
                "/w/Documents" => ["work/", "old/"].map(entry).to_vec(),
                "/w/many" => (0..30).map(|i| entry(&format!("log{i:02}"))).collect(),
                _ => vec![],
            })
        }
        async fn run_generator(&self, command: &str, _: &str) -> anyhow::Result<Vec<String>> {
            *self.left_out.lock() |= self.is_quiet;
            anyhow::ensure!(!self.is_quiet, "left out");
            self.ran.lock().push(command.to_string());
            Ok(match command.contains("branch") {
                true => ["main", "maintenance", "release"]
                    .map(str::to_string)
                    .to_vec(),
                false => vec![],
            })
        }
        async fn list_path_executables(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec![])
        }
        fn quiet(&self) -> Option<Arc<dyn CompletionEnv>> {
            let quiet = Self {
                is_quiet: true,
                left_out: Arc::default(),
                ..self.clone()
            };
            self.is_recorded
                .then(|| Arc::new(quiet) as Arc<dyn CompletionEnv>)
        }
        fn left_out(&self) -> bool {
            *self.left_out.lock()
        }
        fn ssh_hosts(&self) -> Vec<(String, String)> {
            vec![]
        }
        fn home_dir(&self) -> String {
            self.path("/h")
        }
        fn dialect(&self) -> Dialect {
            self.dialect
        }
    }

    impl Disk {
        fn path(&self, path: &str) -> String {
            match self.dialect {
                Dialect::Posix => path.to_string(),
                _ => format!("C:{}", path.replace('/', "\\")),
            }
        }
    }

    /// An input line with its menu, driven by key names the way the workspace does it.
    struct Prompt {
        editor: InputEditor,
        menu: CompletionMenu,
        engine: CompletionEngine,
        history: Arc<HistoryStore>,
        rt: tokio::runtime::Runtime,
        /// Hold back the candidates, as a slow connection would.
        slow: bool,
        disk: Disk,
        asked: Vec<(u64, String, usize, Arc<dyn CompletionEnv>)>,
    }

    impl Prompt {
        fn new() -> Self {
            Self {
                editor: InputEditor::new(),
                menu: CompletionMenu::default(),
                engine: CompletionEngine::new(),
                history: Arc::new(HistoryStore::open_in_memory().unwrap()),
                rt: tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
                slow: false,
                disk: Disk::default(),
                asked: Vec::new(),
            }
        }

        fn refresh(&mut self) {
            self.editor.autosuggestion =
                self.history
                    .autosuggest(self.editor.text(), &self.disk.path("/w"), "local");
            let id = self.menu.ask(&self.editor);
            let env = self.menu.look_up_in(Arc::new(self.disk.clone()));
            let (text, cursor) = (self.editor.text().to_string(), self.editor.cursor());
            self.asked.push((id, text, cursor, env));
            if !self.slow {
                self.arrive();
            }
        }

        fn arrive(&mut self) {
            for (id, text, cursor, env) in std::mem::take(&mut self.asked) {
                let result = self.rt.block_on(self.engine.complete_with_history(
                    &text,
                    cursor,
                    &self.disk.path("/w"),
                    "local",
                    Some(&self.history),
                    &env,
                ));
                if self.menu.receive(id, result, &mut self.editor) == Some(Then::Refresh) {
                    self.refresh();
                }
            }
        }

        /// Keys separated by spaces; anything that is not the name of a key is typed.
        fn keys(&mut self, keys: &str) -> &mut Self {
            for key in keys.split(' ') {
                let then = match key {
                    "tab" | "down" => self.menu.step(Step::Next, &mut self.editor),
                    "shift-tab" | "up" => self.menu.step(Step::Prev, &mut self.editor),
                    "esc" => self.menu.cancel(&mut self.editor),
                    "left" => {
                        self.editor.move_left(false);
                        Then::Refresh
                    }
                    "right" => {
                        assert!(self.menu.enter_dir());
                        Then::Refresh
                    }
                    "backspace" => {
                        self.editor.backspace();
                        Then::Refresh
                    }
                    "undo" => {
                        self.editor.undo();
                        Then::Refresh
                    }
                    typed => {
                        let typed = if typed == "space" { " " } else { typed };
                        for ch in typed.chars() {
                            let (text, dialect) = (ch.to_string(), self.disk.dialect);
                            let then = self.menu.type_text(&text, &mut self.editor, dialect);
                            if then == Then::Refresh {
                                self.refresh();
                            }
                        }
                        Then::Redraw
                    }
                };
                if then == Then::Refresh {
                    self.refresh();
                }
            }
            self
        }

        /// The line with `|` for the cursor, and whether the list is open.
        fn state(&self) -> (String, bool) {
            let mut text = self.editor.text().to_string();
            text.insert(self.editor.cursor(), '|');
            (text, self.menu.is_open())
        }
    }

    #[track_caller]
    fn check(keys: &str, line: &str, open: bool) {
        assert_eq!(
            Prompt::new().keys(keys).state(),
            (line.to_string(), open),
            "after {keys}"
        );
    }

    #[test]
    fn the_tilde_of_a_chinese_input_method_is_home() {
        check("cd space ～", "cd ~|", false);
        check("cd space ～ / tab", "cd ~/Pictures/|", true);
        check("cat space a space ～ / P r o", "cat a ~/Pro|", false);
        // What deletes something is left as it was typed. With Tab it says what it will be about.
        check("rm space -r space ～ /", "rm -r ～/|", false);
        check("rm space -r space ～ / tab", "rm -r ~/Pictures/|", true);

        // Something here is called that.
        let named = |keys: &str| {
            let mut prompt = Prompt::new();
            prompt.disk.has_wide_tilde = true;
            prompt.keys(keys).state()
        };
        assert_eq!(named("cd space ～"), ("cd ～|".into(), false));
        assert_eq!(named("cd space ～ tab"), ("cd ～/|".into(), true));
        assert_eq!(named("mv space ～ / tab"), ("mv ～/old/|".into(), false));
    }

    #[test]
    fn folders_open_with_the_slash_of_the_shell() {
        let keys = |keys: &str, dialect| {
            let mut prompt = Prompt::new();
            prompt.disk.dialect = dialect;
            prompt.keys(keys).state()
        };
        let powershell = |typed| keys(typed, Dialect::PowerShell);
        assert_eq!(powershell("cd space tab"), (r"cd Desktop\|".into(), true));
        assert_eq!(
            powershell("cd space tab tab \\ w"),
            (r"cd Documents\w|".into(), true)
        );
        assert_eq!(
            powershell("cd space tab tab / tab"),
            (r"cd Documents\old\|".into(), true)
        );
        assert_eq!(
            powershell("cd space .\\De tab"),
            (r"cd .\Desktop\|".into(), false)
        );
        assert_eq!(
            powershell("cd space C:\\w\\Do tab"),
            (r"cd C:\w\Documents\|".into(), true)
        );
        assert_eq!(
            powershell("cd space ～ \\ tab"),
            (r"cd ~\Pictures\|".into(), true)
        );
        // Git Bash has the same folders, and takes a `\` for something else.
        let bash = |typed| keys(typed, Dialect::Posix);
        assert_eq!(
            bash("cd space tab tab / tab"),
            ("cd Documents/old/|".into(), true)
        );
        assert_eq!(bash("cd space tab \\"), (r"cd Desktop/\|".into(), false));
    }

    #[test]
    fn only_a_tilde_that_can_be_home_is_changed() {
        let typed = |line: &str| {
            let (before, after) = line.split_once('～').unwrap();
            let mut editor = InputEditor::new();
            editor.try_out(format!("{before}{after}"), before.len());
            half_width("～", &editor, Dialect::Posix) == "~"
        };
        for line in [
            "～",
            "cd ～",
            "ls -la ～/Downloads",
            "cd /tmp && ls ～",
            "vim ～/.zshrc",
            "DIR=～/a make",
            "scp a.txt host:～/b",
            "echo a >～/b.log",
            "find ～ -name '*.log'",
            "rm -r build; cd ～",
        ] {
            assert!(typed(line), "{line}");
        }
        for line in [
            "你好～",
            "cat a～b",
            "git commit -m \"完成 ～",
            "echo '～'",
            r"cat \～",
            "rm -rf ～",
            "sudo rm -r ～/a",
            "find ～ -delete",
            "rsync -a --delete a/ ～/b",
        ] {
            assert!(!typed(line), "{line}");
        }
        for (line, is_changed) in [
            (r"cd ～\Desktop", true),
            ("Get-ChildItem ～", true),
            ("Remove-Item ～", false),
            ("ri -Recurse ～/a", false),
            ("echo `～", false),
        ] {
            let (before, after) = line.split_once('～').unwrap();
            let mut editor = InputEditor::new();
            editor.try_out(format!("{before}{after}"), before.len());
            let typed = half_width("～", &editor, Dialect::PowerShell);
            assert_eq!(typed == "~", is_changed, "{line}");
        }
        // Anything else is what it is, and what is selected makes room first.
        let mut editor = InputEditor::new();
        editor.try_out("cd 。", "cd 。".len());
        let posix = Dialect::Posix;
        assert_eq!(half_width("。", &editor, posix), "。");
        assert_eq!(half_width("～", &editor, posix), "～");
        editor.move_left(true);
        assert_eq!(half_width("～", &editor, posix), "~");
    }

    #[test]
    fn nothing_is_run_where_it_is_recorded_until_tab_is_pressed() {
        let mut prompt = Prompt::new();
        prompt.disk.is_recorded = true;
        let ran = Arc::clone(&prompt.disk.ran);

        prompt.keys("git space checkout space m");
        assert!(ran.lock().is_empty(), "{:?}", ran.lock());
        assert_eq!(prompt.state(), ("git checkout m|".into(), false));

        prompt.keys("tab");
        assert_eq!(prompt.state(), ("git checkout main|".into(), true));
        assert_eq!(ran.lock().len(), 1);
        prompt.keys("tab");
        assert_eq!(prompt.state(), ("git checkout maintenance|".into(), true));
        assert_eq!(ran.lock().len(), 1);

        // The next word is typed without anything being run again.
        prompt.keys("space - f");
        assert_eq!(ran.lock().len(), 1, "{:?}", ran.lock());

        // Everywhere else the candidates are there before anyone asks.
        let mut prompt = Prompt::new();
        prompt.keys("git space checkout space m");
        assert!(!prompt.disk.ran.lock().is_empty());
        assert!(!prompt.menu.is_empty());
    }

    #[test]
    fn tab_completes_tab_again_switches_and_space_selects() {
        check("cat space tab", "cat Desktop/|", true);
        check("cat space tab tab", "cat Documents/|", true);
        check("cat space tab tab tab tab", "cat main.rs|", true);
        // Round and round, in both directions.
        check("cat space tab tab tab tab tab tab", "cat -n|", true);
        check(
            "cat space tab tab tab tab tab tab tab",
            "cat Desktop/|",
            true,
        );
        check("cat space tab shift-tab", "cat -n|", true);
        check("cat space shift-tab shift-tab", "cat notes.md|", true);
        // Space keeps it and gets ready for the next word.
        check("cat space tab tab tab tab space", "cat main.rs |", false);
        check(
            "cp space tab tab space tab",
            "cp Documents/ Desktop/|",
            true,
        );
        // What is typed next simply goes on.
        check("cat space tab tab tab tab >x", "cat main.rs>x|", false);
    }

    #[test]
    fn a_single_candidate_is_completed_at_once() {
        check("cat space ma tab", "cat main.rs |", false);
        // The space that follows out of habit does not double it, the second one is meant.
        check("cat space ma tab space", "cat main.rs |", false);
        check("cat space ma tab space space", "cat main.rs  |", false);
        check("cat space ma tab x", "cat main.rs x|", false);
        // A directory shows what is in it.
        check("cat space Doc tab", "cat Documents/|", true);
        check("cat space Doc tab tab", "cat Documents/old/|", true);
        check("cp space Doc tab space", "cp Documents/ |", false);
        // Nothing to offer: nothing happens.
        check("cat space zzz tab", "cat zzz|", false);
    }

    #[test]
    fn directories_can_be_walked_down() {
        check("cd space tab tab space", "cd Documents/|", false);
        check("cd space tab tab space tab", "cd Documents/old/|", true);
        check("cd space tab tab /", "cd Documents/|", true);
        check(
            "cd space tab tab right tab tab",
            "cd Documents/work/|",
            true,
        );
        check("cd space tab tab / tab space", "cd Documents/old/|", false);
        // Typing after a directory narrows down what is in it.
        check("cd space tab tab w tab", "cd Documents/work/|", false);
        check("cd space Doc tab space", "cd Documents/|", false);
    }

    #[test]
    fn escape_and_undo_give_back_what_was_typed() {
        check("cat space D tab tab esc", "cat D|", false);
        check("cat space D tab tab esc tab", "cat Desktop/|", true);
        check("cat space D tab tab tab undo", "cat D|", true);
        check("cat space m tab undo", "cat m|", false);
        let mut p = Prompt::new();
        p.keys("cat space D tab tab space undo");
        assert_eq!(
            p.editor.text(),
            "cat D",
            "one step back, however often Tab was pressed"
        );
    }

    #[test]
    fn the_list_follows_what_is_typed_and_goes_away_with_the_word() {
        let mut p = Prompt::new();
        p.keys("cat space");
        assert!(!p.menu.is_open(), "typing alone never opens it");
        let then = p.menu.toggle(&p.editor);
        assert_eq!(
            (then, p.menu.is_open(), p.menu.filled()),
            (Then::Redraw, true, None)
        );
        p.keys("D");
        assert_eq!((p.menu.is_open(), p.menu.items().len()), (true, 3));
        p.keys("oc");
        assert_eq!((p.menu.is_open(), p.menu.items().len()), (true, 1));
        p.keys("backspace");
        assert_eq!((p.menu.is_open(), p.menu.items().len()), (true, 2));
        p.keys("left");
        assert!(!p.menu.is_open(), "the cursor left the word");

        check("cat space tab tab backspace", "cat Documents|", true);
        check("cat space tab tab tab tab backspace", "cat main.r|", false);
        check("cat space tab tab tab tab left", "cat main.r|s", false);
    }

    #[test]
    fn completes_in_the_middle_of_a_line() {
        let mut p = Prompt::new();
        p.keys("cp space n space /tmp left left left left left");
        assert_eq!(p.state().0, "cp n| /tmp");
        p.keys("tab");
        assert_eq!(p.state(), ("cp notes.md |/tmp".into(), false));
    }

    #[test]
    fn a_key_pressed_before_the_candidates_arrive_is_not_lost() {
        let mut p = Prompt::new();
        p.slow = true;
        p.keys("cat space D tab");
        assert_eq!(p.state(), ("cat D|".into(), false));
        p.arrive();
        assert_eq!(p.state(), ("cat Desktop/|".into(), true));

        // Typing on makes it void, and late answers for an earlier line are ignored.
        let mut p = Prompt::new();
        p.slow = true;
        p.keys("cat space D tab o");
        p.arrive();
        assert_eq!(p.state(), ("cat Do|".into(), false));
        assert_eq!(p.menu.items().len(), 2);
    }

    #[test]
    fn what_is_suggested_in_grey_comes_first() {
        let mut p = Prompt::new();
        p.history.record("cd Downloads/", "/w", "local", 0).unwrap();
        p.keys("cd space D tab");
        assert_eq!(p.state(), ("cd Downloads/|".into(), true));
        p.keys("tab");
        assert_eq!(p.state().0, "cd Desktop/|");
        p.keys("esc");
        assert_eq!(p.editor.ghost_suffix(), Some("ownloads/"));

        // Without any candidate, Tab takes the suggestion itself.
        let mut p = Prompt::new();
        p.history
            .record("echo deploy --all", "/w", "local", 0)
            .unwrap();
        p.keys("echo space depl tab");
        assert_eq!(p.state(), ("echo deploy --all|".into(), false));
        // The same when the letters are only scattered over a candidate, here "Desktop".
        p.keys("esc undo");
        assert_eq!(p.state().0, "echo depl|");
        p.keys("backspace tab");
        assert_eq!(p.state(), ("echo deploy --all|".into(), false));
    }

    #[test]
    fn a_vague_match_is_listed_before_it_is_filled_in() {
        check("cat space ntm tab", "cat ntm|", true);
        check("cat space ntm tab tab", "cat notes.md |", false);
    }

    #[test]
    fn on_an_empty_line_nothing_is_filled_in_unasked() {
        let mut p = Prompt::new();
        p.history.record("make test", "/w", "local", 0).unwrap();
        p.keys("tab");
        assert_eq!((p.state(), p.menu.filled()), (("|".into(), true), None));
        p.keys("tab");
        assert_eq!(p.state().0, "make test|");
        p.keys("space");
        assert_eq!(p.state(), ("make test|".into(), false));
    }

    #[test]
    fn the_candidate_in_the_line_is_always_visible() {
        let mut p = Prompt::new();
        p.keys("cat space many/ tab");
        for _ in 0..40 {
            assert!(p.menu.visible_rows().contains(&p.menu.filled().unwrap()));
            p.keys("tab");
        }
        assert!(p.menu.scroll(3.0));
        p.keys("tab");
        assert!(p.menu.visible_rows().contains(&p.menu.filled().unwrap()));
    }

    #[test]
    fn stale_history_filename_from_other_dir_does_not_override_real_file() {
        let mut p = Prompt::new();
        // `/w` has `notes.md` (NOT `notes.txt`), while history from `/other` had `cat notes.txt`.
        p.history
            .record("cat notes.txt", "/other", "local", 0)
            .unwrap();

        // Typing `cat not` must preview the REAL file `notes.md` in `/w`, not nonexistent `notes.txt`!
        p.keys("cat space not");
        assert_eq!(p.editor.autosuggestion.as_deref(), Some("cat notes.md"));
        p.keys("tab");
        assert_eq!(p.state(), ("cat notes.md |".into(), false));

        // Right after `cat `, do not suggest nonexistent `cat notes.txt` from `/other`.
        let mut p2 = Prompt::new();
        p2.history
            .record("cat notes.txt", "/other", "local", 0)
            .unwrap();
        p2.keys("cat space");
        assert_eq!(p2.editor.autosuggestion, None);

        // When the history file DOES exist in `/w` (`notes.md`), history still wins!
        let mut p3 = Prompt::new();
        p3.history
            .record("cat notes.md", "/other", "local", 0)
            .unwrap();
        p3.keys("cat space");
        assert_eq!(p3.editor.autosuggestion.as_deref(), Some("cat notes.md"));

        // Nonexistent `~/...` or `/...` paths (such as `cat ~/.ssh/id_ed25519.pub` when `~/.ssh/`
        // only has `authorized_keys`) must NEVER survive once `~/.ssh/` is listed — even when 0
        // candidates match `id`!
        let mut p4 = Prompt::new();
        p4.history
            .record("cat ~/.ssh/id_ed25519.pub", "/w", "local", 0)
            .unwrap();
        p4.keys("cat space ~/.ssh/");
        assert_eq!(p4.editor.autosuggestion, None);
        p4.keys("a");
        assert_eq!(
            p4.editor.autosuggestion.as_deref(),
            Some("cat ~/.ssh/authorized_keys")
        );
        p4.keys("backspace id");
        assert_eq!(p4.editor.autosuggestion, None);
        p4.keys("tab");
        assert_eq!(p4.state(), ("cat ~/.ssh/id|".into(), true));

        // Even when 0 candidates fuzzy-match in `~/.ssh/`, Tab must still not fill a nonexistent file!
        let mut p5 = Prompt::new();
        p5.history
            .record("cat ~/.ssh/zzz_missing.pub", "/w", "local", 0)
            .unwrap();
        p5.keys("cat space ~/.ssh/zz");
        assert_eq!(p5.editor.autosuggestion, None);
        p5.keys("tab");
        assert_eq!(p5.state(), ("cat ~/.ssh/zz|".into(), false));
    }

    #[test]
    fn a_click_selects() {
        let mut p = Prompt::new();
        p.keys("cat space tab");
        assert_eq!(p.menu.pick(3, &mut p.editor), Then::Refresh);
        p.refresh();
        assert_eq!(p.state(), ("cat main.rs |".into(), false));
        let mut p = Prompt::new();
        p.keys("cat space tab");
        assert_eq!(p.menu.pick(1, &mut p.editor), Then::Refresh);
        p.refresh();
        assert_eq!(p.state(), ("cat Documents/|".into(), true));
        assert_eq!(p.menu.filled(), None);
    }
}
