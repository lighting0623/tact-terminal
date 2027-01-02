use std::collections::VecDeque;
use std::time::Instant;

use vte::{Params, Parser, Perform};

use crate::block::{Block, BlockId};
use crate::cell::TermLine;
use crate::grid::TerminalGrid;
use crate::place_on_screen::PlaceOnScreen;
use crate::protocol::{HookSignal, MessageReader};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportMode {
    /// Warp-style structured block list + text editor input.
    Blocks,
    /// Classic streaming PTY (used before hooks activate or on non-POSIX remotes).
    Classic,
    /// Full-screen alternate screen app (vim, htop, less, tmux).
    AltScreen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalEvent {
    HookInitialized {
        shell: String,
        cwd: String,
        user: String,
        host: String,
        git_branch: Option<String>,
        is_remote: bool,
    },
    /// Fired when a nested SSH / subshell activates Warp hooks inside an active session.
    SubshellEntered {
        spawning_command: String,
        shell: String,
        cwd: String,
        user: String,
        host: String,
    },
    /// Fired when a nested SSH / subshell exits back to the outer local shell.
    SubshellExited {
        cwd: String,
        user: String,
        host: String,
    },
    CommandStarted {
        block_id: BlockId,
        command: String,
        cwd: String,
    },
    CommandFinished {
        block_id: BlockId,
        exit_code: i32,
        cwd: String,
        git_branch: Option<String>,
        duration_ms: u64,
    },
    CwdChanged {
        cwd: String,
        git_branch: Option<String>,
    },
    AltScreenChanged(bool),
    TitleChanged(String),
    /// This was typed while a command was running that did not read it. The shell had it in its line,
    /// from which it was taken.
    TypedAhead(String),
    /// Standard VT terminal reply bytes (e.g. CPR `\x1b[row;colR` for CSI 6n DSR, essential for Windows ConPTY!).
    WriteBack(Vec<u8>),
    Bell,
    OutputUpdated,
}

/// Core stateful terminal engine combining VTE parsing, Warp-style Block
/// lifecycle management, nested SSH/subshell Warpification, Classic fallback,
/// and Alt-Screen switching.
pub struct TerminalEngine {
    parser: Parser,
    state: EngineState,
}

struct EngineState {
    cols: usize,
    rows: usize,
    blocks: Vec<Block>,
    next_block_id: u64,
    active_block_idx: Option<usize>,
    classic_grid: TerminalGrid,
    alt_grid: TerminalGrid,
    prompt_sink: TerminalGrid,
    /// Only for a shell in a console of Windows.
    place_on_screen: Option<PlaceOnScreen>,
    /// The console of Windows passes on at once what is printed.
    console_passes_on: bool,
    message_reader: MessageReader,
    in_alt_screen: bool,
    hooked: bool,
    /// Optimistically start in `ViewportMode::Blocks` while an injected local shell hook
    /// (`zsh`/`bash`/`fish`/`pwsh`) is booting so new tabs never flash Classic mode.
    optimistic_blocks: bool,
    force_classic: bool,
    /// True if this engine belongs to a native SSH tab OR is currently inside a Warpified SSH/subshell.
    is_native_ssh: bool,
    in_remote_subshell: bool,
    shell_name: String,
    cwd: String,
    user: String,
    host: String,
    /// Who the first shell belongs to, and where it is. Others can run inside of it.
    logged_in: Option<(String, String)>,
    was_left: bool,
    git_branch: Option<String>,
    title: String,
    app_cursor_keys: bool,
    bracketed_paste: bool,
    /// Exact un-expanded command string submitted via our Warp editor (prevents Bash alias
    /// expansion such as `ls` -> `ls --color=auto` from leaking into the Block command header).
    submitted: VecDeque<String>,
    /// How many times the shell has been ready for a command.
    prompts: u64,
    /// What has been typed while commands were running, since the last line was finished.
    typed: String,
    pending_events: Vec<TerminalEvent>,
    dirty: bool,
}

impl TerminalEngine {
    pub fn new(cols: usize, rows: usize, default_host: impl Into<String>) -> Self {
        Self::new_with_remote(cols, rows, default_host, false)
    }

    pub fn new_with_remote(
        cols: usize,
        rows: usize,
        default_host: impl Into<String>,
        is_native_ssh: bool,
    ) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let state = EngineState {
            cols,
            rows,
            blocks: Vec::new(),
            next_block_id: 1,
            active_block_idx: None,
            classic_grid: TerminalGrid::new(cols, rows, 10_000),
            alt_grid: TerminalGrid::new(cols, rows, 0),
            prompt_sink: TerminalGrid::new(cols, rows, 0),
            place_on_screen: None,
            console_passes_on: false,
            message_reader: MessageReader::default(),
            in_alt_screen: false,
            hooked: false,
            optimistic_blocks: false,
            force_classic: false,
            is_native_ssh,
            in_remote_subshell: false,
            shell_name: String::new(),
            cwd: String::from("~"),
            user: String::new(),
            host: default_host.into(),
            logged_in: None,
            was_left: false,
            git_branch: None,
            title: String::new(),
            app_cursor_keys: false,
            bracketed_paste: false,
            submitted: VecDeque::new(),
            prompts: 0,
            typed: String::new(),
            pending_events: Vec::new(),
            dirty: false,
        };
        let mut engine = Self {
            parser: Parser::new(),
            state,
        };
        if is_native_ssh {
            // The SSH client types the request by itself, as soon as it sees a prompt.
            engine.expect_bootstrap_echo();
        }
        engine
    }

    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Vec<TerminalEvent> {
        self.state.dirty = false;
        self.parser.advance(&mut self.state, bytes);
        let is_complete = self.state.classic_grid.cursor_visible;
        self.state.settle_on_screen(is_complete);
        if self.state.dirty {
            self.state.pending_events.push(TerminalEvent::OutputUpdated);
        }
        self.take_back_typed();
        std::mem::take(&mut self.state.pending_events)
    }

    /// Whether a message has come since the last call that was a title of the window.
    pub fn take_title_read(&mut self) -> bool {
        std::mem::take(&mut self.state.message_reader.has_new_title)
    }

    /// Looks whether the shell, ready again, has found what the last command did not read.
    fn take_back_typed(&mut self) {
        /// Empties the line of a shell.
        const KILL_LINE: u8 = 0x15;
        let state = &mut self.state;
        let is_there = !state.typed.trim().is_empty()
            && state.active_block_idx.is_none()
            && state
                .prompt_sink
                .text_before_cursor()
                .ends_with(&state.typed);
        if is_there && self.viewport_mode() == ViewportMode::Blocks {
            let typed = std::mem::take(&mut self.state.typed);
            self.state.pending_events.extend([
                TerminalEvent::WriteBack(vec![KILL_LINE]),
                TerminalEvent::TypedAhead(typed),
            ]);
        }
    }

    /// To be told of everything that is typed, for [`TerminalEvent::TypedAhead`].
    pub fn note_typed(&mut self, bytes: &[u8]) {
        /// More than anybody types without seeing what becomes of it.
        const MAX_LEN: usize = 1000;
        if !self.is_command_running() {
            return;
        }
        let typed = &mut self.state.typed;
        for ch in String::from_utf8_lossy(bytes).chars() {
            match ch {
                // The line is finished, or dropped.
                '\r' | '\n' | '\x03' => typed.clear(),
                '\x7f' => _ = typed.pop(),
                _ if typed.len() < MAX_LEN => typed.push(ch),
                _ => {}
            }
        }
    }

    /// Whether the shell may still have something in its line, which would get in front of a command.
    pub fn forget_typed(&mut self) -> bool {
        !self.is_command_running() && !std::mem::take(&mut self.state.typed).is_empty()
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        self.state.cols = cols;
        self.state.rows = rows;
        self.state.classic_grid.resize(cols, rows);
        self.state.alt_grid.resize(cols, rows);
        self.state.prompt_sink.resize(cols, rows);
        if let Some(idx) = self.state.active_block_idx
            && let Some(block) = self.state.blocks.get_mut(idx)
            && let Some(grid) = block.live_grid()
        {
            grid.resize(cols, rows);
        }
    }

    pub fn viewport_mode(&self) -> ViewportMode {
        if self.state.in_alt_screen {
            ViewportMode::AltScreen
        } else if (self.state.hooked || self.state.optimistic_blocks) && !self.state.force_classic {
            ViewportMode::Blocks
        } else {
            ViewportMode::Classic
        }
    }

    pub fn is_hooked(&self) -> bool {
        self.state.hooked
    }

    pub fn is_remote_active(&self) -> bool {
        self.state.is_native_ssh || self.state.in_remote_subshell
    }

    /// Whether the shell in here has come to another computer than the one it began on.
    pub fn is_on_another_host(&self) -> bool {
        let short = |host: &str| host.split('.').next().unwrap_or(host).to_lowercase();
        let first = self.state.logged_in.as_ref();
        if self.state.is_native_ssh {
            self.state.hooked
                && !self.state.host.is_empty()
                && first.is_some_and(|(_, host)| {
                    !host.is_empty() && short(host) != short(&self.state.host)
                })
        } else {
            self.state.in_remote_subshell
                && first.is_none_or(|(_, host)| short(host) != short(&self.state.host))
        }
    }

    pub fn is_command_running(&self) -> bool {
        self.state.active_block_idx.is_some()
    }

    pub fn active_block(&self) -> Option<&Block> {
        self.state
            .active_block_idx
            .and_then(|idx| self.state.blocks.get(idx))
    }

    pub fn is_alt_screen(&self) -> bool {
        self.state.in_alt_screen
    }

    pub fn set_force_classic(&mut self, classic: bool) {
        self.state.force_classic = classic;
    }

    /// The shell runs in a console of Windows. That tells where on the whole screen something is, which
    /// is not where it is in a block.
    pub fn set_in_windows_console(&mut self) {
        self.state.place_on_screen = Some(PlaceOnScreen::default());
    }

    /// Whether what is printed only arrives here some time later, as most consoles of Windows tell what
    /// is on their screen every 16 ms or so. The messages of a program do not wait for that, and would
    /// come before the text that was there first.
    pub fn is_console_late(&self) -> bool {
        self.state.place_on_screen.is_some() && !self.state.console_passes_on
    }

    pub fn set_optimistic_blocks(&mut self, enabled: bool) {
        self.state.optimistic_blocks = enabled;
    }

    /// Record the exact raw command typed by the user in the editor before sending it to the PTY,
    /// so `preexec` displays `ls` instead of Bash's alias-expanded `ls --color=auto`.
    pub fn record_submitted_command(&mut self, cmd: impl Into<String>) {
        let s = cmd.into();
        if !s.trim().is_empty() {
            self.state.submitted.push_back(s);
            // Whatever never got to run (a syntax error, say) must not pile up.
            if self.state.submitted.len() > 32 {
                self.state.submitted.pop_front();
            }
        }
    }

    pub fn app_cursor_keys(&self) -> bool {
        self.state.app_cursor_keys
    }

    pub fn bracketed_paste(&self) -> bool {
        self.state.bracketed_paste
    }

    pub fn blocks(&self) -> &[Block] {
        &self.state.blocks
    }

    /// How many commands there have been, those included whose blocks were cleared.
    pub fn commands_so_far(&self) -> u64 {
        self.state.next_block_id - 1
    }

    /// How many times the shell has been ready for a command. When it is so again after one was sent,
    /// that one is over, whether it has been run or not.
    pub fn prompts_so_far(&self) -> u64 {
        self.state.prompts
    }

    pub fn blocks_mut(&mut self) -> &mut [Block] {
        &mut self.state.blocks
    }

    pub fn clear_blocks(&mut self) {
        if let Some(active_idx) = self.state.active_block_idx {
            let active = self.state.blocks.remove(active_idx);
            self.state.blocks.clear();
            self.state.blocks.push(active);
            self.state.active_block_idx = Some(0);
        } else {
            self.state.blocks.clear();
        }
        match &mut self.state.place_on_screen {
            // The console still has its screen, and goes on telling about that.
            Some(place) => {
                self.state.classic_grid.clear_above_cursor();
                place.forget_command();
            }
            None => self.state.classic_grid.reset(),
        }
    }

    pub fn toggle_block_collapsed(&mut self, id: BlockId) {
        if let Some(b) = self.state.blocks.iter_mut().find(|b| b.id == id) {
            b.collapsed = !b.collapsed;
        }
    }

    pub fn toggle_block_bookmark(&mut self, id: BlockId) {
        if let Some(b) = self.state.blocks.iter_mut().find(|b| b.id == id) {
            b.bookmarked = !b.bookmarked;
        }
    }

    /// Append a completed synthetic Warp Block (used when an MCP AI agent executes a remote command
    /// via out-of-band SSH exec, so users can live-inspect every AI action in Warp Block form!).
    pub fn push_synthetic_block(
        &mut self,
        command: String,
        cwd: String,
        output: &str,
        exit_code: i32,
        duration_ms: u64,
    ) -> BlockId {
        let id = BlockId(self.state.next_block_id);
        self.state.next_block_id += 1;

        let mut block = Block::new(
            id,
            command,
            if cwd.is_empty() {
                self.state.cwd.clone()
            } else {
                cwd
            },
            self.state.user.clone(),
            self.state.host.clone(),
            self.state.git_branch.clone(),
            self.state.is_native_ssh || self.state.in_remote_subshell,
            self.state.cols,
            self.state.rows,
        );
        // Feed output through a clean VTE parser into the block grid so ANSI colors render faithfully.
        let mut p = Parser::new();
        if let Some(grid) = block.live_grid() {
            let mut sink = SyntheticGridSink(grid);
            for &byte in output.as_bytes() {
                if byte == b'\n' {
                    p.advance(&mut sink, b"\r\n");
                } else {
                    p.advance(&mut sink, &[byte]);
                }
            }
        }
        let _ = block.finish(exit_code);
        block.status = crate::block::BlockStatus::Completed {
            exit_code,
            duration_ms,
        };
        self.state.hooked = true;
        // What is still running stays the last one.
        let place = self
            .state
            .active_block_idx
            .unwrap_or(self.state.blocks.len());
        self.state.blocks.insert(place, block);
        self.state.active_block_idx = self.state.active_block_idx.map(|at| at + 1);
        id
    }

    pub fn cwd(&self) -> &str {
        &self.state.cwd
    }

    /// Where the first shell is. `None` if it has never said so, or if another one runs inside of it.
    pub fn cwd_of_first_shell(&self) -> Option<&str> {
        let (user, host) = self.state.logged_in.as_ref()?;
        let is_first = (user, host) == (&self.state.user, &self.state.host);
        is_first.then_some(self.cwd())
    }

    pub fn set_cwd(&mut self, cwd: String) {
        self.state.cwd = cwd;
    }

    pub fn user(&self) -> &str {
        &self.state.user
    }

    pub fn host(&self) -> &str {
        &self.state.host
    }

    pub fn git_branch(&self) -> Option<&str> {
        self.state.git_branch.as_deref()
    }

    pub fn shell_name(&self) -> &str {
        &self.state.shell_name
    }

    pub fn title(&self) -> &str {
        &self.state.title
    }

    pub fn cols(&self) -> usize {
        self.state.cols
    }

    pub fn rows(&self) -> usize {
        self.state.rows
    }

    pub fn alt_screen_lines(&self) -> Vec<TermLine> {
        self.state.alt_grid.screen.clone()
    }

    pub fn alt_cursor(&self) -> (usize, usize, bool) {
        (
            self.state.alt_grid.cursor_row,
            self.state.alt_grid.cursor_col,
            self.state.alt_grid.cursor_visible,
        )
    }

    pub fn classic_lines(&self) -> Vec<TermLine> {
        self.classic_view().0
    }

    /// Classic screen contents and the cursor's (row, column, visible) within them.
    pub fn classic_view(&self) -> (Vec<TermLine>, (usize, usize, bool)) {
        let grid = &self.state.classic_grid;
        let (lines, (row, col)) = grid.snapshot_with_cursor();
        (lines, (row, col, grid.cursor_visible))
    }

    /// The shell has ended without saying so, and what comes next is not from one. The screen shows
    /// it as it is, until another shell reports.
    pub fn leave_shell(&mut self) {
        let state = &mut self.state;
        state.logged_in = None;
        if !std::mem::take(&mut state.hooked) {
            return;
        }
        state.submitted.clear();
        state.prompt_sink.reset();
        let finished = state.end_with_shell();
        state.pending_events.extend(finished);
    }

    /// The shell is gone, and with it whatever was running in it.
    pub fn shell_ended(&mut self) -> Option<TerminalEvent> {
        self.state.was_left = self.state.is_being_left();
        self.state.end_with_shell()
    }

    /// Whether the shell has ended because the user wanted it to.
    pub fn was_left(&self) -> bool {
        self.state.was_left
    }

    /// Goes on where another one has left off, whose shell is gone: what that one has shown comes
    /// first, and the commands are counted on from its last one.
    pub fn continue_from(&mut self, before: &mut Self) {
        before.shell_ended();
        let (state, before) = (&mut self.state, &before.state);
        let earlier = before.next_block_id - 1;
        state.next_block_id += earlier;
        for block in &mut state.blocks {
            block.id.0 += earlier;
        }
        state.active_block_idx = state.active_block_idx.map(|at| at + before.blocks.len());
        state.blocks.splice(..0, before.blocks.iter().cloned());
        let printed = before.classic_grid.snapshot_lines(true);
        state.classic_grid.put_above(printed);
        state.force_classic = before.force_classic;
    }

    /// Call before typing [`crate::RemoteHookInstaller::begin`] into the shell, so that its echo never
    /// reaches the screen.
    pub fn expect_bootstrap_echo(&mut self) {
        self.state.classic_grid.hide_bootstrap_echo = true;
        if let Some(idx) = self.state.active_block_idx
            && let Some(block) = self.state.blocks.get_mut(idx)
            && let Some(grid) = block.live_grid()
        {
            grid.hide_bootstrap_echo = true;
        }
    }
}

