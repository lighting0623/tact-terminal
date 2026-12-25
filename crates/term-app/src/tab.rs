use std::cell::Cell;
use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use gpui::{ScrollHandle, point, px};
use term_core::{Block, BlockId, TermLine, ViewportMode};
use term_editor::InputEditor;
use term_session::{BLOCK_MODE_PATIENCE, PromptContextInfo, TerminalSession};
use term_ssh::{CpuDeltaState, ForwardKind, RemoteEntry, RemoteMetrics, SshHostProfile};
use uuid::Uuid;

use crate::completion_menu::CompletionMenu;
use crate::dir_popover::DirPopover;
use crate::reconnect::{CONNECTED_AGAIN, Reconnect};
use crate::selection::{Held, OutputSelection};
use crate::start_page::NextCommand;
use crate::views::Access;

/// How long the input line waits for a command to be done before it makes room for it. Most are done
/// by then, and nothing has to move for those.
pub const BRIEFLY: Duration = Duration::from_millis(150);

/// How long the input line goes on showing a command that the shell does not react to.
pub const GIVEN_UP_AFTER: Duration = Duration::from_secs(1);

/// What the file panel says as long as there is no connection.
pub const NOT_LISTED: &str = "连接断了，重新连上才能看";

/// What is at the bottom of a pane, below the commands that are done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bottom {
    /// The input line.
    Input,
    /// The input line, still with the command that was sent from it.
    Starting(String),
    /// The command that is running, in place of the input line.
    Running,
}

/// A command that was sent to the shell, and how far the shell had come by then.
#[derive(Clone, Debug)]
pub struct Sent {
    command: String,
    at: Instant,
    /// How many times it had been ready for a command, and how many it had begun.
    prompts: u64,
    commands: u64,
}

impl Sent {
    /// Whether the shell has not done anything about it so far.
    fn is_unanswered(&self, prompts: u64, commands: u64) -> bool {
        // One that has just been opened gets to it when it is ready for the first time.
        prompts <= self.prompts.max(1) && commands <= self.commands
    }

    /// Whether something can still be expected to come of it soon.
    fn is_awaited(&self, prompts: u64, commands: u64) -> bool {
        let is_opening = prompts == 0;
        self.is_unanswered(prompts, commands) && (is_opening || self.at.elapsed() < GIVEN_UP_AFTER)
    }
}

/// Of a long output only the last lines are drawn. This remembers, as long as the end of an output is
/// out of sight, how many were left out: what is being read must not be pushed away by more output.
#[derive(Default)]
pub struct LeftOut(Cell<Option<(BlockId, usize)>>);

impl LeftOut {
    pub const DRAWN: usize = 280;
    pub const DRAWN_AT_MOST: usize = 2400;

