use std::sync::{Arc, OnceLock};
use std::time::Instant;

use chrono::{DateTime, Local};

use crate::cell::{TermLine, drop_blank_end, lines_to_text};
use crate::grid::TerminalGrid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockStatus {
    Running,
    Completed { exit_code: i32, duration_ms: u64 },
}

impl BlockStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, BlockStatus::Running)
    }

    pub fn exit_code(&self) -> Option<i32> {
        match self {
            BlockStatus::Running => None,
            BlockStatus::Completed { exit_code, .. } => Some(*exit_code),
        }
    }

    pub fn duration_ms(&self) -> Option<u64> {
        match self {
            BlockStatus::Running => None,
            BlockStatus::Completed { duration_ms, .. } => Some(*duration_ms),
        }
    }
}

/// What a command has printed.
#[derive(Clone, Debug)]
struct Printed {
    /// Shared with everyone who shows them.
    lines: Arc<Vec<TermLine>>,
    /// Where it goes on: the line, which can be the one after the last, the column, and whether the
    /// program wants the cursor to be seen there. `None` once it is done.
    cursor: Option<(usize, usize, bool)>,
}

impl Printed {
    fn so_far(grid: &TerminalGrid) -> Self {
        let (mut lines, (row, col)) = grid.snapshot_with_cursor();
        drop_blank_end(&mut lines);
        Self {
            lines: Arc::new(lines),
            cursor: Some((row, col, grid.cursor_visible)),
        }
    }
}

#[derive(Clone, Debug)]
enum Output {
    /// Still running: a live grid, and what was in it the last time someone asked.
    Live(Box<TerminalGrid>, OnceLock<Printed>),
    /// Finished, or as it was at one moment.
    Fixed(Printed),
}

/// A single Warp-style command + output block. Cloning a finished one, or a [`Self::snapshot`], is
/// cheap no matter how much it has printed.
#[derive(Clone, Debug)]
pub struct Block {
    pub id: BlockId,
    pub command: String,
    pub cwd: String,
    pub user: String,
    pub host: String,
    pub git_branch: Option<String>,
    pub is_remote: bool,
    pub started_at: DateTime<Local>,
    /// Since when it has been among the others on screen: since it began, or since it gave back the
    /// screen that it had all to itself.
    pub shown_since: Instant,
    pub status: BlockStatus,
    pub collapsed: bool,
    pub bookmarked: bool,
    output: Output,
}

/// What there is to say about a command where its output is not shown.
#[derive(Clone, Debug)]
pub struct CommandSummary {
    pub command: String,
    pub started_at: DateTime<Local>,
    pub status: BlockStatus,
}