/// Whether a command ends the shell that it is run in.
fn leaves_shell(command: &str) -> bool {
    matches!(command.split_whitespace().next(), Some("exit" | "logout"))
}

impl EngineState {
    /// Whether the last thing that happened in the shell was that somebody left it. Without a block
    /// that is seen on the last line, where `exit` was typed. Bash says so there after ⌃D as well.
    fn is_being_left(&self) -> bool {
        match self.active_block_idx {
            Some(at) => leaves_shell(&self.blocks[at].command),
            None => {
                let lines = self.classic_grid.snapshot_lines(true);
                let last = lines.last().map(|line| line.to_plain_text());
                let word = last
                    .as_deref()
                    .and_then(|l| l.split_whitespace().next_back());
                word.is_some_and(leaves_shell)
            }
        }
    }

    fn end_with_shell(&mut self) -> Option<TerminalEvent> {
        let block = &mut self.blocks[self.active_block_idx.take()?];
        let exit_code = match leaves_shell(&block.command) {
            true => 0,
            // Anything else was cut off, which is what SIGHUP does.
            false => 129,
        };
        let duration_ms = block.finish(exit_code);
        Some(TerminalEvent::CommandFinished {
            block_id: block.id,
            exit_code,
            cwd: self.cwd.clone(),
            git_branch: self.git_branch.clone(),
            duration_ms,
        })
    }

