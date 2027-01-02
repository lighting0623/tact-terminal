use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use parking_lot::Mutex;

use crate::dialect::Dialect;
use crate::history::HistoryStore;
use crate::parser::parse_completion_context;
use crate::paths::{is_drive, is_windows_path, join_path, split_root};
use crate::powershell;
use crate::provider::CompletionEnv;
use crate::specs::{CommandSpec, GeneratorKind, OptionSpec, SpecRegistry, SubcommandSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Command,
    Subcommand,
    Option,
    Directory,
    File,
    Branch,
    Container,
    Service,
    Host,
    History,
    Dynamic,
}

impl CompletionKind {
    pub fn icon_glyph(self) -> &'static str {
        match self {
            CompletionKind::Command => "⌘",
            CompletionKind::Subcommand => "↳",
            CompletionKind::Option => "⚑",
            CompletionKind::Directory => "▸",
            CompletionKind::File => "·",
            CompletionKind::Branch => "⎇",
            CompletionKind::Container => "◫",
            CompletionKind::Service => "⚙",
            CompletionKind::Host => "☁",
            CompletionKind::History => "↺",
            CompletionKind::Dynamic => "⚡",
        }
    }

    pub fn icon_tag(self) -> &'static str {
        match self {
            CompletionKind::Command => "命令",
            CompletionKind::Subcommand => "子命令",
            CompletionKind::Option => "参数",
            CompletionKind::Directory => "目录",
            CompletionKind::File => "文件",
            CompletionKind::Branch => "分支",
            CompletionKind::Container => "容器",
            CompletionKind::Service => "服务",
            CompletionKind::Host => "主机",
            CompletionKind::History => "历史",
            CompletionKind::Dynamic => "动态",
        }
    }

    fn base_priority(self) -> u32 {
        match self {
            CompletionKind::Subcommand => 95,
            CompletionKind::Branch
            | CompletionKind::Container
            | CompletionKind::Service
            | CompletionKind::Host => 90,
            CompletionKind::Directory => 75,
            CompletionKind::File => 68,
            CompletionKind::Command => 65,
            CompletionKind::Dynamic => 60,
            CompletionKind::History => 58,
            // Without a `-` typed they are only there to be found, after everything else.
            CompletionKind::Option => 50,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    /// What takes the place of the word being typed. For a directory it ends with a slash, the way it
    /// leans there; the space that separates any other word from the next one is not part of it.
    pub insert_text: String,
    pub description: String,
    pub kind: CompletionKind,
    pub matched_indices: Vec<usize>,
    pub score: u32,
    /// When true, replaces the entire input line (used for full-command history items).
    pub replaces_whole_line: bool,
}

impl CompletionItem {
    /// `line` with this candidate in place of `range`, and where the cursor ends up.
    pub fn applied_to(&self, line: &str, range: &Range<usize>) -> (String, usize) {
        if self.replaces_whole_line {
            return (self.insert_text.clone(), self.insert_text.len());
        }
        let (before, after) = (&line[..range.start], &line[range.end..]);
        (
            format!("{before}{}{after}", self.insert_text),
            before.len() + self.insert_text.len(),
        )
    }

    pub fn is_dir(&self) -> bool {
        self.kind == CompletionKind::Directory
    }
}

/// A possible candidate, before it is known whether it fits what has been typed.
struct Raw {
    label: String,
    /// `None` when it is the same as the label.
    insert: Option<String>,
    description: Cow<'static, str>,
    kind: CompletionKind,
    boost: u32,
    replaces_whole_line: bool,
}

impl Raw {
    fn new(
        label: impl Into<String>,
        description: impl Into<Cow<'static, str>>,
        kind: CompletionKind,
    ) -> Self {
        Self {
            label: label.into(),
            insert: None,
            description: description.into(),
            kind,
            boost: 0,
            replaces_whole_line: false,
        }
    }

    fn inserting(mut self, text: String) -> Self {
        self.insert = Some(text);
        self
    }

    fn boosted(mut self, boost: u32) -> Self {
        self.boost = boost;
        self
    }

    fn whole_line(mut self) -> Self {
        self.replaces_whole_line = true;
        self
    }
}

#[derive(Clone, Debug)]
pub struct CompletionResult {
    pub replace_range: Range<usize>,
    pub items: Vec<CompletionItem>,
    /// Picking a candidate would be a guess: nothing of the command has been typed yet, or the
    /// letters typed are merely scattered over the candidates.
    pub guess: bool,
    /// The command takes nothing after the word being completed.
    pub last_word: bool,
    /// There could be more, but it would have taken a command on a host that records it.
    pub is_partial: bool,
    /// True when the active command spec explicitly takes filesystem paths (e.g. `cat`, `cd`,
    /// `vim`, `ls`) or the typed token itself is a path.
    pub expects_path: bool,
    /// True when `collect_paths` actually obtained a real directory listing from `CompletionEnv`.
    pub path_dir_listed: bool,
    /// Optional inline ghost-text full command preview derived from the top candidate.
    pub inline_preview: Option<String>,
}

/// Enough to step through any list a person would step through.
const MAX_CANDIDATES: usize = 200;
/// Commands with a description of their own come before the other executables.
const CURATED_BOOST: u32 = 35;

/// Warp-inspired smart completion engine combining rich Chinese command specs,
/// local/remote SFTP path completion, dynamic async generators, SQLite history
/// suggestions, command validity checking, and `nucleo-matcher` fuzzy ranking.
pub struct CompletionEngine {
    registry: SpecRegistry,
    /// What PowerShell brings along, by names in small letters.
    cmdlets: HashMap<String, CommandSpec>,
    known_commands: Mutex<HashSet<String>>,
}

impl Default for CompletionEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl CompletionEngine {
    pub fn new() -> Self {
        let registry = SpecRegistry::with_builtins();
        let known = collect_initial_known_commands(&registry);
        Self {
            registry,
            cmdlets: powershell::specs(),
            known_commands: Mutex::new(known),
        }
    }

    /// Learn which commands exist here, so that they are recognized from the first keystroke on.
    pub async fn learn_commands(&self, env: &Arc<dyn CompletionEnv>) -> Vec<String> {
        let bins = env.list_path_executables().await.unwrap_or_default();
        let mut known = self.known_commands.lock();
        for bin in &bins {
            if !known.contains(bin) {
                known.insert(bin.clone());
            }
        }
        bins
    }

    /// Synchronously find byte ranges of unrecognized command tokens in `input`
    /// (used to render Warp's red dashed underline under typos / partial commands like `doc`).
    pub fn find_invalid_command_ranges(&self, input: &str, dialect: Dialect) -> Vec<Range<usize>> {
        let known = self.known_commands.lock();
        let sign = dialect.escape_sign() as u8;
        let bytes = input.as_bytes();
        let len = bytes.len();
        let mut ranges = Vec::new();
        let mut i = 0usize;
        let mut expecting_cmd = true;
        let mut in_single = false;
        let mut in_double = false;

        while i < len {
            let b = bytes[i];
            if in_single {
                if b == b'\'' {
                    in_single = false;
                }
                i += 1;
                continue;
            }
            if in_double {
                if b == sign && i + 1 < len {
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    in_double = false;
                }
                i += 1;
                continue;
            }

            if b.is_ascii_whitespace() {
                if b == b'\n' {
                    expecting_cmd = true;
                }
                i += 1;
                continue;
            }

            // Shell comment stops parsing for the rest of the line
            if b == b'#' && expecting_cmd {
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                expecting_cmd = true;
                continue;
            }

            // Separators that start a new command segment
            if b == b'|' || b == b';' || b == b'&' {
                if i + 1 < len && bytes[i + 1] == b {
                    i += 2;
                } else {
                    i += 1;
                }
                expecting_cmd = true;
                continue;
            }

            // Scan a single shell token
            let start = i;
            while i < len {
                let c = bytes[i];
                if c == b'\'' {
                    in_single = true;
                    i += 1;
                    break;
                }
                if c == b'"' {
                    in_double = true;
                    i += 1;
                    break;
                }
                if c == sign && i + 1 < len {
                    i += 2;
                    continue;
                }
                if c.is_ascii_whitespace() || c == b'|' || c == b';' || c == b'&' {
                    break;
                }
                i += 1;
            }

            let tok = &input[start..i];
            if !expecting_cmd || tok.is_empty() {
                continue;
            }

            // Leading `KEY=VALUE` environment assignment keeps expecting a command next
            if is_env_assignment(tok) {
                continue;
            }

            // Command wrapper keywords (`sudo`, `env`, `nohup`, `time`, ...) expect a real command next
            if matches!(
                tok,
                "sudo" | "env" | "time" | "nohup" | "command" | "builtin" | "exec" | "doas" | "!"
            ) {
                continue;
            }

            // Paths, variables, subshells, quotes, or flags are not flagged as unknown commands
            let skip_validation = tok.starts_with('/')
                || tok.starts_with("./")
                || tok.starts_with("../")
                || tok.starts_with("~/")
                || tok.starts_with(['$', '(', '{', '}', ')', '\'', '"', '-']);
            let is_known = known.contains(tok)
                || (dialect == Dialect::PowerShell && means_something_to_powershell(tok, &known));

            if !skip_validation && !is_known {
                ranges.push(start..i);
            }
            expecting_cmd = false;
        }

        ranges
    }

    /// What is known about the command `name`.
    fn spec_of(&self, name: &str, dialect: Dialect) -> Option<&CommandSpec> {
        let cmdlet = match dialect {
            Dialect::PowerShell => self.cmdlets.get(&name.to_ascii_lowercase()),
            _ => None,
        };
        cmdlet.or_else(|| self.registry.get(name))
    }

    pub async fn complete(
        &self,
        input: &str,
        cursor: usize,
        cwd: &str,
        env: &Arc<dyn CompletionEnv>,
    ) -> CompletionResult {
        self.complete_with_history(input, cursor, cwd, "local", None, env)
            .await
    }

    pub async fn complete_with_history(
        &self,
        input: &str,
        cursor: usize,
        cwd: &str,
        host_key: &str,
        history: Option<&Arc<HistoryStore>>,
        env: &Arc<dyn CompletionEnv>,
    ) -> CompletionResult {
        let cursor = cursor.min(input.len());
        let dialect = env.dialect();
        let mut ctx = parse_completion_context(input, cursor, dialect);
        let mut typed = &input[ctx.replace_range.clone()];
        let half_width;
        if means_home(typed, cwd, env).await {
            half_width = typed.replacen('～', "~", 1);
            typed = &half_width;
            ctx.current_token = ctx.current_token.replacen('～', "~", 1);
        }
        let mut raw: Vec<Raw> = Vec::new();
        let mut expects_path = false;
        let mut path_dir_listed = false;
        // Candidates for the whole line would throw away anything else that is on it.
        let history = history.filter(|_| {
            cursor == input.len() && !input[..ctx.replace_range.start].contains(CLAUSE_SEPARATORS)
        });

        // What looks like a path is completed as one everywhere.
        let is_path = dialect.is_way(&ctx.current_token);
        if ctx.is_command_position {
            if is_path {
                expects_path = true;
                path_dir_listed |= self
                    .collect_paths(typed, &ctx.current_token, cwd, false, env, &mut raw)
                    .await;
            } else {
                if let Some(hist) = history
                    && input.trim().is_empty()
                {
                    // Nothing typed at all: what was run here last is the best offer.
                    raw.extend(
                        hist.recent_commands(Some(host_key), 8)
                            .into_iter()
                            .map(|cmd| {
                                Raw::new(cmd, "最近使用", CompletionKind::History)
                                    .boosted(200)
                                    .whole_line()
                            }),
                    );
                }
                let bins = self.learn_commands(env).await;
                let described = |spec: &CommandSpec| {
                    let (name, about) = (spec.name.clone(), spec.description.clone());
                    Raw::new(name, about, CompletionKind::Command).boosted(CURATED_BOOST)
                };
                // 1. Built-in spec commands with rich Chinese descriptions
                if dialect == Dialect::PowerShell {
                    raw.extend(self.cmdlets.values().map(described));
                    // Most of the others are only there where somebody has installed them.
                    let is_here = |spec: &&CommandSpec| {
                        bins.iter().any(|bin| bin.eq_ignore_ascii_case(&spec.name))
                    };
                    raw.extend(self.registry.all_commands().filter(is_here).map(described));
                } else {
                    raw.extend(self.registry.all_commands().map(described));
                }
                // 2. PATH executables (local or remote)
                raw.extend(
                    bins.into_iter()
                        .map(|bin| Raw::new(bin, "系统可执行命令", CompletionKind::Command)),
                );
                // 3. Whole command lines from the history that start like this
                if ctx.replace_range.start == 0 {
                    raw.extend(history_lines(history, input, cwd, host_key, 5));
                }
            }
        } else if let Some(cmd_name) = ctx.command.as_deref() {
            let mut active_options: Vec<&OptionSpec> = Vec::new();
            let mut active_subcommands: Vec<&SubcommandSpec> = Vec::new();
            let mut active_generator: Option<GeneratorKind> = None;

            if let Some(spec) = self.spec_of(cmd_name, dialect) {
                active_options.extend(spec.options.iter());
                active_generator = spec.arg_generator.clone();

                let mut cur_subs = &spec.subcommands;
                for arg in &ctx.args_before {
                    if arg.starts_with('-') {
                        continue;
                    }
                    if let Some(found) = cur_subs.iter().find(|s| s.name == *arg) {
                        // What belongs to the subcommand comes before the general options.
                        active_options.splice(0..0, found.options.iter());
                        if found.arg_generator.is_some() {
                            active_generator = found.arg_generator.clone();
                        }
                        cur_subs = &found.subcommands;
                    } else {
                        break;
                    }
                }
                if !cur_subs.is_empty() {
                    active_subcommands.extend(cur_subs.iter());
                }

                if let Some(prev) = ctx.args_before.last()
                    && let Some(opt) = active_options
                        .iter()
                        .find(|o| o.names.iter().any(|n| n == prev))
                    && let Some(g) = &opt.generator
                {
                    active_generator = Some(g.clone());
                }
            }

            if ctx.current_token.starts_with('-') {
                for o in &active_options {
                    raw.extend(o.names.iter().map(|name| {
                        Raw::new(name.clone(), o.description.clone(), CompletionKind::Option)
                    }));
                }
            } else {
                raw.extend(active_subcommands.iter().map(|sub| {
                    Raw::new(
                        sub.name.clone(),
                        sub.description.clone(),
                        CompletionKind::Subcommand,
                    )
                }));

                // Files are the fallback, but not where a subcommand has to stand.
                expects_path = is_path
                    || matches!(
                        active_generator,
                        Some(GeneratorKind::Files | GeneratorKind::Directories)
                    );
                if active_generator.is_none() && active_subcommands.is_empty() {
                    active_generator = Some(GeneratorKind::Files);
                }
                if let Some(kind) = &active_generator {
                    self.run_generator_kind(
                        kind,
                        typed,
                        &ctx.current_token,
                        cwd,
                        env,
                        &mut path_dir_listed,
                        &mut raw,
                    )
                    .await;
                }
                let has_paths = matches!(
                    active_generator,
                    Some(
                        GeneratorKind::Files
                            | GeneratorKind::Directories
                            | GeneratorKind::CargoTargets
                    )
                );
                if is_path && !has_paths {
                    path_dir_listed |= self
                        .collect_paths(typed, &ctx.current_token, cwd, false, env, &mut raw)
                        .await;
                }

                // Show useful flags alongside arguments when no subcommands apply
                if active_subcommands.is_empty() {
                    raw.extend(active_options.iter().filter_map(|o| {
                        let primary = o.names.last()?;
                        Some(
                            Raw::new(
                                o.names.join(" / "),
                                o.description.clone(),
                                CompletionKind::Option,
                            )
                            .inserting(primary.clone()),
                        )
                    }));
                }

                // For `ssh `, also include recent `ssh ...` commands from history!
                if cmd_name == "ssh" {
                    raw.extend(history_lines(history, input, cwd, host_key, 4));
                }
            }
        }

        let line = input.trim_start();
        let (fit, items) = rank_items(raw, &ctx.current_token, line, dialect, MAX_CANDIDATES);

        // Compute inline ghost-text preview from the highest-ranked prefix-matching candidate.
        // If the typed token already matches a candidate verbatim (e.g. `exit`, `ssh`, `ls`),
        // do not skip past it to preview an unrelated longer command like `exitsnoop-bpfcc`.
        let has_exact_match = !ctx.current_token.is_empty()
            && items
                .iter()
                .any(|cand| !cand.replaces_whole_line && cand.insert_text == ctx.current_token);
        let inline_preview = if cursor == input.len() && !has_exact_match {
            items
                .iter()
                .filter(|cand| !looked_up_by(cand.kind, &ctx.current_token, dialect).is_empty())
                .find_map(|cand| {
                    let (preview, _) = cand.applied_to(input, &ctx.replace_range);
                    (preview.starts_with(input) && preview.len() > input.len()).then_some(preview)
                })
        } else {
            None
        };

        CompletionResult {
            guess: fit == Fit::Scattered
                || (ctx.is_command_position && !is_path && fit >= Fit::Inside)
                || (ctx.is_command_position && ctx.current_token.is_empty()),
            last_word: ctx.command.as_deref().is_some_and(|name| {
                let takes =
                    |spec: &CommandSpec| spec.arg_generator == Some(GeneratorKind::Directories);
                matches!(name, "cd" | "pushd")
                    || (dialect == Dialect::PowerShell
                        && self.spec_of(name, dialect).is_some_and(takes))
            }),
            is_partial: env.left_out(),
            replace_range: ctx.replace_range,
            items,
            expects_path,
            path_dir_listed,
            inline_preview,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_generator_kind(
        &self,
        kind: &GeneratorKind,
        typed: &str,
        current_token: &str,
        cwd: &str,
        env: &Arc<dyn CompletionEnv>,
        path_dir_listed: &mut bool,
        out: &mut Vec<Raw>,
    ) {
        match kind {
            GeneratorKind::Files | GeneratorKind::CargoTargets => {
                *path_dir_listed |= self
                    .collect_paths(typed, current_token, cwd, false, env, out)
                    .await;
            }
            GeneratorKind::Directories => {
                *path_dir_listed |= self
                    .collect_paths(typed, current_token, cwd, true, env, out)
                    .await;
            }
            GeneratorKind::SshHosts => {
                let mut seen: HashSet<String> = HashSet::new();
                for (alias, detail) in env.ssh_hosts() {
                    if seen.insert(alias.clone()) {
                        out.push(Raw::new(alias, detail, CompletionKind::Host));
                    }
                }
                // Also include hosts from the active machine's own `~/.ssh/config` (crucial when
                // running nested `ssh <Tab>` from inside a remote Linux server).
                let remote_cfg_hosts = lines_of(
                    "awk '/^[[:space:]]*[Hh][Oo][Ss][Tt][[:space:]]+/{for(i=2;i<=NF;i++) if($i !~ /[*?!]/) print $i}' ~/.ssh/config 2>/dev/null | head -n 60",
                    cwd,
                    env,
                )
                .await;
                for alias in remote_cfg_hosts {
                    if seen.insert(alias.clone()) {
                        out.push(Raw::new(
                            alias,
                            "当前主机 ~/.ssh/config",
                            CompletionKind::Host,
                        ));
                    }
                }
            }
            GeneratorKind::GitBranches => {
                let lines = lines_of(
                    "git branch -a --format='%(refname:short)' 2>/dev/null | head -n 50",
                    cwd,
                    env,
                )
                .await;
                for b in lines {
                    out.push(Raw::new(b.clone(), "Git 分支", CompletionKind::Branch));
                }
            }
            GeneratorKind::GitRemotes => {
                let lines = lines_of("git remote 2>/dev/null", cwd, env).await;
                for r in lines {
                    out.push(Raw::new(r.clone(), "Git 远程仓库", CompletionKind::Branch));
                }
            }
            GeneratorKind::DockerContainers => {
                let lines = lines_of("docker ps -a --format '{{.Names}}\t{{.Image}} ({{.Status}})' 2>/dev/null | head -n 40", cwd, env).await;
                for line in lines {
                    let (name, desc) = line.split_once('\t').unwrap_or((&line, "Docker 容器"));
                    out.push(Raw::new(
                        name.to_string(),
                        desc.to_string(),
                        CompletionKind::Container,
                    ));
                }
            }
            GeneratorKind::DockerImages => {
                let lines = lines_of("docker images --format '{{.Repository}}:{{.Tag}}\t{{.Size}}' 2>/dev/null | head -n 40", cwd, env).await;
                for line in lines {
                    let (name, desc) = line.split_once('\t').unwrap_or((&line, "Docker 镜像"));
                    out.push(Raw::new(
                        name.to_string(),
                        desc.to_string(),
                        CompletionKind::Container,
                    ));
                }
            }
            GeneratorKind::SystemctlUnits => {
                let lines = lines_of("systemctl list-units --type=service --all --no-legend --no-pager 2>/dev/null | awk '{print $1 \"\\t\" $4}' | head -n 60", cwd, env).await;
                for line in lines {
                    let (unit, desc) = line.split_once('\t').unwrap_or((&line, "系统服务"));
                    out.push(Raw::new(
                        unit.to_string(),
                        format!("系统服务 · {desc}"),
                        CompletionKind::Service,
                    ));
                }
            }
            GeneratorKind::KubectlPods => {
                let lines = lines_of("kubectl get pods --no-headers 2>/dev/null | awk '{print $1 \"\\t\" $3}' | head -n 50", cwd, env).await;
                for line in lines {
                    let (pod, status) = line.split_once('\t').unwrap_or((&line, "Pod"));
                    out.push(Raw::new(
                        pod.to_string(),
                        format!("Pod · {status}"),
                        CompletionKind::Container,
                    ));
                }
            }
            GeneratorKind::KubectlNamespaces => {
                let lines = lines_of("kubectl get ns -o custom-columns=NAME:.metadata.name --no-headers 2>/dev/null | head -n 40", cwd, env).await;
                for ns in lines {
                    out.push(Raw::new(ns.clone(), "命名空间", CompletionKind::Dynamic));
                }
            }
            GeneratorKind::Processes => {
                let lines = lines_of(
                    "ps -eo pid,comm 2>/dev/null | tail -n +2 | head -n 40",
                    cwd,
                    env,
                )
                .await;
                for line in lines {
                    let mut parts = line.split_whitespace();
                    if let Some(pid) = parts.next() {
                        let comm = parts.collect::<Vec<_>>().join(" ");
                        out.push(Raw::new(pid.to_string(), comm, CompletionKind::Dynamic));
                    }
                }
            }
        }
    }

    /// Names in the directory that `token` points into. `typed` is the same word as it stands in the
    /// line, quoting included. Returns `true` when `env.list_dir` succeeded.
    async fn collect_paths(
        &self,
        typed: &str,
        token: &str,
        cwd: &str,
        dirs_only: bool,
        env: &Arc<dyn CompletionEnv>,
        out: &mut Vec<Raw>,
    ) -> bool {
        let dialect = env.dialect();
        let word = PathWord::new(typed, token, cwd, &env.home_dir(), dialect);
        let slash = word.slash;
        if word.partial == ".." {
            let above = format!("..{slash}");
            let insert = format!("{}{above}", word.prefix);
            out.push(Raw::new(above, "上级目录", CompletionKind::Directory).inserting(insert));
        }
        let Ok(entries) = env.list_dir(&word.dir).await else {
            return false;
        };

        let show_hidden = word.partial.starts_with('.');
        for entry in entries {
            if (!show_hidden && entry.name.starts_with('.'))
                || (dirs_only && !entry.is_dir)
                || entry.name.contains(char::is_control)
            {
                continue;
            }
            // A name like `-rf` on its own would be taken for an option.
            let mut insert = word.prefix.clone();
            if insert.is_empty() && entry.name.starts_with('-') {
                insert = format!(".{slash}");
            }
            insert += &dialect.escape(&entry.name);
            out.push(if entry.is_dir {
                let label = format!("{}{slash}", entry.name);
                insert.push(slash);
                Raw::new(label, "目录", CompletionKind::Directory).inserting(insert)
            } else {
                Raw::new(entry.name, "文件", CompletionKind::File).inserting(insert)
            });
        }
        true
    }
}

/// Whether `word` starts with a `～` that stands for `~`. Input methods for Chinese type it instead, and
/// it looks the same. But something here can also be called that.
async fn means_home(word: &str, cwd: &str, env: &Arc<dyn CompletionEnv>) -> bool {
    let word = word.trim_start_matches(['"', '\'']);
    let behind = word.strip_prefix('～');
    if !behind.is_some_and(|rest| rest.is_empty() || rest.starts_with(env.dialect().separators())) {
        return false;
    }
    let names = env.list_dir(cwd).await.unwrap_or_default();
    !names.iter().any(|entry| entry.name.starts_with('～'))
}

async fn lines_of(command: &str, cwd: &str, env: &Arc<dyn CompletionEnv>) -> Vec<String> {
    env.run_generator(command, cwd).await.unwrap_or_default()
}

/// Earlier command lines that go on after what has been typed.
fn history_lines(
    history: Option<&Arc<HistoryStore>>,
    line: &str,
    cwd: &str,
    host: &str,
    limit: usize,
) -> Vec<Raw> {
    history
        .map(|hist| hist.starting_with(line, cwd, host, limit))
        .unwrap_or_default()
        .into_iter()
        .map(|(command, host)| {
            Raw::new(command, format!("历史 · {host}"), CompletionKind::History).whole_line()
        })
        .collect()
}

/// Whether PowerShell takes `word` for a command or a value, given the names of the programs there are.
fn means_something_to_powershell(word: &str, programs: &HashSet<String>) -> bool {
    let is_value = word.starts_with(|ch: char| ch.is_ascii_digit() || "[@%?!+,".contains(ch));
    let endings = [".exe", ".cmd", ".bat", ".com", ".ps1"];
    let ending = endings.iter().find(|ending| {
        let start = word.len().checked_sub(ending.len());
        start
            .and_then(|at| word.get(at..))
            .is_some_and(|end| end.eq_ignore_ascii_case(ending))
    });
    let name = &word[..word.len() - ending.map_or(0, |ending| ending.len())];
    is_value
        || Dialect::PowerShell.is_way(word)
        || powershell::is_known(word)
        || programs
            .iter()
            .any(|program| program.eq_ignore_ascii_case(name))
}

/// What starts another command on the same line.
const CLAUSE_SEPARATORS: [char; 4] = ['|', ';', '&', '\n'];

/// A path that is being typed, split at its last slash.
struct PathWord {
    /// Everything up to the last slash as it has to stand in the line.
    prefix: String,
    /// The directory it means.
    dir: String,
    /// The start of the name that is being typed.
    partial: String,
    /// What to put behind a directory: the slash that has been typed, or else the usual one.
    slash: char,
}

impl PathWord {
    fn new(typed: &str, token: &str, cwd: &str, home: &str, dialect: Dialect) -> Self {
        let slashes = dialect.separators();
        let usual = dialect.slash_in(cwd);
        let all_in = |prefix: &str, dir: &str| Self {
            prefix: format!("{prefix}{usual}"),
            dir: dir.into(),
            partial: String::new(),
            slash: usual,
        };
        if token == "~" {
            return all_in(token, home);
        }
        if dialect.is_way(token) && is_drive(token) {
            return all_in(token, &join_path(token, ""));
        }
        let Some(end) = token.rfind(slashes) else {
            return Self {
                prefix: String::new(),
                dir: cwd.into(),
                partial: token.into(),
                slash: usual,
            };
        };
        let (typed_dir, partial) = token.split_at(end + 1);
        let slash = if typed_dir.ends_with('/') { '/' } else { '\\' };
        let at_home = behind_home(typed_dir, dialect);
        let dir = if let Some(rest) = at_home {
            join_path(home, rest)
        } else if is_windows_path(typed_dir) || (dialect.is_posix() && typed_dir.starts_with('/')) {
            typed_dir.to_string()
        } else if typed_dir.starts_with(slashes) {
            // On Windows this is the top of the drive one is on.
            join_path(&split_root(cwd).0, typed_dir.trim_start_matches(slashes))
        } else {
            join_path(cwd, typed_dir)
        };
        let prefix = match typed.rfind(slashes) {
            // Leave what has been typed alone, unless it is inside quotes that get lost.
            Some(end) if !typed.contains(['\'', '"']) => typed[..=end].to_string(),
            _ => match at_home {
                Some(rest) => dialect.escape(&format!("~{slash}{rest}")),
                None => dialect.escape(typed_dir),
            },
        };
        Self {
            prefix,
            dir,
            partial: partial.to_string(),
            slash,
        }
    }
}

/// What follows the home directory in a path that begins with it, in whatever way it is written.
fn behind_home(path: &str, dialect: Dialect) -> Option<&str> {
    let (first, rest) = path.split_once(dialect.separators())?;
    let is_home = match dialect {
        Dialect::PowerShell => ["~", "$home", "${home}", "$env:userprofile"]
            .contains(&first.to_ascii_lowercase().as_str()),
        _ => ["~", "$HOME", "${HOME}"].contains(&first),
    };
    is_home.then_some(rest)
}

/// How a candidate matches what has been typed, best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    Start,
    /// Matches at the start of a delimiter-separated word (e.g. `comp` in `docker-compose`),
    /// distinct from a mid-word substring like `his` in `run-this-one`.
    WordStart,
    Inside,
    Scattered,
}

/// Case-insensitive prefix / word-boundary / substring check for a `needle` that is already lower case.
fn fit_of(label: &str, needle: &str) -> Option<Fit> {
    if needle.is_empty() {
        return Some(Fit::Start);
    }
    let lowered;
    let hay = if label
        .bytes()
        .any(|b| b.is_ascii_uppercase() || !b.is_ascii())
    {
        lowered = label.to_lowercase();
        lowered.as_str()
    } else {
        label
    };
    let mut best: Option<Fit> = None;
    let mut offset = 0;
    while let Some(rel) = hay[offset..].find(needle) {
        let idx = offset + rel;
        if idx == 0 {
            return Some(Fit::Start);
        }
        let prev = hay.as_bytes()[idx - 1];
        if matches!(prev, b'-' | b'_' | b'/' | b'.' | b':' | b' ') {
            best = Some(Fit::WordStart);
        } else if best.is_none() {
            best = Some(Fit::Inside);
        }
        offset = idx + needle.len().max(1);
    }
    best
}

/// The part of `word` that a candidate of this kind is compared with: the last part for paths,
/// everything for the rest.
fn looked_up_by(kind: CompletionKind, word: &str, dialect: Dialect) -> &str {
    match kind {
        CompletionKind::Directory | CompletionKind::File => dialect.last_name(word),
        _ => word,
    }
}

/// Something to look for in the names of the candidates.
struct Needle<'a> {
    text: &'a str,
    lower: String,
    pattern: Pattern,
}

impl<'a> Needle<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            lower: text.to_lowercase(),
            pattern: Pattern::new(
                text,
                CaseMatching::Ignore,
                Normalization::Smart,
                AtomKind::Fuzzy,
            ),
        }
    }
}