impl Block {
    pub fn summary(&self) -> CommandSummary {
        CommandSummary {
            command: self.command.clone(),
            started_at: self.started_at,
            status: self.status.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: BlockId,
        command: String,
        cwd: String,
        user: String,
        host: String,
        git_branch: Option<String>,
        is_remote: bool,
        cols: usize,
        rows: usize,
    ) -> Self {
        Self {
            id,
            command,
            cwd,
            user,
            host,
            git_branch,
            is_remote,
            started_at: Local::now(),
            shown_since: Instant::now(),
            status: BlockStatus::Running,
            collapsed: false,
            bookmarked: false,
            output: Output::Live(
                Box::new(TerminalGrid::new(cols, rows, 5_000)),
                OnceLock::new(),
            ),
        }
    }

    /// The grid a running command prints into; `None` once it is done.
    pub(crate) fn live_grid(&mut self) -> Option<&mut TerminalGrid> {
        match &mut self.output {
            Output::Live(grid, printed) => {
                printed.take();
                Some(grid)
            }
            Output::Fixed(_) => None,
        }
    }

    /// The block as it is right now, without the live grid.
    pub fn snapshot(&self) -> Self {
        Self {
            id: self.id,
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            user: self.user.clone(),
            host: self.host.clone(),
            git_branch: self.git_branch.clone(),
            is_remote: self.is_remote,
            started_at: self.started_at,
            shown_since: self.shown_since,
            status: self.status.clone(),
            collapsed: self.collapsed,
            bookmarked: self.bookmarked,
            output: Output::Fixed(self.printed().clone()),
        }
    }

    pub fn finish(&mut self, exit_code: i32) -> u64 {
        let now = Local::now();
        let duration_ms = (now - self.started_at).num_milliseconds().max(0) as u64;
        self.status = BlockStatus::Completed {
            exit_code,
            duration_ms,
        };
        if let Output::Live(grid, _) = &self.output {
            let mut lines = grid.snapshot_lines(true);
            lines.iter_mut().for_each(TermLine::shrink);
            self.output = Output::Fixed(Printed {
                lines: Arc::new(lines),
                cursor: None,
            });
        }
        duration_ms
    }

    fn printed(&self) -> &Printed {
        match &self.output {
            Output::Live(grid, printed) => printed.get_or_init(|| Printed::so_far(grid)),
            Output::Fixed(printed) => printed,
        }
    }

    pub fn output_lines_arc(&self) -> Arc<Vec<TermLine>> {
        Arc::clone(&self.printed().lines)
    }

    /// Where the output of a running command goes on: the line, which can be the one after the last,
    /// the column, and whether the program wants the cursor to be seen there.
    pub fn cursor(&self) -> Option<(usize, usize, bool)> {
        self.printed().cursor
    }

    pub fn output_lines(&self) -> Vec<TermLine> {
        self.output_lines_arc().to_vec()
    }

    pub fn plain_output(&self) -> String {
        lines_to_text(&self.output_lines_arc())
    }

    /// Filter output lines case-insensitively by `query`.
    pub fn filtered_output_lines(&self, query: &str) -> Vec<TermLine> {
        let lines = self.output_lines();
        if query.is_empty() {
            return lines;
        }
        let needle = query.to_lowercase();
        lines
            .into_iter()
            .filter(|line| line.to_plain_text().to_lowercase().contains(&needle))
            .collect()
    }
}

/// Render a list of Warp-style [`Block`]s into a clean, structured Markdown troubleshooting report.
pub fn export_blocks_markdown(session_title: &str, host_label: &str, blocks: &[Block]) -> String {
    let now = Local::now().format("%Y-%m-%d %H:%M:%S");
    let mut md = String::new();
    md.push_str(&format!("# 终端排障报告 — {session_title}\n\n"));
    md.push_str(&format!("- **主机**：`{host_label}`\n"));
    md.push_str(&format!("- **导出时间**：{now}\n"));
    md.push_str(&format!("- **命令块数量**：{}\n\n---\n\n", blocks.len()));

    for (idx, b) in blocks.iter().enumerate() {
        let status_str = match b.status {
            BlockStatus::Running => "运行中".to_string(),
            BlockStatus::Completed {
                exit_code: 0,
                duration_ms,
            } => format!("成功 (exit 0 · {:.2}s)", duration_ms as f64 / 1000.0),
            BlockStatus::Completed {
                exit_code,
                duration_ms,
            } => format!(
                "失败 (exit {exit_code} · {:.2}s)",
                duration_ms as f64 / 1000.0
            ),
        };
        let ts = b.started_at.format("%H:%M:%S");
        md.push_str(&format!(
            "## {}. `{}`\n\n- **时间**：{} · **目录**：`{}` · **状态**：{}\n\n```sh\n{}\n```\n\n",
            idx + 1,
            b.command.lines().next().unwrap_or(&b.command),
            ts,
            b.cwd,
            status_str,
            b.command
        ));
        let out = b.plain_output();
        if !out.trim().is_empty() {
            md.push_str("```text\n");
            md.push_str(out.trim_end());
            md.push_str("\n```\n\n");
        }
    }
    md
}