    /// What had been typed for the command that the shell now reports as `command`. Several may be
    /// waiting when they were sent in quick succession.
    fn take_submitted(&mut self, command: String) -> String {
        let first_word = |text: &str| text.split_whitespace().next().map(str::to_owned);
        let found = self
            .submitted
            .iter()
            .position(|typed| typed.trim() == command.trim())
            // Bash reports aliases expanded and only the first part of a longer line.
            .or_else(|| {
                let word = first_word(&command);
                self.submitted
                    .iter()
                    .position(|typed| first_word(typed) == word)
            })
            .or((self.submitted.len() == 1).then_some(0));
        match found.and_then(|idx| self.submitted.drain(..=idx).next_back()) {
            Some(typed) => typed,
            None => command,
        }
    }

    /// Apply a grid mutation to the active viewport grid, AND mirror into `classic_grid`
    /// while in Blocks mode so switching to Classic Mode at any time shows the full live
    /// shell prompt, recent output, and cursor seamlessly.
    fn for_active_grids_mut(&mut self, mut f: impl FnMut(&mut TerminalGrid)) {
        if self.in_alt_screen {
            f(&mut self.alt_grid);
        } else if self.hooked && !self.force_classic {
            let running = self.active_block_idx.map(|idx| &mut self.blocks[idx]);
            match (
                running.and_then(Block::live_grid),
                &mut self.place_on_screen,
            ) {
                (Some(grid), Some(place)) => return place.apply(grid, &mut self.classic_grid, f),
                (Some(grid), None) => f(grid),
                (None, _) => f(&mut self.prompt_sink),
            }
            f(&mut self.classic_grid);
        } else {
            f(&mut self.classic_grid);
        }
    }