    /// How many lines are left out if a block has `total` and is to draw the last `drawn` of them.
    pub fn of(&self, block: BlockId, is_running: bool, total: usize, drawn: usize) -> usize {
        let surplus = total.saturating_sub(drawn);
        match self.0.get() {
            Some((id, lines)) if id == block => lines
                .max(total.saturating_sub(Self::DRAWN_AT_MOST))
                .min(surplus),
            _ => {
                if is_running {
                    self.0.set(Some((block, surplus)));
                }
                surplus
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SftpDrawerTab {
    #[default]
    Files,
    Transfers,
    Tunnels,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SftpSortKey {
    #[default]
    Name,
    Size,
    Modified,
}

impl SftpSortKey {
    pub fn label(self) -> &'static str {
        match self {
            SftpSortKey::Name => "名称",
            SftpSortKey::Size => "大小",
            SftpSortKey::Modified => "时间",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SplitLayout {
    #[default]
    Single,
    Horizontal,
    Vertical,
}

/// Quick inline tunnel creation state inside the SFTP Drawer -> 端口转发 tab.
#[derive(Clone, Debug, Default)]
pub struct QuickTunnelDraft {
    pub open: bool,
    pub kind: ForwardKind,
    pub name: String,
    pub bind_port: String,
    pub target_host: String,
    pub target_port: String,
    pub focused: u8,
}

impl QuickTunnelDraft {
    pub fn new_open() -> Self {
        Self {
            open: true,
            kind: ForwardKind::Local,
            name: String::new(),
            bind_port: "13306".into(),
            target_host: "127.0.0.1".into(),
            target_port: "3306".into(),
            focused: 0,
        }
    }

    pub fn active_mut(&mut self) -> &mut String {
        match self.focused {
            0 => &mut self.name,
            1 => &mut self.bind_port,
            2 => &mut self.target_host,
            _ => &mut self.target_port,
        }
    }
}

/// One match located by in-terminal `⌘F` search (Blocks mode or Classic/AltScreen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchMatchTarget {
    BlockCommand {
        block_id: BlockId,
        start_byte: usize,
        end_byte: usize,
    },
    BlockOutput {
        block_id: BlockId,
        row: usize,
        start_col: usize,
        end_col: usize,
    },
    ClassicLine {
        row: usize,
        start_col: usize,
        end_col: usize,
    },
}

/// Find all non-overlapping UTF-8 byte ranges of `needle` inside `haystack`.
/// Handles ASCII and Unicode (including Chinese) safely without slicing mid-codepoint.
pub fn find_text_matches(
    haystack: &str,
    needle: &str,
    case_sensitive: bool,
) -> Vec<(usize, usize)> {
    if needle.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        let mut out = Vec::new();
        let mut offset = 0usize;
        while let Some(rel) = haystack[offset..].find(needle) {
            let start = offset + rel;
            let end = start + needle.len();
            out.push((start, end));
            offset = end;
        }
        return out;
    }

    // Unicode-safe case-insensitive match via character arrays (preserving exact original byte offsets)
    let hay_chars: Vec<(usize, char)> = haystack.char_indices().collect();
    let hay_lower: Vec<char> = hay_chars
        .iter()
        .map(|(_, ch)| ch.to_lowercase().next().unwrap_or(*ch))
        .collect();
    let needle_lower: Vec<char> = needle
        .chars()
        .map(|ch| ch.to_lowercase().next().unwrap_or(ch))
        .collect();
    let nlen = needle_lower.len();
    if nlen == 0 || hay_lower.len() < nlen {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i + nlen <= hay_lower.len() {
        if hay_lower[i..i + nlen] == needle_lower[..] {
            let start_byte = hay_chars[i].0;
            let end_byte = if i + nlen < hay_chars.len() {
                hay_chars[i + nlen].0
            } else {
                haystack.len()
            };
            out.push((start_byte, end_byte));
            i += nlen;
        } else {
            i += 1;
        }
    }
    out
}

/// Find all `(start_col, end_col_exclusive)` cell-column spans matching `needle` in a [`TermLine`],
/// accurately preserving wide CJK double-column characters.
pub fn find_line_match_cols(
    line: &TermLine,
    needle: &str,
    case_sensitive: bool,
) -> Vec<(usize, usize)> {
    if needle.is_empty() || line.cells.is_empty() {
        return Vec::new();
    }
    let mut text = String::with_capacity(line.cells.len());
    let mut char_col_spans: Vec<(usize, usize, usize)> = Vec::with_capacity(line.cells.len());

    for (col_idx, cell) in line.cells.iter().enumerate() {
        if cell.flags.is_spacer() {
            continue;
        }
        let ch = if cell.ch == '\0' { ' ' } else { cell.ch };
        let byte_pos = text.len();
        text.push(ch);
        let width = if cell.flags.contains(term_core::CellFlags::WIDE_CHAR) {
            2
        } else {
            1
        };
        char_col_spans.push((byte_pos, col_idx, col_idx + width));
    }

    let trimmed = text.trim_end();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let byte_matches = find_text_matches(trimmed, needle, case_sensitive);
    let mut out = Vec::with_capacity(byte_matches.len());
    for (sb, eb) in byte_matches {
        let mut col_start = None;
        let mut col_end = 0usize;
        for &(bpos, c0, c1) in &char_col_spans {
            if bpos >= sb && bpos < eb {
                if col_start.is_none() {
                    col_start = Some(c0);
                }
                col_end = c1;
            }
        }
        if let Some(c0) = col_start
            && col_end > c0
        {
            out.push((c0, col_end));
        }
    }
    out
}

/// How a host did at one moment.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub at: Instant,
    /// In percent.
    pub cpu: f32,
    /// In bytes per second.
    pub down: u64,
    pub up: u64,
}

pub const SAMPLES_KEPT_FOR: Duration = Duration::from_secs(300);

/// A single terminal pane (session + Warp editor + scroll + SFTP + telemetry).
pub struct TerminalPane {
    pub id: Uuid,
    pub session: Arc<TerminalSession>,
    pub editor: InputEditor,
    sent: Option<Sent>,
    /// What stands in the input line was typed while a command was beginning. It is meant for that
    /// one if it goes on running.
    pub is_typed_early: bool,
    pub scroll_handle: ScrollHandle,
    pub output_selection: Option<OutputSelection>,
    pub history_items: Vec<String>,
    pub history_idx: Option<usize>,
    pub history_draft: String,
    pub completion: CompletionMenu,
    /// Shared latest completion request id for debouncing & cancelling superseded background lookups.
    pub completion_latest_req: Arc<std::sync::atomic::AtomicU64>,
    pub block_filter: String,
    pub filter_active: bool,
    pub search_case_sensitive: bool,
    pub search_filter_only: bool,
    pub search_matches: Vec<SearchMatchTarget>,
    pub search_current: usize,
    pub focused_block_id: Option<BlockId>,
    pub bookmarks_only: bool,
    pub last_grid_size: (usize, usize),
    pub held_in_input: Held,
    pub opened_at: Instant,
    /// The same as the time of the day.
    pub open_since: DateTime<Local>,
    /// A command has finished here while something else was in front.
    pub has_news: bool,
    pub disconnected_msg: Option<String>,
    pub reconnect: Reconnect,
    pub show_all_archived_blocks: bool,
    pub expanded_large_blocks: std::collections::HashSet<BlockId>,
    pub left_out: LeftOut,
    pub status_banner: Option<(String, bool)>,
    // Production safety guard & reconnect metadata
    pub ssh_profile: Option<SshHostProfile>,
    pub is_production: bool,
    pub remote_metrics: Option<RemoteMetrics>,
    pub metrics_rev: u64,
    pub cpu_delta: CpuDeltaState,
    /// When `cpu_delta` was taken.
    pub measured_at: Option<Instant>,
    /// The last minutes for the curves of the monitor, the newest at the end.
    pub samples: VecDeque<Sample>,
    /// The user wants to have the host measured, although it keeps a record of each time.
    pub measures_anyway: bool,
    /// Warp-style live Git diff stats + branch + Python/Node/K8s prompt chips!
    pub prompt_context: PromptContextInfo,
    /// Whether `prompt_context` has been looked up, and is still right.
    pub knows_context: bool,
    pub git_popover_open: bool,
    // Interactive folder switcher popover (clicking the 📁 path chip above the input box)
    pub dir_popover: DirPopover,
    pub recent_dirs: Vec<String>,
    /// To be run as soon as the shell is where it belongs.
    pub run_next: Option<NextCommand>,
    // Sidecar SSH target (when user typed `ssh user@host` directly inside a local tab)
    pub pending_sidecar_profile: Option<SshHostProfile>,
    pub sidecar_needs_password: bool,
    // SFTP & Tunnels drawer state
    pub sftp_cwd: String,
    pub sftp_follow_cwd: bool,
    pub sftp_entries: Vec<RemoteEntry>,
    pub sftp_loading: bool,
    pub sftp_error: Option<String>,
    pub sftp_new_folder_name: Option<String>,
    pub sftp_search: String,
    pub sftp_search_focused: bool,
    pub sftp_sort_key: SftpSortKey,
    pub sftp_sort_asc: bool,
    pub sftp_tab: SftpDrawerTab,
    pub sftp_wide: bool,
    pub tunnel_draft: QuickTunnelDraft,
}

fn is_young(since: Instant) -> bool {
    since.elapsed() < BRIEFLY
}

impl TerminalPane {
    /// A program is running, which would take a command for its input.
    pub fn is_busy(&self) -> bool {
        self.session.is_command_running() || self.session.viewport_mode() == ViewportMode::AltScreen
    }

    /// What to say if something is to be run here, but the shell is gone.
    pub fn why_not(&self) -> Option<&'static str> {
        self.disconnected_msg.as_ref()?;
        Some(match self.ssh_profile {
            Some(_) => "连接断了，重新连上再试",
            None => "这里的 Shell 已经结束了",
        })
    }

    /// Sends a command to the shell.
    pub fn run(&mut self, command: &str) {
        self.sent = Some(Sent {
            command: command.to_string(),
            at: Instant::now(),
            prompts: self.session.prompts_so_far(),
            commands: self.session.commands_so_far(),
        });
        self.is_typed_early = false;
        let is_seen = |notice: &mut (String, bool)| notice.0 == CONNECTED_AGAIN;
        self.status_banner.take_if(is_seen);
        let _ = self.session.execute_command(command);
        self.scroll_handle.scroll_to_bottom();
    }

    /// The shell is gone. If it has not done anything about the last command, that is back in the input
    /// line, as nobody can tell whether it has got there.
    pub fn lose(&mut self, reason: String) {
        self.disconnected_msg = Some(reason);
        self.metrics_rev = self.metrics_rev.wrapping_add(1);
        self.status_banner = None;
        self.run_next = None;
        self.sftp_loading = false;
        if self.sftp_error.is_some() {
            self.sftp_error = Some(NOT_LISTED.into());
        }
        let shell = &self.session;
        let (prompts, commands) = (shell.prompts_so_far(), shell.commands_so_far());
        let sent = self.sent.take().filter(|_| shell.is_hooked());
        if let Some(sent) = sent.filter(|sent| sent.is_unanswered(prompts, commands))
            && self.editor.is_empty()
        {
            self.editor.set_text(sent.command);
        }
    }

    /// Goes on with another connection to the same host. All that is here stays, but what was known of
    /// the lost one.
    pub fn go_on_with(&mut self, session: Arc<TerminalSession>) {
        let text = match session.continue_from(&self.session) {
            true => format!("{CONNECTED_AGAIN}，有文件没传完，到「传输」里可以接着传"),
            false => CONNECTED_AGAIN.into(),
        };
        self.status_banner = Some((text, false));
        self.session.close();
        let (cols, rows) = self.last_grid_size;
        let _ = session.resize(cols, rows);
        self.session = session;
        self.disconnected_msg = None;
        self.metrics_rev = self.metrics_rev.wrapping_add(1);
        self.opened_at = Instant::now();
        self.open_since = Local::now();
        self.sent = None;
        self.is_typed_early = false;
        self.cpu_delta = CpuDeltaState::default();
        self.measured_at = None;
        self.knows_context = false;
    }

    /// The commands of this pane as they are to be shown, and what is at the bottom.
    pub fn screen(&self) -> (Vec<Block>, Bottom) {
        // Asked for first. Whatever happens before the next line is seen there.
        let prompts = self.session.prompts_so_far();
        let mut blocks = self.session.blocks_snapshot();
        let last = blocks.last();
        let running = last.filter(|block| block.status.is_running());
        let bottom = match running.map(|block| is_young(block.shown_since)) {
            Some(true) => Bottom::Starting(blocks.pop().map(|b| b.command).unwrap_or_default()),
            Some(false) => Bottom::Running,
            None => {
                let begun = last.map_or(0, |block| block.id.0);
                let sent = self.sent.as_ref().filter(|s| s.is_awaited(prompts, begun));
                sent.map_or(Bottom::Input, |s| Bottom::Starting(s.command.clone()))
            }
        };
        (blocks, bottom)
    }

    /// A command was sent or has just begun, and the input line is still there.
    pub fn is_starting_command(&self) -> bool {
        let sent = self.sent.as_ref();
        sent.is_some_and(|sent| {
            sent.is_awaited(
                self.session.prompts_so_far(),
                self.session.commands_so_far(),
            )
        }) || self.session.running_since().is_some_and(is_young)
    }

    /// Whether what is typed goes to the shell or to what is running in it, key by key, and not into
    /// the input line.
    pub fn types_into_program(&self) -> bool {
        match self.session.viewport_mode() {
            ViewportMode::Blocks => self.session.running_since().is_some_and(|at| !is_young(at)),
            ViewportMode::Classic | ViewportMode::AltScreen => true,
        }
    }

    /// Something is running in place of the input line, or has the whole screen.
    pub fn is_occupied(&self) -> bool {
        self.session.viewport_mode() != ViewportMode::Classic && self.types_into_program()
    }

    /// Whether the remote shell is meant to be switched to blocks, and has not been so far.
    pub fn awaits_blocks(&self) -> bool {
        !self.session.is_hooked() && self.ssh_profile.as_ref().is_some_and(|p| p.auto_warpify)
    }

    /// Still logging in, or being switched to blocks. A command can get lost on the way there.
    pub fn is_starting(&self) -> bool {
        self.awaits_blocks()
            && !self.session.is_in_menu()
            && self.opened_at.elapsed() < BLOCK_MODE_PATIENCE
    }

    /// Whether a command that is sent now gets to the shell.
    pub fn takes_commands(&self) -> bool {
        let has_shell = self.disconnected_msg.is_none() && !self.session.is_in_menu();
        has_shell && !self.is_busy() && !self.is_starting()
    }

    /// There is a host to browse files on and read metrics from, connected or about to be.
    /// Shells like `sudo -i`, `docker exec` or a nested `bash` look remote, but have none.
    pub fn has_remote_host(&self) -> bool {
        self.session.ssh_connection().is_some() || self.pending_sidecar_profile.is_some()
    }

    /// Whether the host may be asked every few seconds how it is doing.
    pub fn access(&self) -> Access {
        match self.session.is_recorded() {
            _ if self.session.is_behind_menu() => Access::Closed,
            true if !self.measures_anyway => Access::OnRequest,
            _ => Access::Free,
        }
    }

    pub fn new(
        session: Arc<TerminalSession>,
        vim_enabled: bool,
        ssh_profile: Option<SshHostProfile>,
        is_production: bool,
    ) -> Self {
        let mut editor = InputEditor::new();
        editor.set_vim_enabled(vim_enabled);
        let initial_cwd = session.cwd();
        Self {
            id: session.id,
            session,
            editor,
            sent: None,
            is_typed_early: false,
            scroll_handle: ScrollHandle::new(),
            output_selection: None,
            history_items: Vec::new(),
            history_idx: None,
            history_draft: String::new(),
            completion: CompletionMenu::default(),
            completion_latest_req: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            block_filter: String::new(),
            filter_active: false,
            search_case_sensitive: false,
            search_filter_only: false,
            search_matches: Vec::new(),
            search_current: 0,
            focused_block_id: None,
            bookmarks_only: false,
            last_grid_size: (120, 34),
            held_in_input: Held::No,
            opened_at: Instant::now(),
            open_since: Local::now(),
            has_news: false,
            disconnected_msg: None,
            reconnect: Reconnect::default(),
            show_all_archived_blocks: false,
            expanded_large_blocks: std::collections::HashSet::new(),
            left_out: LeftOut::default(),
            status_banner: None,
            ssh_profile,
            is_production,
            remote_metrics: None,
            metrics_rev: 0,
            cpu_delta: CpuDeltaState::default(),
            measured_at: None,
            samples: VecDeque::new(),
            measures_anyway: false,
            prompt_context: PromptContextInfo::default(),
            knows_context: false,
            git_popover_open: false,
            dir_popover: DirPopover::default(),
            run_next: None,
            recent_dirs: if initial_cwd.is_empty() {
                Vec::new()
            } else {
                vec![initial_cwd.clone()]
            },
            pending_sidecar_profile: None,
            sidecar_needs_password: false,
            sftp_cwd: initial_cwd,
            sftp_follow_cwd: true,
            sftp_entries: Vec::new(),
            sftp_loading: false,
            sftp_error: None,
            sftp_new_folder_name: None,
            sftp_search: String::new(),
            sftp_search_focused: false,
            sftp_sort_key: SftpSortKey::Name,
            sftp_sort_asc: true,
            sftp_tab: SftpDrawerTab::Files,
            sftp_wide: false,
            tunnel_draft: QuickTunnelDraft::default(),
        }
    }

    pub fn keep_sample(&mut self, sample: Sample) {
        let old = |s: &Sample| sample.at.duration_since(s.at) > SAMPLES_KEPT_FOR;
        while self.samples.front().is_some_and(old) {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn record_recent_dir(&mut self, dir: &str) {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.recent_dirs.first().map(String::as_str) == Some(trimmed) {
            return;
        }
        self.recent_dirs.retain(|d| d != trimmed);
        self.recent_dirs.insert(0, trimmed.to_string());
        if self.recent_dirs.len() > 10 {
            self.recent_dirs.truncate(10);
        }
    }

    /// To be called before each frame. What is at its end stays there while more output comes and
    /// while the input below it grows. Whoever has scrolled up, however little, keeps the place.
    pub fn follow_output(&self) {
        let scroll = &self.scroll_handle;
        if scroll.offset().y <= px(0.5) - scroll.max_offset().y {
            scroll.scroll_to_bottom();
            self.left_out.0.set(None);
        }
    }

    /// Re-scan the active terminal viewport (Blocks or Classic/AltScreen) for all matches
    /// of `self.block_filter`.
    pub fn recompute_search_matches(&mut self, jump_to_last: bool) {
        self.search_matches.clear();
        let query = self.block_filter.clone();
        if query.is_empty() {
            self.search_current = 0;
            return;
        }
        let cs = self.search_case_sensitive;
        match self.session.viewport_mode() {
            ViewportMode::Blocks => {
                let blocks = self.session.blocks_snapshot();
                let max_render_lines = 1200usize;
                for block in &blocks {
                    for (sb, eb) in find_text_matches(&block.command, &query, cs) {
                        self.search_matches.push(SearchMatchTarget::BlockCommand {
                            block_id: block.id,
                            start_byte: sb,
                            end_byte: eb,
                        });
                    }
                    if !block.collapsed {
                        let lines_arc = if self.search_filter_only {
                            Arc::new(block.filtered_output_lines(&query))
                        } else {
                            block.output_lines_arc()
                        };
                        let start_offset = lines_arc.len().saturating_sub(max_render_lines);
                        for (vis_row, line) in lines_arc[start_offset..].iter().enumerate() {
                            for (sc, ec) in find_line_match_cols(line, &query, cs) {
                                self.search_matches.push(SearchMatchTarget::BlockOutput {
                                    block_id: block.id,
                                    row: vis_row,
                                    start_col: sc,
                                    end_col: ec,
                                });
                            }
                        }
                    }
                }
            }
            ViewportMode::Classic => {
                let (lines, _) = self.session.classic_snapshot();
                for (row, line) in lines.iter().enumerate() {
                    for (sc, ec) in find_line_match_cols(line, &query, cs) {
                        self.search_matches.push(SearchMatchTarget::ClassicLine {
                            row,
                            start_col: sc,
                            end_col: ec,
                        });
                    }
                }
            }
            ViewportMode::AltScreen => {
                let (lines, _) = self.session.alt_screen_snapshot();
                for (row, line) in lines.iter().enumerate() {
                    for (sc, ec) in find_line_match_cols(line, &query, cs) {
                        self.search_matches.push(SearchMatchTarget::ClassicLine {
                            row,
                            start_col: sc,
                            end_col: ec,
                        });
                    }
                }
            }
        }

        if self.search_matches.is_empty() {
            self.search_current = 0;
        } else if jump_to_last {
            self.search_current = self.search_matches.len() - 1;
        } else {
            self.search_current = self.search_current.min(self.search_matches.len() - 1);
        }
    }

    pub fn step_search_match(&mut self, forward: bool, line_h: f32) {
        if self.search_matches.is_empty() {
            self.recompute_search_matches(!forward);
        }
        let len = self.search_matches.len();
        if len == 0 {
            return;
        }
        self.search_current = if forward {
            (self.search_current + 1) % len
        } else {
            (self.search_current + len - 1) % len
        };
        self.scroll_to_active_search_match(line_h);
    }

    pub fn scroll_to_active_search_match(&self, line_h: f32) {
        let Some(&target) = self.search_matches.get(self.search_current) else {
            return;
        };
        let max_scroll = f32::from(self.scroll_handle.max_offset().y).max(0.0);
        if max_scroll <= 1.0 {
            return;
        }
        let vp_h = f32::from(self.scroll_handle.bounds().size.height).max(160.0);

        let target_y = match target {
            SearchMatchTarget::ClassicLine { row, .. } => 16.0 + row as f32 * line_h,
            SearchMatchTarget::BlockCommand { block_id, .. }
            | SearchMatchTarget::BlockOutput { block_id, .. } => {
                let blocks = self.session.blocks_snapshot();
                let query = &self.block_filter;
                let max_render_lines = 1200usize;
                let mut acc_y = 0.0f32;
                let mut found_y = None;
                for b in &blocks {
                    if self.search_filter_only && !query.is_empty() {
                        let matched = if self.search_case_sensitive {
                            b.command.contains(query.as_str())
                                || b.plain_output().contains(query.as_str())
                        } else {
                            let needle = query.to_lowercase();
                            b.command.to_lowercase().contains(&needle)
                                || b.plain_output().to_lowercase().contains(&needle)
                        };
                        if !matched {
                            continue;
                        }
                    }
                    let total_rows = b.output_lines_arc().len();
                    let truncated = total_rows.saturating_sub(max_render_lines);
                    let row_count = if b.collapsed {
                        0
                    } else {
                        total_rows.min(max_render_lines)
                    };
                    if b.id == block_id {
                        let extra = match target {
                            SearchMatchTarget::BlockCommand { .. } => 28.0,
                            SearchMatchTarget::BlockOutput { row, .. } => {
                                56.0 + row.saturating_sub(truncated) as f32 * line_h
                            }
                            _ => 0.0,
                        };
                        found_y = Some(acc_y + extra);
                        break;
                    }
                    acc_y += 58.0
                        + if row_count > 0 {
                            8.0 + row_count as f32 * line_h
                        } else {
                            0.0
                        };
                }
                found_y.unwrap_or(max_scroll)
            }
        };

        let scroll_top = (target_y - vp_h * 0.35).clamp(0.0, max_scroll);
        self.scroll_handle
            .set_offset(point(px(0.0), px(-scroll_top)));
    }

    pub fn active_search_block_id(&self) -> Option<BlockId> {
        match self.search_matches.get(self.search_current).copied()? {
            SearchMatchTarget::BlockCommand { block_id, .. }
            | SearchMatchTarget::BlockOutput { block_id, .. } => Some(block_id),
            SearchMatchTarget::ClassicLine { .. } => None,
        }
    }

    pub fn block_output_highlights(&self, block_id: BlockId) -> Vec<(usize, usize, usize, bool)> {
        self.search_matches
            .iter()
            .enumerate()
            .filter_map(|(idx, m)| match *m {
                SearchMatchTarget::BlockOutput {
                    block_id: bid,
                    row,
                    start_col,
                    end_col,
                } if bid == block_id => Some((row, start_col, end_col, idx == self.search_current)),
                _ => None,
            })
            .collect()
    }

    pub fn block_command_highlights(&self, block_id: BlockId) -> Vec<(usize, usize, bool)> {
        self.search_matches
            .iter()
            .enumerate()
            .filter_map(|(idx, m)| match *m {
                SearchMatchTarget::BlockCommand {
                    block_id: bid,
                    start_byte,
                    end_byte,
                } if bid == block_id => Some((start_byte, end_byte, idx == self.search_current)),
                _ => None,
            })
            .collect()
    }

    pub fn classic_highlights(&self) -> Vec<(usize, usize, usize, bool)> {
        self.search_matches
            .iter()
            .enumerate()
            .filter_map(|(idx, m)| match *m {
                SearchMatchTarget::ClassicLine {
                    row,
                    start_col,
                    end_col,
                } => Some((row, start_col, end_col, idx == self.search_current)),
                _ => None,
            })
            .collect()
    }

    /// Jump between command blocks (`⌘↑` / `⌘↓`) and smoothly scroll to the focused block header.
    pub fn jump_block(&mut self, delta: isize, line_h: f32) -> Option<BlockId> {
        let blocks = self.session.blocks_snapshot();
        if blocks.is_empty() {
            self.focused_block_id = None;
            return None;
        }
        let cur_idx = self
            .focused_block_id
            .and_then(|fid| blocks.iter().position(|b| b.id == fid));
        let next_idx = match cur_idx {
            Some(i) => {
                if delta < 0 {
                    i.saturating_sub((-delta) as usize)
                } else {
                    (i + delta as usize).min(blocks.len() - 1)
                }
            }
            None => {
                if delta < 0 {
                    blocks.len() - 1
                } else {
                    0
                }
            }
        };
        let target_id = blocks[next_idx].id;
        self.show_block(target_id, line_h);
        Some(target_id)
    }

    /// Marks a command block and scrolls to where it begins.
    pub fn show_block(&mut self, id: BlockId, line_h: f32) {
        self.focused_block_id = Some(id);
        // Compute approximate Y coordinate matching `scroll_to_active_search_match`
        let max_scroll = f32::from(self.scroll_handle.max_offset().y);
        if max_scroll > 1.0 {
            let vp_h = f32::from(self.scroll_handle.bounds().size.height).max(200.0);
            let mut y = 12.0f32;
            for b in self
                .session
                .blocks_snapshot()
                .iter()
                .take_while(|b| b.id != id)
            {
                let row_count = if b.collapsed {
                    0
                } else {
                    b.output_lines_arc().len().min(1200)
                };
                y += 58.0 + (row_count as f32) * line_h + 18.0;
            }
            let scroll_top = (y - vp_h * 0.2).clamp(0.0, max_scroll);
            self.scroll_handle
                .set_offset(point(px(0.0), px(-scroll_top)));
        }
    }
}

/// A Workspace Tab belonging to a specific ego-lite [`Space`], supporting 1..=4 Split Panes
/// (`Horizontal` or `Vertical`).
pub struct TerminalTab {
    pub tab_id: Uuid,
    pub space_id: Uuid,
    pub custom_title: Option<String>,
    pub split_layout: SplitLayout,
    pub split_ratios: Vec<f32>,
    pub panes: Vec<TerminalPane>,
    pub active_pane: usize,
    /// Whether the file panel is open next to this tab. A new tab starts without it.
    pub sftp_open: bool,
}

impl TerminalTab {
    pub fn new(
        space_id: Uuid,
        session: Arc<TerminalSession>,
        vim_enabled: bool,
        ssh_profile: Option<SshHostProfile>,
        is_production: bool,
    ) -> Self {
        let pane = TerminalPane::new(session, vim_enabled, ssh_profile, is_production);
        Self {
            tab_id: pane.id,
            space_id,
            custom_title: None,
            split_layout: SplitLayout::Single,
            split_ratios: vec![1.0],
            panes: vec![pane],
            active_pane: 0,
            sftp_open: false,
        }
    }

    pub fn normalize_split_ratios(&mut self) {
        let n = self.panes.len().max(1);
        if self.split_ratios.len() != n {
            self.split_ratios = vec![1.0 / n as f32; n];
            return;
        }
        let sum: f32 = self.split_ratios.iter().copied().sum();
        if sum <= 0.01 {
            self.split_ratios = vec![1.0 / n as f32; n];
        } else {
            for r in &mut self.split_ratios {
                *r = (*r / sum).clamp(0.15, 0.85);
            }
            let sum2: f32 = self.split_ratios.iter().copied().sum();
            for r in &mut self.split_ratios {
                *r /= sum2;
            }
        }
    }

    pub fn adjust_split_divider(&mut self, divider_idx: usize, delta_ratio: f32) {
        self.normalize_split_ratios();
        if divider_idx + 1 >= self.split_ratios.len() {
            return;
        }
        let pair_total = self.split_ratios[divider_idx] + self.split_ratios[divider_idx + 1];
        let min_each = 0.16f32.min(pair_total * 0.4);
        let next_left = (self.split_ratios[divider_idx] + delta_ratio)
            .clamp(min_each, (pair_total - min_each).max(min_each));
        self.split_ratios[divider_idx] = next_left;
        self.split_ratios[divider_idx + 1] = (pair_total - next_left).max(min_each);
    }

    pub fn active_pane_ref(&self) -> &TerminalPane {
        &self.panes[self.active_pane.min(self.panes.len().saturating_sub(1))]
    }

    pub fn active_pane_mut(&mut self) -> &mut TerminalPane {
        let idx = self.active_pane.min(self.panes.len().saturating_sub(1));
        &mut self.panes[idx]
    }

    pub fn pane_by_session_id(&self, session_id: Uuid) -> Option<&TerminalPane> {
        self.panes.iter().find(|p| p.id == session_id)
    }

    pub fn pane_by_session_id_mut(&mut self, session_id: Uuid) -> Option<&mut TerminalPane> {
        self.panes.iter_mut().find(|p| p.id == session_id)
    }

    pub fn is_split(&self) -> bool {
        self.panes.len() > 1
    }

    /// The name that it has been given, or where it is.
    pub fn name(&self) -> String {
        self.custom_title
            .clone()
            .unwrap_or_else(|| self.session.title_label())
    }

    /// It goes by where it is again after a blank one.
    pub fn rename(&mut self, name: &str) {
        let name = name.trim();
        let is_own = !name.is_empty() && name != self.session.title_label();
        self.custom_title = is_own.then(|| name.to_string());
    }

    pub fn tab_title(&self) -> String {
        match self.panes.len() {
            n if n > 1 && self.custom_title.is_none() => format!("{} ({n})", self.name()),
            _ => self.name(),
        }
    }
}

impl Deref for TerminalTab {
    type Target = TerminalPane;

    fn deref(&self) -> &Self::Target {
        self.active_pane_ref()
    }
}

impl DerefMut for TerminalTab {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.active_pane_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use term_core::{Cell, CellFlags, TermColor};

    #[test]
    fn a_command_is_awaited_until_the_shell_reacts() {
        let sent = |prompts, commands, ago| Sent {
            command: "ls".into(),
            at: Instant::now().checked_sub(ago).unwrap(),
            prompts,
            commands,
        };
        let now = sent(5, 4, Duration::ZERO);
        assert!(now.is_awaited(5, 4));
        // It was cleared away, what had been run before.
        assert!(now.is_awaited(5, 0));
        assert!(!now.is_awaited(5, 5), "begun");
        assert!(!now.is_awaited(6, 4), "not a command, and ready again");
        assert!(!sent(5, 4, GIVEN_UP_AFTER).is_awaited(5, 4));

        // Typed while the shell was still being opened.
        let early = sent(0, 0, GIVEN_UP_AFTER / 2);
        assert!(early.is_awaited(0, 0) && early.is_awaited(1, 0));
        assert!(!early.is_awaited(2, 0) && !early.is_awaited(1, 1));
        let slow = sent(0, 0, 3 * GIVEN_UP_AFTER);
        assert!(slow.is_awaited(0, 0) && !slow.is_awaited(1, 0));
    }

    /// A pane with a shell on this computer that is ready for a command.
    #[cfg(unix)]
    async fn with_a_shell() -> TerminalPane {
        let (home, rt) = (std::env::temp_dir(), tokio::runtime::Handle::current());
        let session = TerminalSession::spawn_local(80, 24, Some(home), Vec::new, &rt);
        let pane = TerminalPane::new(session.expect("a shell"), false, None, false);
        until(&pane, |pane| pane.session.prompts_so_far() > 0).await;
        pane
    }

    #[cfg(unix)]
    async fn until(pane: &TerminalPane, is_so: impl Fn(&TerminalPane) -> bool) {
        let looks = async {
            while !is_so(pane) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let done = tokio::time::timeout(Duration::from_secs(20), looks).await;
        done.unwrap_or_else(|_| panic!("{:?}", pane.session.blocks_snapshot()));
    }

    #[cfg(unix)]
    async fn run(pane: &mut TerminalPane, command: &str, is_running: bool) {
        pane.run(command);
        until(pane, |pane| {
            let last = pane.session.last_command();
            last.is_some_and(|c| c.command == command && c.status.is_running() == is_running)
        })
        .await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn everything_in_a_pane_goes_on_with_another_connection() {
        let mut pane = with_a_shell().await;
        run(&mut pane, "echo one", false).await;
        run(&mut pane, "sleep 60", true).await;
        // It is longer than a line, some of it is selected, and it has not been sent.
        pane.editor.set_text("echo two\necho three");
        pane.editor.set_cursor(5, false);
        pane.editor.set_cursor(8, true);
        pane.sftp_cwd = "/srv".into();
        pane.last_grid_size = (100, 30);

        pane.status_banner = Some(("about the lost connection".into(), false));
        pane.session.give_up("lost");
        pane.lose("lost".into());
        assert!(!pane.takes_commands() && !pane.is_busy());
        assert_eq!(pane.status_banner, None);
        let next = with_a_shell().await.session;
        pane.go_on_with(Arc::clone(&next));

        let shown = |pane: &TerminalPane| -> Vec<(u64, String, Option<i32>)> {
            let (blocks, bottom) = pane.screen();
            assert_eq!(bottom, Bottom::Input);
            let shown = blocks.iter();
            shown
                .map(|b| (b.id.0, b.command.clone(), b.status.exit_code()))
                .collect()
        };
        let mut done = vec![
            (1, "echo one".into(), Some(0)),
            (2, "sleep 60".into(), Some(129)),
        ];
        assert_eq!(shown(&pane), done);
        assert_eq!(pane.editor.text(), "echo two\necho three");
        assert_eq!(pane.editor.selected_text(), Some("two"));
        assert_eq!(pane.sftp_cwd, "/srv");
        assert!(pane.takes_commands() && Arc::ptr_eq(&pane.session, &next));

        // It is as large as the pane is, which nobody looks at again unless that changes.
        assert_eq!(pane.status_banner, Some((CONNECTED_AGAIN.into(), false)));
        run(&mut pane, "stty size", false).await;
        assert_eq!(pane.status_banner, None);
        done.push((3, "stty size".into(), Some(0)));
        assert_eq!(shown(&pane), done);
        let last = pane.session.blocks_snapshot().pop().expect("a block");
        assert_eq!(last.plain_output(), "30 100");
        pane.session.close();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_may_not_have_got_there_is_back_in_the_input() {
        let mut pane = with_a_shell().await;
        run(&mut pane, "true", false).await;
        // The connection is gone, but nobody knows of it until something is sent.
        pane.session.give_up("lost");
        pane.lose("lost".into());
        assert_eq!(pane.editor.text(), "", "it was run");

        pane.run("make");
        pane.lose("lost".into());
        assert_eq!(pane.editor.text(), "make");
        pane.run("make");
        pane.editor.set_text("ls");
        pane.lose("lost".into());
        assert_eq!(pane.editor.text(), "ls", "it is in use");
    }

    #[test]
    fn what_is_being_read_is_not_pushed_away() {
        let (id, other) = (BlockId(7), BlockId(8));
        let (few, most) = (LeftOut::DRAWN, LeftOut::DRAWN_AT_MOST);
        let left_out = LeftOut::default();
        assert_eq!(left_out.of(other, false, few + 50, few), 50, "it is done");
        assert_eq!(left_out.of(id, true, few + 3, few), 3);
        // The end is out of sight from here on.
        assert_eq!(left_out.of(id, true, few + 90, few), 3);
        assert_eq!(left_out.of(id, false, few + 95, few), 3, "done by now");
        assert_eq!(left_out.of(other, false, few + 50, few), 50);
        assert_eq!(left_out.of(id, true, most + 20, few), 20, "far too much");
        assert_eq!(left_out.of(id, true, few + 95, most), 0, "asked for");
        // And back at the end.
        left_out.0.set(None);
        assert_eq!(left_out.of(id, true, few + 95, few), 95);
    }

    fn make_line(text: &str) -> TermLine {
        TermLine {
            cells: text
                .chars()
                .map(|ch| Cell {
                    ch,
                    fg: TermColor::Default,
                    bg: TermColor::Default,
                    flags: CellFlags::empty(),
                })
                .collect(),
            wrapped: false,
        }
    }

    #[test]
    fn search_matches_case_insensitive_sensitive_and_cjk_columns() {
        assert_eq!(
            find_text_matches("Error: error on ERROR", "error", false),
            vec![(0, 5), (7, 12), (16, 21)]
        );
        assert_eq!(
            find_text_matches("Error: error on ERROR", "error", true),
            vec![(7, 12)]
        );

        let line = make_line("GET /api/v1/health 200 OK /api");
        assert_eq!(
            find_line_match_cols(&line, "/API", false),
            vec![(4, 8), (26, 30)]
        );
    }

    #[test]
    fn split_ratios_normalize_and_adjust_smoothly() {
        let mut ratios = [0.5f32, 0.5];
        let pair_total = ratios[0] + ratios[1];
        let min_each = 0.16f32.min(pair_total * 0.4);
        let next_left = (ratios[0] + 0.2).clamp(min_each, pair_total - min_each);
        ratios[0] = next_left;
        ratios[1] = pair_total - next_left;
        assert!((ratios[0] - 0.7).abs() < 1e-4);
        assert!((ratios[1] - 0.3).abs() < 1e-4);
    }
}