/// Keep the candidates that fit `word` best and order them. As in fish, only the best kind of match
/// that occurs is offered: when something starts with what has been typed, candidates that merely
/// contain the same letters would only be in the way while stepping through the list.
fn rank_items(
    raw: Vec<Raw>,
    word: &str,
    line: &str,
    dialect: Dialect,
    limit: usize,
) -> (Fit, Vec<CompletionItem>) {
    let line_lower = line.to_lowercase();
    let name = Needle::new(looked_up_by(CompletionKind::File, word, dialect));
    let whole = Needle::new(word);
    let needle_for = |kind: CompletionKind| match kind {
        CompletionKind::Directory | CompletionKind::File => &name,
        _ => &whole,
    };
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();

    let mut best = Fit::Scattered;
    let mut fitting: Vec<(Fit, Raw)> = Vec::new();
    for cand in raw {
        let needle = needle_for(cand.kind);
        let fit = if cand.replaces_whole_line && cand.label.to_lowercase().starts_with(&line_lower)
        {
            Some(Fit::Start)
        } else {
            fit_of(&cand.label, &needle.lower).or_else(|| {
                // A host is just as well known by its address.
                (cand.kind == CompletionKind::Host && cand.description.contains(needle.text))
                    .then_some(Fit::Inside)
            })
        };
        let fit = match fit {
            Some(fit) => fit,
            None if best == Fit::Scattered
                && needle
                    .pattern
                    .score(Utf32Str::new(&cand.label, &mut buf), &mut matcher)
                    .is_some() =>
            {
                Fit::Scattered
            }
            None => continue,
        };
        if fit <= best {
            best = fit;
            fitting.push((fit, cand));
        }
    }

    let mut seen = HashSet::new();
    let mut indices = Vec::new();
    let mut items: Vec<_> = fitting
        .into_iter()
        .filter(|(fit, cand)| *fit == best && seen.insert(cand.label.clone()))
        .enumerate()
        .map(|(idx, (_, cand))| {
            let needle = needle_for(cand.kind);
            let mut score = cand.kind.base_priority() + cand.boost;
            indices.clear();
            if !needle.text.is_empty() {
                let hay = Utf32Str::new(&cand.label, &mut buf);
                score += needle
                    .pattern
                    .indices(hay, &mut matcher, &mut indices)
                    .unwrap_or_default();
                if cand.label.starts_with(needle.text) {
                    score += 20;
                }
                if cand
                    .label
                    .trim_end_matches(dialect.separators())
                    .eq_ignore_ascii_case(needle.text)
                {
                    score += 450;
                }
            }
            let tie = match cand.kind {
                // Already in a sensible order: the most common first, or the latest.
                CompletionKind::Subcommand | CompletionKind::Option | CompletionKind::History => {
                    (idx, String::new())
                }
                // From A to Z, with the shortest first while something is being looked for.
                _ if needle.text.is_empty() => (0, cand.label.to_lowercase()),
                _ => (cand.label.len(), cand.label.to_lowercase()),
            };
            let item = CompletionItem {
                insert_text: cand.insert.unwrap_or_else(|| cand.label.clone()),
                label: cand.label,
                description: cand.description.into_owned(),
                kind: cand.kind,
                matched_indices: indices.iter().map(|&i| i as usize).collect(),
                score,
                replaces_whole_line: cand.replaces_whole_line,
            };
            ((Reverse(score), item.kind as u8, tie), item)
        })
        .collect();
    items.sort_by(|(a, _), (b, _)| a.cmp(b));
    items.truncate(limit);
    (best, items.into_iter().map(|(_, item)| item).collect())
}