    /// With the running block and where that is, in a console of Windows.
    fn on_screen(&mut self, f: impl FnOnce(&mut PlaceOnScreen, &mut TerminalGrid, &TerminalGrid)) {
        let running = self.active_block_idx.map(|idx| &mut self.blocks[idx]);
        if !self.in_alt_screen
            && let Some(place) = &mut self.place_on_screen
            && let Some(grid) = running.and_then(Block::live_grid)
        {
            f(place, grid, &self.classic_grid);
        }
    }

    fn settle_on_screen(&mut self, is_complete: bool) {
        self.on_screen(|place, block, screen| place.settle(block, screen, is_complete));
    }

    fn handle_hook(&mut self, signal: HookSignal) {
        match signal {
            HookSignal::Init {
                shell,
                cwd,
                user,
                host,
                git_branch,
                origin,
            } => {
                let is_remote_origin = origin == "remote";

                // CRUCIAL: If a parent command block (e.g. `ssh root@192.0.2.10`) was running
                // when this nested remote/subshell initialized hooks, seal that login block cleanly
                // so the bottom input editor immediately unlocks for remote Warp Blocks!
                let mut spawning_command = None;
                if let Some(prev_idx) = self.active_block_idx.take()
                    && let Some(block) = self.blocks.get_mut(prev_idx)
                {
                    let duration_ms = block.finish(0);
                    spawning_command = Some(block.command.clone());
                    self.pending_events.push(TerminalEvent::CommandFinished {
                        block_id: block.id,
                        exit_code: 0,
                        cwd: cwd.clone(),
                        git_branch: git_branch.clone(),
                        duration_ms,
                    });
                }

                self.hooked = true;
                self.shell_name = shell.clone();
                if !cwd.is_empty() {
                    self.cwd = cwd.clone();
                }
                if !user.is_empty() {
                    self.user = user.clone();
                }
                if !host.is_empty() {
                    self.host = host.clone();
                }
                if !is_remote_origin || self.is_native_ssh {
                    self.logged_in
                        .get_or_insert_with(|| (self.user.clone(), self.host.clone()));
                }
                self.git_branch = git_branch.clone();
                self.prompt_sink.reset();
                self.prompts += 1;

                if is_remote_origin && !self.is_native_ssh {
                    self.in_remote_subshell = true;
                    self.pending_events.push(TerminalEvent::SubshellEntered {
                        spawning_command: spawning_command.unwrap_or_default(),
                        shell: shell.clone(),
                        cwd: self.cwd.clone(),
                        user: self.user.clone(),
                        host: self.host.clone(),
                    });
                }

                self.pending_events.push(TerminalEvent::HookInitialized {
                    shell,
                    cwd: self.cwd.clone(),
                    user: self.user.clone(),
                    host: self.host.clone(),
                    git_branch: self.git_branch.clone(),
                    is_remote: self.is_native_ssh || self.in_remote_subshell,
                });
                self.pending_events.push(TerminalEvent::CwdChanged {
                    cwd: self.cwd.clone(),
                    git_branch: self.git_branch.clone(),
                });
            }
            HookSignal::Preexec { command, cwd } => {
                if let Some(prev_idx) = self.active_block_idx.take()
                    && let Some(block) = self.blocks.get_mut(prev_idx)
                {
                    block.finish(0);
                }
                self.hooked = true;
                if let Some(c) = cwd
                    && !c.is_empty()
                {
                    self.cwd = c;
                }
                let display_cmd = self.take_submitted(command);
                let id = BlockId(self.next_block_id);
                self.next_block_id += 1;
                let block = Block::new(
                    id,
                    display_cmd.clone(),
                    self.cwd.clone(),
                    self.user.clone(),
                    self.host.clone(),
                    self.git_branch.clone(),
                    self.is_native_ssh || self.in_remote_subshell,
                    self.cols,
                    self.rows,
                );
                self.blocks.push(block);
                self.active_block_idx = Some(self.blocks.len() - 1);
                self.on_screen(PlaceOnScreen::start);
                self.pending_events.push(TerminalEvent::CommandStarted {
                    block_id: id,
                    command: display_cmd,
                    cwd: self.cwd.clone(),
                });
            }
            HookSignal::Precmd {
                exit_code,
                cwd,
                git_branch,
                user,
                host,
                origin,
            } => {
                self.hooked = true;
                self.settle_on_screen(true);

                // Detect returning from a Warpified remote SSH/subshell back to the outer local shell!
                let exited_subshell = self.in_remote_subshell && origin == "local";
                if exited_subshell {
                    self.in_remote_subshell = false;
                }

                let cwd_changed = !cwd.is_empty() && cwd != self.cwd;
                if !cwd.is_empty() {
                    self.cwd = cwd;
                }
                if let Some(u) = user {
                    self.user = u;
                }
                if let Some(h) = host {
                    self.host = h;
                }
                let branch_changed = git_branch != self.git_branch;
                self.git_branch = git_branch;

                if let Some(idx) = self.active_block_idx.take()
                    && let Some(block) = self.blocks.get_mut(idx)
                {
                    let duration_ms = block.finish(exit_code);
                    let block_id = block.id;
                    self.pending_events.push(TerminalEvent::CommandFinished {
                        block_id,
                        exit_code,
                        cwd: self.cwd.clone(),
                        git_branch: self.git_branch.clone(),
                        duration_ms,
                    });
                }

                if exited_subshell {
                    self.pending_events.push(TerminalEvent::SubshellExited {
                        cwd: self.cwd.clone(),
                        user: self.user.clone(),
                        host: self.host.clone(),
                    });
                }

                if cwd_changed || branch_changed || exited_subshell {
                    self.pending_events.push(TerminalEvent::CwdChanged {
                        cwd: self.cwd.clone(),
                        git_branch: self.git_branch.clone(),
                    });
                }
                self.prompt_sink.reset();
                self.prompts += 1;
            }
            HookSignal::Osc7Cwd(cwd) => {
                if !cwd.is_empty() && cwd != self.cwd {
                    self.cwd = cwd.clone();
                    self.pending_events.push(TerminalEvent::CwdChanged {
                        cwd,
                        git_branch: self.git_branch.clone(),
                    });
                }
            }
            HookSignal::Title(title) => {
                self.title = title.clone();
                self.pending_events.push(TerminalEvent::TitleChanged(title));
            }
            HookSignal::PromptStart | HookSignal::CommandStart | HookSignal::CommandEnd { .. } => {}
        }
    }

    fn set_private_mode(&mut self, mode: u16, enabled: bool) {
        match mode {
            1 => self.app_cursor_keys = enabled,
            25 => self.for_active_grids_mut(|g| g.cursor_visible = enabled),
            47 | 1047 | 1049 => {
                if self.in_alt_screen != enabled {
                    self.in_alt_screen = enabled;
                    if enabled {
                        self.alt_grid.reset();
                    } else if let Some(idx) = self.active_block_idx {
                        self.blocks[idx].shown_since = Instant::now();
                    }
                    self.pending_events
                        .push(TerminalEvent::AltScreenChanged(enabled));
                }
            }
            2004 => self.bracketed_paste = enabled,
            _ => {}
        }
    }
}

impl Perform for EngineState {
    fn print(&mut self, c: char) {
        self.for_active_grids_mut(|g| g.put_char(c));
        self.dirty = true;
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.pending_events.push(TerminalEvent::Bell),
            0x08 => self.for_active_grids_mut(|g| g.backspace()),
            0x09 => self.for_active_grids_mut(|g| g.tab()),
            0x0a..=0x0c => {
                // The first row is about to go away.
                if self.classic_grid.cursor_row + 1 == self.classic_grid.rows {
                    self.settle_on_screen(false);
                }
                self.for_active_grids_mut(|g| g.linefeed());
            }
            0x0d => self.for_active_grids_mut(|g| g.carriage_return()),
            _ => {}
        }
        self.dirty = true;
    }

    fn hook(&mut self, _params: &Params, _intermediates: &[u8], _ignore: bool, _action: char) {}
    fn put(&mut self, _byte: u8) {}
    fn unhook(&mut self) {}

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if let Some(sig) = self.message_reader.read(params) {
            self.handle_hook(sig);
            self.dirty = true;
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        let flat: Vec<u16> = params
            .iter()
            .map(|sub| sub.first().copied().unwrap_or(0))
            .collect();
        let p0 = flat.first().copied().unwrap_or(0) as usize;
        let p1 = flat.get(1).copied().unwrap_or(0) as usize;
        let is_private = intermediates.contains(&b'?');

        if is_private {
            match action {
                'h' => {
                    for &m in &flat {
                        self.set_private_mode(m, true);
                    }
                }
                'l' => {
                    for &m in &flat {
                        self.set_private_mode(m, false);
                    }
                }
                _ => {}
            }
            self.dirty = true;
            return;
        }

        if !is_private {
            match action {
                // Device Status Report (DSR): Windows ConPTY sends CSI 6n on startup and blocks until replied!
                'n' if intermediates.is_empty() => {
                    if p0 == 6 {
                        let grid = if self.in_alt_screen {
                            &self.alt_grid
                        } else {
                            &self.classic_grid
                        };
                        let reply =
                            format!("\x1b[{};{}R", grid.cursor_row + 1, grid.cursor_col + 1);
                        self.pending_events
                            .push(TerminalEvent::WriteBack(reply.into_bytes()));
                        return;
                    } else if p0 == 5 {
                        self.pending_events
                            .push(TerminalEvent::WriteBack(b"\x1b[0n".to_vec()));
                        return;
                    }
                }
                // Primary Device Attributes (DA1)
                'c' if intermediates.is_empty() && p0 == 0 => {
                    // Only the kind of console asks for this that came with Windows Terminal 1.22.
                    self.console_passes_on = true;
                    self.pending_events
                        .push(TerminalEvent::WriteBack(b"\x1b[?62;4c".to_vec()));
                    return;
                }
                _ => {}
            }
        }

        self.for_active_grids_mut(|grid| match action {
            'A' => grid.move_up(p0.max(1)),
            'B' | 'e' => grid.move_down(p0.max(1)),
            'C' | 'a' => grid.move_right(p0.max(1)),
            'D' => grid.move_left(p0.max(1)),
            'E' => {
                grid.move_down(p0.max(1));
                grid.carriage_return();
            }
            'F' => {
                grid.move_up(p0.max(1));
                grid.carriage_return();
            }
            'G' | '`' => grid.set_col(p0.max(1)),
            'H' | 'f' => grid.move_cursor(p0.max(1), p1.max(1)),
            'J' => grid.erase_in_display(p0 as u16),
            'K' => grid.erase_in_line(p0 as u16),
            'L' => grid.insert_lines(p0.max(1)),
            'M' => grid.delete_lines(p0.max(1)),
            'P' => grid.delete_chars(p0.max(1)),
            'S' => grid.scroll_up(p0.max(1)),
            'T' => grid.scroll_down(p0.max(1)),
            'X' => grid.erase_chars(p0.max(1)),
            '@' => grid.insert_chars(p0.max(1)),
            'd' => grid.set_row(p0.max(1)),
            'm' => grid.apply_sgr(&flat),
            'r' => grid.set_scroll_region(p0.max(1), p1),
            's' => grid.save_cursor(),
            'u' => grid.restore_cursor(),
            _ => {}
        });
        if action == 'r' {
            self.settle_on_screen(false);
        }
        self.dirty = true;
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        self.for_active_grids_mut(|grid| match byte {
            b'7' => grid.save_cursor(),
            b'8' => grid.restore_cursor(),
            b'D' => grid.linefeed(),
            b'E' => {
                grid.linefeed();
                grid.carriage_return();
            }
            b'M' => grid.reverse_index(),
            b'c' => grid.reset(),
            _ => {}
        });
        self.dirty = true;
    }
}

struct SyntheticGridSink<'a>(&'a mut TerminalGrid);

impl Perform for SyntheticGridSink<'_> {
    fn print(&mut self, c: char) {
        self.0.put_char(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\r' => self.0.carriage_return(),
            b'\n' | 0x0b | 0x0c => self.0.linefeed(),
            b'\t' => self.0.tab(),
            0x08 => self.0.backspace(),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, _intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let flat: Vec<u16> = params.iter().map(|s| s[0]).collect();
        if action == 'm' {
            self.0.apply_sgr(&flat);
        }
    }
}