fn is_env_assignment(tok: &str) -> bool {
    let Some(eq) = tok.find('=') else {
        return false;
    };
    if eq == 0 {
        return false;
    }
    let key = &tok[..eq];
    key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !key.as_bytes()[0].is_ascii_digit()
}

fn collect_initial_known_commands(registry: &SpecRegistry) -> HashSet<String> {
    const BUILTINS_AND_COMMON: &[&str] = &[
        // POSIX / zsh / bash / fish builtins & keywords
        "cd",
        "echo",
        "pwd",
        "export",
        "unset",
        "alias",
        "unalias",
        "source",
        ".",
        "eval",
        "exec",
        "exit",
        "logout",
        "history",
        "jobs",
        "fg",
        "bg",
        "kill",
        "wait",
        "trap",
        "umask",
        "ulimit",
        "set",
        "shopt",
        "setopt",
        "unsetopt",
        "type",
        "which",
        "whence",
        "command",
        "builtin",
        "hash",
        "read",
        "printf",
        "test",
        "[",
        "[[",
        "true",
        "false",
        "return",
        "shift",
        "local",
        "declare",
        "typeset",
        "readonly",
        "let",
        "pushd",
        "popd",
        "dirs",
        "fc",
        "bind",
        "bindkey",
        "compgen",
        "complete",
        "times",
        "help",
        "clear",
        "if",
        "then",
        "else",
        "elif",
        "fi",
        "for",
        "while",
        "until",
        "do",
        "done",
        "case",
        "esac",
        "in",
        "function",
        "select",
        "time",
        "!",
        // Common Linux / macOS ops tools (also avoids false underlines on remote SSH Linux boxes)
        "apt",
        "apt-get",
        "dpkg",
        "yum",
        "dnf",
        "pacman",
        "apk",
        "systemctl",
        "service",
        "journalctl",
        "ufw",
        "iptables",
        "nft",
        "ip",
        "ss",
        "free",
        "lsblk",
        "fdisk",
        "lscpu",
        "dmesg",
        "crontab",
        "useradd",
        "usermod",
        "userdel",
        "groupadd",
        "passwd",
        "chown",
        "chmod",
        "su",
        "sudo",
        "nginx",
        "caddy",
        "haproxy",
        "supervisorctl",
        "pm2",
        "screen",
        "tmux",
        "htop",
        "btop",
        "top",
        "iotop",
        "ncdu",
        "lsof",
        "strace",
        "tcpdump",
        "dig",
        "nslookup",
        "ping",
        "traceroute",
        "mtr",
        "curl",
        "wget",
        "rsync",
        "scp",
        "sftp",
        "ssh",
        "ssh-keygen",
        "ssh-copy-id",
        "git",
        "docker",
        "docker-compose",
        "podman",
        "kubectl",
        "helm",
        "k9s",
    ];

    let mut set: HashSet<String> = BUILTINS_AND_COMMON
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for spec in registry.all_commands() {
        set.insert(spec.name.clone());
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for bin in crate::provider::executables_on(&path_var) {
            set.insert(bin);
        }
    }
    set
}
