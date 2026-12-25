//! What a new window shows until something is run in it: the hosts used last, the work that was
//! left undone, the commands used most and the folders worked in lately. In a window on a host it
//! is all about that host. A part that has nothing to show is not there, nor is one that the user
//! has turned off in the settings.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, TimeZone};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, IntoElement, MouseButton, MouseDownEvent, Stateful,
    Window, div, prelude::*, px,
};
use term_completer::{HistoryEntry, HistoryStore, Visit};
use term_core::{
    BlockId, BlockStatus, CommandRisk, ViewportMode, classify_command, classify_powershell,
    redact_sensitive,
};
use term_session::{FolderKind, look_at_folder};
use term_ssh::{HostProtocol, SshHostProfile, UnfinishedUpload, UploadPlan, format_human_size};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::host_list::{DEFAULT_GROUP, play_btn};
use crate::icons::{Icons, icon, make_tooltip};
use crate::modals::{ActiveModal, ConsentGate};
use crate::render_blocks::short_path;
use crate::settings::StartPart;
use crate::tab::{TerminalPane, TerminalTab};
use crate::theme::Theme;
use crate::ui;
use crate::upload_ui::PlannedUpload;
use crate::workspace::{UiEvent, WorkspaceView};

const MAX_W: f32 = 1010.0;
/// The same for a list that has neither another one beside it nor the hosts above it.
const LONE_LIST_MAX_W: f32 = 640.0;
const MARGIN: f32 = 24.0;
/// From here on the lists stand side by side.
const TWO_COLUMNS_W: f32 = 700.0;
const COLUMN_GAP: f32 = 23.0;
/// Between a part and the next one.
const PART_GAP: f32 = 26.0;
/// The name of a part with the space below it.
const TITLE_H: f32 = 32.0;
const HOST_H: f32 = 79.0;
const HOST_MIN_W: f32 = 188.0;
/// The card for a new host where it has a line of its own.
const NEW_HOST_LOW_H: f32 = 44.0;
const HOST_GAP: f32 = 10.0;
const UNDONE_H: f32 = 50.0;
const COMMAND_H: f32 = 42.0;
const FOLDER_H: f32 = 53.0;

const MOST_UNDONE: usize = 3;
const MOST_COMMANDS: usize = 8;
const MOST_FOLDERS: usize = 6;

const DAY: i64 = 24 * 60 * 60;
/// Nobody goes back to what went wrong before that.
const FAILURES_COUNT_FOR: i64 = 2 * DAY;
const COMMANDS_COUNT_FOR: i64 = 90 * DAY;

/// What the page of one host, or of this computer, is made of.
#[derive(Clone, Default)]
pub struct StartPage {
    /// Where the hosts were left, by their ids.
    visits: HashMap<String, Visit>,
    /// The same by their names, for the time when nobody took note of it.
    named_visits: HashMap<String, Visit>,
    uploads: Vec<UnfinishedUpload>,
    failures: Vec<HistoryEntry>,
    commands: Vec<(String, u32)>,
    folders: Vec<Folder>,
}

#[derive(Clone, Debug)]
struct Folder {
    path: String,
    at: i64,
    look: Look,
}

#[derive(Clone, Debug, PartialEq)]
enum Look {
    /// It is on its way.
    Awaited,
    /// There is nothing to be said about it.
    Spared,
    Seen(FolderKind),
}

/// Whose page it is.
struct Owner {
    /// The name that its commands are kept under.
    key: String,
    /// `None` for this computer.
    host_id: Option<String>,
    is_local: bool,
    home: String,
}

/// A command to be run as soon as the shell has got to this folder.
pub struct NextCommand {
    pub cwd: String,
    pub command: String,
}

/// Where the records of uploads are kept while something is left of them.
pub(crate) fn upload_records() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("my-terminal")
        .join("uploads")
}

impl StartPage {
    /// All but a look at the folders, which takes longer. Also tells whether there are uploads
    /// that somebody is still working on.
    fn find(history: &HistoryStore, owner: &Owner, has_folders: bool) -> (Self, bool) {
        let now = Local::now().timestamp();
        let (uploads, is_any_busy) = Self::find_uploads(owner);
        let mut commands = history.frequent_commands(&owner.key, now - COMMANDS_COUNT_FOR, 24);
        commands.retain(|(command, _)| !tells_a_secret(command));
        commands.truncate(MOST_COMMANDS);
        let mut failures = history.failures(&owner.key, now - FAILURES_COUNT_FOR, 12);
        failures.retain(|failure| !tells_a_secret(&failure.command));
        failures.truncate(MOST_UNDONE);

        let page = Self {
            visits: history.visits(),
            named_visits: history.last_commands(),
            uploads,
            failures,
            commands,
            folders: match has_folders {
                true => Self::find_folders(history, owner),
                false => Vec::new(),
            },
        };
        (page, is_any_busy)
    }

    fn find_folders(history: &HistoryStore, owner: &Owner) -> Vec<Folder> {
        let is_home = |path: &str| path == "~" || path == owner.home;
        let visits = history.recent_folders(&owner.key, 40).into_iter();
        visits
            .filter(|visit| !is_home(&visit.cwd))
            .filter(|visit| !owner.is_local || is_still_there(Path::new(&visit.cwd)))
            .take(MOST_FOLDERS)
            .map(|visit| Folder {
                look: match owner.is_local && !is_guarded(Path::new(&visit.cwd), &owner.home) {
                    true => Look::Awaited,
                    false => Look::Spared,
                },
                path: visit.cwd,
                at: visit.at,
            })
            .collect()
    }

    fn find_uploads(owner: &Owner) -> (Vec<UnfinishedUpload>, bool) {
        let (mut uploads, is_any_busy) = UnfinishedUpload::list(&upload_records());
        if let Some(host_id) = &owner.host_id {
            uploads.retain(|upload| upload.host_id() == host_id);
        }
        (uploads, is_any_busy)
    }

    /// Shows what the folders were like the last time until somebody has looked again.
    fn take_looks_from(&mut self, earlier: &Self) {
        for folder in &mut self.folders {
            let known = earlier.folders.iter().find(|f| f.path == folder.path);
            if let (Look::Awaited, Some(known)) = (&folder.look, known) {
                folder.look = known.look.clone();
            }
        }
    }

    fn visit_of(&self, host: &SshHostProfile) -> Option<&Visit> {
        let visit = self.visits.get(&host.id);
        visit.or_else(|| self.named_visits.get(&host.name))
    }
}

/// What an upload that was cut off is about, and how far it has got.
pub(crate) fn describe_unfinished(upload: &UnfinishedUpload) -> (String, String) {
    let (total, left) = (upload.total(), upload.left().len());
    let what = match upload.left().next().and_then(Path::file_name) {
        Some(name) if total == 1 => format!("{} ", name.to_string_lossy()),
        _ => format!("{total} 个文件"),
    };
    let size = format_human_size(upload.total_bytes());
    let about = match total {
        1 => format!("{size}，传到 {}", upload.remote_dir()),
        _ => format!("已传 {} 个，剩 {left} 个，共 {size}", total - left),
    };
    (what, about)
}

/// A command that nobody but the user should see over their shoulder.
fn tells_a_secret(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    let takes_password = |name: &str| matches!(name, "mysql" | "mysqldump" | "sshpass" | "curl");
    let has_password = words.iter().skip_while(|word| !takes_password(word)).any(
        // `-pSecret`, `-u name:secret`
        |word| {
            (word.starts_with("-p") && word.len() > 2)
                || word.starts_with("--password")
                || (word.contains(':') && words.contains(&"-u"))
        },
    );
    has_password || redact_sensitive(command) != command
}

fn is_destructive(command: &str) -> bool {
    classify_command(command).risk == CommandRisk::HighRisk
        || (cfg!(windows) && classify_powershell(command).risk == CommandRisk::HighRisk)
}

fn is_still_there(folder: &Path) -> bool {
    // What is on a server that does not answer keeps everybody waiting who asks for it. So only
    // the list of volumes is looked at.
    if let Ok(inside) = folder.strip_prefix("/Volumes")
        && let Some(volume) = inside.components().next()
    {
        let names = fs::read_dir("/Volumes").into_iter().flatten().flatten();
        return names
            .into_iter()
            .any(|v| v.file_name() == volume.as_os_str());
    }
    folder.is_dir()
}

/// Whether macOS would ask the user if the app may look into this folder. They have not asked for
/// anything yet when the page comes up.
fn is_guarded(folder: &Path, home: &str) -> bool {
    const GUARDED: [&str; 7] = [
        "Desktop",
        "Documents",
        "Downloads",
        "Library",
        "Movies",
        "Music",
        "Pictures",
    ];
    if !cfg!(target_os = "macos") {
        return false;
    }
    let is_there = |folder: &Path| {
        let is_in = |name: &&str| folder.starts_with(Path::new(home).join(name));
        folder.starts_with("/Volumes") || GUARDED.iter().any(is_in)
    };
    is_there(folder) || fs::canonicalize(folder).is_ok_and(|real| is_there(&real))
}

/// When something was, as one would say it.
fn said(at: DateTime<Local>, now: DateTime<Local>) -> String {
    const DAYS: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
    match (now.date_naive() - at.date_naive()).num_days() {
        ..=0 => at.format("今天 %H:%M").to_string(),
        1 => at.format("昨天 %H:%M").to_string(),
        2..7 => DAYS[at.weekday().num_days_from_monday() as usize].to_string(),
        _ if at.year() == now.year() => format!("{} 月 {} 日", at.month(), at.day()),
        _ => format!("{} 年 {} 月 {} 日", at.year(), at.month(), at.day()),
    }
}

fn said_of(timestamp: i64) -> String {
    let at = Local.timestamp_opt(timestamp, 0).earliest();
    at.map_or_else(String::new, |at| said(at, Local::now()))
}

/// How much of each list is shown, and how high the rows are so that both columns end at the same
/// height.
#[derive(Debug, PartialEq)]
struct Lists {
    commands: usize,
    folders: usize,
    command_h: f32,
    folder_h: f32,
}

impl Lists {
    /// `room` is the height there is for them.
    fn fit(undone: usize, commands: usize, folders: usize, is_wide: bool, room: f32) -> Self {
        let mut lists = Self {
            commands: commands.min(4),
            folders: folders.min(4),
            command_h: COMMAND_H,
            folder_h: FOLDER_H,
        };
        let above = match undone {
            0 => 0.0,
            n => TITLE_H + n as f32 * UNDONE_H + PART_GAP,
        };
        let that_fit = |room: f32, row_h: f32| ((room - TITLE_H) / row_h).floor().max(0.0) as usize;
        if !is_wide {
            // One without the other goes on as far as there is room.
            if folders == 0 {
                let fit = that_fit(room - above, COMMAND_H);
                lists.commands = commands.min(fit.clamp(4, MOST_COMMANDS));
            }
            if commands == 0 {
                let fit = that_fit(room - above, FOLDER_H);
                lists.folders = folders.min(fit.clamp(4, MOST_FOLDERS));
            }
            return lists;
        }
        lists.folders = folders.min(that_fit(room, FOLDER_H).clamp(3, MOST_FOLDERS));
        let folders_h = lists.folders as f32 * FOLDER_H;
        // As many as go beside the folders, though not less than that.
        let beside = ((folders_h - above) / COMMAND_H).round().max(3.0) as usize;
        lists.commands = commands.min(beside);

        let commands_h = lists.commands as f32 * COMMAND_H;
        let missing = folders_h - above - commands_h;
        if lists.commands > 0 && lists.folders > 0 && missing.abs() <= 30.0 {
            match missing > 0.0 {
                true => lists.command_h += missing / lists.commands as f32,
                false => lists.folder_h -= missing / lists.folders as f32,
            }
        }
        lists
    }

    /// The height they take on the page.
    fn height(&self, undone: usize, is_wide: bool) -> f32 {
        let list_h = |rows: usize, row_h: f32| match rows {
            0 => 0.0,
            n => TITLE_H + n as f32 * row_h,
        };
        let parts_h = |parts: &[f32]| {
            let shown = parts.iter().filter(|h| **h > 0.0).count();
            parts.iter().sum::<f32>() + PART_GAP * shown.saturating_sub(1) as f32
        };
        let undone_h = list_h(undone, UNDONE_H);
        let commands_h = list_h(self.commands, self.command_h);
        let folders_h = list_h(self.folders, self.folder_h);
        match is_wide {
            true => parts_h(&[undone_h, commands_h]).max(folders_h),
            false => parts_h(&[undone_h, commands_h, folders_h]),
        }
    }
}

impl WorkspaceView {
    /// Whether this window has nothing else to show so far.
    pub(crate) fn has_start_page(&self, tab: &TerminalTab) -> bool {
        let is_unused = match tab.session.commands_so_far() {
            0 => true,
            // It makes room for the first command when there is something to be seen of that.
            1 => self.start_page_for.get() == Some(tab.id) && tab.is_starting_command(),
            _ => false,
        };
        is_unused
            && !tab.is_split()
            && tab.session.viewport_mode() == ViewportMode::Blocks
            && !tab.filter_active
            && tab.block_filter.is_empty()
            && !tab.bookmarks_only
    }

    fn shows_at_start(&self, part: StartPart) -> bool {
        self.settings.start_parts.contains(&part)
    }

    /// Looks at everything again whenever the page comes into view. To be called for every frame.
    pub(crate) fn note_start_page(&self) {
        // An upload that is about to go on is not one of those left undone, until the user says no.
        let is_asking = matches!(self.modal, ActiveModal::UploadConfirm(_));
        let shown = self.active_tab().filter(|tab| self.has_start_page(tab));
        let shown = shown.filter(|_| !is_asking).map(|tab| tab.id);
        if self.start_page_for.replace(shown) != shown
            && let Some(pane) = shown.and_then(|id| self.pane_by_session_id(id))
        {
            self.load_start_page(pane);
        }
    }

    pub(crate) fn load_start_page(&self, pane: &TerminalPane) {
        let owner = Owner {
            key: pane.session.host_key(),
            host_id: pane.ssh_profile.as_ref().map(|host| host.id.clone()),
            is_local: !pane.session.is_ssh(),
            home: pane.session.completion_env().home_dir(),
        };
        let earlier = self.start_pages.get(&owner.key).cloned();
        let has_folders = self.shows_at_start(StartPart::Folders);
        let history = Arc::clone(&self.history);
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let key = owner.key.clone();
            let found = tokio::task::spawn_blocking(move || {
                let found = StartPage::find(&history, &owner, has_folders);
                (found, owner)
            });
            let Ok(((mut page, is_any_busy), owner)) = found.await else {
                return;
            };
            if let Some(earlier) = earlier {
                page.take_looks_from(&earlier);
            }
            let send = |page: &StartPage| {
                let _ = ui_tx.send(UiEvent::StartPageFound {
                    key: key.clone(),
                    page: Box::new(page.clone()),
                });
            };
            send(&page);

            let mut looks = JoinSet::new();
            for (i, folder) in page.folders.iter().enumerate() {
                if folder.look != Look::Spared {
                    let path = PathBuf::from(&folder.path);
                    looks.spawn(async move { (i, look_at_folder(&path).await) });
                }
            }
            if !looks.is_empty() {
                while let Some(look) = looks.join_next().await {
                    if let Ok((i, kind)) = look {
                        page.folders[i].look = kind.map_or(Look::Spared, Look::Seen);
                    }
                }
                send(&page);
            }
            // The window it was started in may just have been closed.
            if is_any_busy {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                let uploads = tokio::task::spawn_blocking(move || StartPage::find_uploads(&owner));
                if let Ok((uploads, _)) = uploads.await
                    && uploads.len() != page.uploads.len()
                {
                    page.uploads = uploads;
                    send(&page);
                }
            }
        });
    }

    pub(crate) fn note_visit(&self, host: &SshHostProfile, cwd: &str) {
        if self.is_saved_host(host) {
            let hist = Arc::clone(&self.history);
            let host_id = host.id.clone();
            let cwd = cwd.to_string();
            self.rt.spawn_blocking(move || {
                let _ = hist.note_visit(&host_id, &cwd);
            });
        }
    }

    // -- What can be done there ---------------------------------------------

    /// Connects to a host. Its window takes the place of this one, which is empty.
    fn connect_from_start(&mut self, host: SshHostProfile, cx: &mut Context<Self>) {
        self.start_window = self
            .active_tab()
            .map(|tab| (host.id.clone(), tab.tab_id))
            .filter(|_| host.protocol != HostProtocol::Rdp);
        self.files_wanted_for = None;
        self.start_ssh_connect(host, None, cx);
    }

    /// The host that was chosen in an empty window is connected. Its window is the last one.
    pub(crate) fn take_place_of_start(&mut self, host: &SshHostProfile, cx: &mut Context<Self>) {
        let is_from_there = |(host_id, _): &mut (String, Uuid)| *host_id == host.id;
        let Some((_, empty)) = self.start_window.take_if(is_from_there) else {
            return;
        };
        let Some(at) = self.tabs.iter().position(|tab| tab.tab_id == empty) else {
            return;
        };
        let new = self.tabs.len() - 1;
        let is_untouched = self.has_start_page(&self.tabs[at])
            && self.tabs[at].editor.text().is_empty()
            && self.tabs[at].custom_title.is_none();
        if at == new || !is_untouched || self.tabs[at].space_id != self.tabs[new].space_id {
            return;
        }
        let window = self.tabs.remove(new);
        self.tabs.insert(at, window);
        self.active_tab = at;
        self.close_tab(at + 1, cx);
    }

    /// Runs a command where it went wrong.
    fn run_again(&mut self, failure: HistoryEntry, cx: &mut Context<Self>) {
        self.leave_side_inputs(cx);
        let HistoryEntry { command, cwd, .. } = failure;
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if cwd.is_empty() || tab.session.cwd() == cwd {
            self.run_or_offer(command, cx);
        } else {
            let folder = cwd.clone();
            tab.run_next = Some(NextCommand { cwd, command });
            self.switch_active_tab_dir(folder, cx);
        }
    }

    /// What destroys something is only put into the input. It was typed days ago, maybe.
    fn run_or_offer(&mut self, command: String, cx: &mut Context<Self>) {
        match is_destructive(&command) {
            true => self.put_into_input(command, cx),
            false => self.rerun_command(command, cx),
        }
    }

    /// The shell in this window has come to rest in a folder.
    pub(crate) fn run_next_command(&mut self, pane: Uuid, cx: &mut Context<Self>) {
        let is_in_front = self.active_tab().is_some_and(|tab| tab.id == pane);
        let Some(pane) = self.pane_by_session_id_mut(pane) else {
            return;
        };
        let cwd = pane.session.cwd();
        // Nothing is run anywhere else than it was meant to be.
        let Some(next) = pane.run_next.take().filter(|next| next.cwd == cwd) else {
            return;
        };
        if is_in_front && pane.editor.text().is_empty() {
            self.run_or_offer(next.command, cx);
        } else if pane.editor.text().is_empty() {
            pane.editor.set_text(next.command);
        }
    }

    /// Where the output of a command that went wrong can still be seen.
    fn output_of(&self, failure: &HistoryEntry) -> Option<(usize, usize, BlockId)> {
        self.tabs.iter().enumerate().find_map(|(i, tab)| {
            tab.panes.iter().enumerate().find_map(|(j, pane)| {
                if pane.session.host_key() != failure.host {
                    return None;
                }
                let block = pane.session.find_block(|block| {
                    let BlockStatus::Completed { duration_ms, .. } = block.status else {
                        return false;
                    };
                    let ended_at = block.started_at.timestamp_millis() + duration_ms as i64;
                    block.command.trim() == failure.command
                        && (ended_at / 1000 - failure.executed_at).abs() <= 2
                })?;
                Some((i, j, block))
            })
        })
    }

    fn show_output_of(&mut self, failure: &HistoryEntry, cx: &mut Context<Self>) {
        let Some((tab, pane, block)) = self.output_of(failure) else {
            return;
        };
        let line_h = self.cell_metrics_cache.as_ref().map_or(20.0, |c| c.5);
        self.select_tab(tab, cx);
        self.focus_pane(pane, cx);
        if let Some(tab) = self.active_tab_mut() {
            tab.show_block(block, line_h);
        }
    }

    /// Goes on with an upload that was cut off, for which its host has to be connected.
    fn resume_upload(&mut self, upload: UnfinishedUpload, cx: &mut Context<Self>) {
        let hosts = self.host_store.read().all_hosts();
        let Some(host) = hosts.into_iter().find(|host| host.id == upload.host_id()) else {
            return;
        };
        let is_on_it = |pane: &TerminalPane| {
            pane.disconnected_msg.is_none()
                && pane.session.has_sftp()
                && pane.ssh_profile.as_ref().is_some_and(|p| p.id == host.id)
        };
        let found = self.tabs.iter().enumerate().find_map(|(i, tab)| {
            let pane = tab.panes.iter().position(is_on_it)?;
            Some((i, pane))
        });
        match found {
            Some((tab, pane)) => {
                self.select_tab(tab, cx);
                self.focus_pane(pane, cx);
                self.go_on_with_upload(upload, cx);
            }
            None => {
                self.connect_from_start(host, cx);
                self.upload_wanted = Some(upload);
            }
        }
    }

    /// The upload that was waiting for this host goes on in its window, which is in front.
    pub(crate) fn go_on_with_wanted_upload(
        &mut self,
        host: &SshHostProfile,
        cx: &mut Context<Self>,
    ) {
        let is_for_it = |upload: &mut UnfinishedUpload| upload.host_id() == host.id;
        if let Some(upload) = self.upload_wanted.take_if(is_for_it) {
            self.go_on_with_upload(upload, cx);
        }
    }

    /// Goes on with an upload in the window in front, which is one on its host.
    pub(crate) fn go_on_with_upload(&mut self, upload: UnfinishedUpload, cx: &mut Context<Self>) {
        let is_guard_on = self.settings.prod_safety_guard;
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if let Some(reason) = tab.why_not() {
            self.show_toast(reason, cx);
            return;
        }
        if !tab.session.has_sftp() {
            tab.status_banner = Some(("这台服务器没有开 SFTP，传不了文件".into(), true));
            cx.notify();
            return;
        }
        let (tab_id, host_label) = (tab.id, tab.session.title_label());
        let is_guarded = is_guard_on && tab.is_production;
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn_blocking(move || {
            let event = match upload.take_up() {
                Ok(plan) => UiEvent::UploadPlanned(Box::new(PlannedUpload {
                    tab_id,
                    plan,
                    host_label,
                    is_guarded,
                    gate: ConsentGate::uninvited(),
                })),
                Err(err) => UiEvent::SftpMessage {
                    tab_id,
                    msg: match err.kind() {
                        std::io::ErrorKind::NotFound => "这批文件已经不用传了".into(),
                        _ => "这批文件已经在别的窗口里接着传了".into(),
                    },
                    is_error: true,
                },
            };
            let _ = ui_tx.send(event);
        });
        cx.notify();
    }

    // -- How it looks -------------------------------------------------------

    pub(crate) fn render_start_page(
        &self,
        tab: &TerminalTab,
        room_w: f32,
        room_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let area = div().flex().flex_col().flex_1().min_h_0().w_full();
        let page = self.start_pages.get(&tab.session.host_key());
        let (Some(page), true) = (page, room_w >= 320.0 && room_h >= 160.0) else {
            return area.into_any_element();
        };
        let home = tab.session.completion_env().home_dir();
        let w = (room_w - 2.0 * MARGIN).min(MAX_W);
        let (uploads, failures) = match self.shows_at_start(StartPart::Undone) {
            true => (self.uploads_to_go_on(page), page.failures.as_slice()),
            false => (Vec::new(), [].as_slice()),
        };
        let commands = match self.shows_at_start(StartPart::Commands) {
            true => page.commands.as_slice(),
            false => &[],
        };
        let folders = match self.shows_at_start(StartPart::Folders) {
            true => page.folders.as_slice(),
            false => &[],
        };
        let undone = (uploads.len() + failures.len()).min(MOST_UNDONE);
        let has_left = undone > 0 || !commands.is_empty();
        let has_lists = has_left || !folders.is_empty();
        let is_wide = w >= TWO_COLUMNS_W && has_left && !folders.is_empty();

        let is_local = !tab.session.is_ssh();
        let hosts = (is_local && self.shows_at_start(StartPart::Hosts))
            .then(|| self.render_recent_hosts(page, w, !has_lists, cx));
        let hosts_h = hosts.as_ref().map_or(0.0, |(_, height)| height + PART_GAP);
        let w = match is_wide || hosts.is_some() {
            true => w,
            false => w.min(LONE_LIST_MAX_W),
        };
        let lists = Lists::fit(
            undone,
            commands.len(),
            folders.len(),
            is_wide,
            room_h - 2.0 * MARGIN - hosts_h,
        );
        // The picture of the host may float on the right. Lists that would be below it in the
        // middle of the page begin at the top of it instead, and keep clear of the picture.
        let (above, below) = self.picture_reach();
        let free_h = (room_h - lists.height(undone, is_wide)) / 2.0;
        let is_crowded = has_lists && free_h < above.max(below) + MARGIN;
        let (above, below) = match is_crowded {
            true => (above, below),
            false => (0.0, 0.0),
        };
        let column = || div().flex().flex_col().gap(px(PART_GAP)).min_w_0();
        let left = column()
            .children(self.render_undone(uploads, failures, &home, cx))
            .children(self.render_commands(commands, &lists, cx));
        let right = self.render_folders(folders, &lists, &home, is_local, cx);
        let parts = match is_wide {
            true => div()
                .flex()
                .items_start()
                .gap(px(COLUMN_GAP))
                .child(left.flex_1())
                .child(
                    column()
                        .flex_1()
                        .pt(px((above - MARGIN).max(0.0)))
                        .children(right),
                ),
            false => left.children(right),
        };
        area.id("start-page")
            .items_center()
            .overflow_y_scroll()
            .child(
                column()
                    .flex_shrink_0()
                    // In the middle while there is room, and from the top on when there is not.
                    .when(!is_crowded, |el| el.my_auto())
                    .w(px(w))
                    .pt(px(match is_wide {
                        true => MARGIN,
                        false => above.max(MARGIN),
                    }))
                    .pb(px(below.max(MARGIN)))
                    .children(hosts.map(|(part, _)| part))
                    .when(has_lists, |el| el.child(parts)),
            )
            .into_any_element()
    }

    /// The hosts used last, with the height it takes to show them. Where there is nothing else on
    /// the page, they stand in the middle of it.
    fn render_recent_hosts(
        &self,
        page: &StartPage,
        w: f32,
        is_alone: bool,
        cx: &mut Context<Self>,
    ) -> (Div, f32) {
        let theme = self.theme;
        let columns = ((w + HOST_GAP) / (HOST_MIN_W + HOST_GAP))
            .floor()
            .clamp(1.0, 4.0);
        let card_w = (w - HOST_GAP * (columns - 1.0)) / columns;
        let new_h = match columns > 1.0 {
            true => HOST_H,
            false => NEW_HOST_LOW_H,
        };
        let mut hosts = self.host_store.read().all_hosts();
        hosts.sort_by_key(|host| Reverse(page.visit_of(host).map(|visit| visit.at)));
        // Together with the card for a new one they fill a line, or two if that is short.
        let mut most = match columns as usize {
            1 => 2,
            2 => 3,
            n => n - 1,
        };
        // With the page for themselves, all that were visited may take three lines.
        if is_alone {
            let visited = hosts.iter().filter(|host| page.visit_of(host).is_some());
            most = visited.count().clamp(most, 3 * columns as usize - 1);
        }
        let title = match hosts.first().and_then(|host| page.visit_of(host)) {
            Some(_) => StartPart::Hosts.label(),
            None => "主机",
        };
        let link = (!hosts.is_empty()).then(|| {
            link(
                theme,
                "all-hosts",
                "全部主机",
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_ssh_manager_page(None, cx);
                }),
            )
            .child(icon(Icons::CHEVRON_RIGHT, px(12.0), theme.accent_warp))
        });
        let mut cards: Vec<AnyElement> = hosts
            .into_iter()
            .take(most)
            .enumerate()
            .map(|(i, host)| {
                let card = self.render_recent_host(i, host, page, cx);
                card.w(px(card_w)).into_any_element()
            })
            .collect();
        cards.push(
            div()
                .id("start-new-host")
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .w(px(card_w))
                .h(px(new_h))
                .rounded(px(10.0))
                .border_1()
                .border_dashed()
                .border_color(theme.border_strong)
                .cursor_pointer()
                .text_size(px(13.0))
                .text_color(theme.text_secondary)
                .hover(move |s| {
                    s.border_color(theme.accent_warp)
                        .text_color(theme.text_command)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.new_host_in_group(DEFAULT_GROUP, cx)),
                )
                .child(icon(Icons::PLUS, px(14.0), theme.accent_warp))
                .child("新建主机")
                .into_any_element(),
        );
        let lines = cards.len().div_ceil(columns as usize) as f32;
        let height = TITLE_H + lines * (HOST_H + HOST_GAP) - HOST_GAP - (HOST_H - new_h);
        let cards_w = cards.len() as f32 * (card_w + HOST_GAP) - HOST_GAP;
        let part = div()
            .when(is_alone && cards_w < w, |el| el.w(px(cards_w)).mx_auto())
            .child(title_line(theme, title).children(link))
            .child(div().flex().flex_wrap().gap(px(HOST_GAP)).children(cards));
        (part, height)
    }

    fn render_recent_host(
        &self,
        i: usize,
        host: SshHostProfile,
        page: &StartPage,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let is_production = self.host_store.read().is_host_production(&host);
        let svg = match host.protocol {
            HostProtocol::Rdp => Icons::MONITOR,
            HostProtocol::Ssh => Icons::SERVER,
        };
        let line = || {
            div()
                .truncate()
                .text_size(px(11.5))
                .text_color(theme.text_muted)
        };
        let visit = page.visit_of(&host).map(|visit| {
            let when = said_of(visit.at);
            line().child(match visit.cwd.is_empty() {
                true => when,
                false => format!("{when}，停在 {}", visit.cwd),
            })
        });
        let about = match self.is_host_live(&host.id) {
            true => Some(
                line()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(ui::dot(6.0, theme.accent_green))
                    .child("已连接"),
            ),
            false => visit,
        };
        let name = div()
            .min_w_0()
            .truncate()
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.text_command)
            .child(host.name.clone());
        let address = line()
            .font_family(self.settings.font_family.clone())
            .child(host.display_address());
        div()
            .id(("start-host", i))
            .flex()
            .items_center()
            .gap_2()
            .h(px(HOST_H))
            .px(px(12.0))
            .rounded(px(10.0))
            .bg(theme.card_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .shadow(theme.card_shadow())
            .cursor_pointer()
            .hover(move |s| s.border_color(theme.accent_warp))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.connect_from_start(host.clone(), cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(svg, px(13.0), theme.accent_warp))
                            .child(name)
                            .when(is_production, |el| el.child(ui::production_tag(theme))),
                    )
                    .child(address)
                    .children(about),
            )
            // The click goes on to the card.
            .child(play_btn(theme, i, |_, _, _| {}))
    }

    /// Uploads to the host of a pane that were cut off.
    pub(crate) fn cut_off_uploads(&self, pane: &TerminalPane) -> Vec<UnfinishedUpload> {
        let page = self.start_pages.get(&pane.session.host_key());
        let (Some(page), Some(host)) = (page, &pane.ssh_profile) else {
            return Vec::new();
        };
        let uploads = page.uploads.iter().filter(|u| u.host_id() == host.id);
        uploads.cloned().collect()
    }

    /// What goes on is not one of those that were cut off any more.
    pub(crate) fn upload_goes_on(&mut self, plan: &UploadPlan) {
        for page in self.start_pages.values_mut() {
            page.uploads.retain(|upload| !upload.is_taken_up_by(plan));
        }
    }

    pub(crate) fn forget_upload(&mut self, upload: &UnfinishedUpload, cx: &mut Context<Self>) {
        upload.discard();
        let is_other = |u: &UnfinishedUpload| {
            (u.host_id(), u.started_at()) != (upload.host_id(), upload.started_at())
        };
        for page in self.start_pages.values_mut() {
            page.uploads.retain(is_other);
        }
        cx.notify();
    }

    /// Uploads whose hosts still exist.
    fn uploads_to_go_on(&self, page: &StartPage) -> Vec<(UnfinishedUpload, String)> {
        let hosts = self.host_store.read().all_hosts();
        let uploads = page.uploads.iter().filter_map(|upload| {
            let host = hosts.iter().find(|host| host.id == upload.host_id())?;
            Some((upload.clone(), host.name.clone()))
        });
        uploads.take(MOST_UNDONE).collect()
    }

    fn render_undone(
        &self,
        uploads: Vec<(UnfinishedUpload, String)>,
        failures: &[HistoryEntry],
        home: &str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let theme = self.theme;
        let mut rows: Vec<Stateful<Div>> = Vec::new();
        for (i, (upload, host)) in uploads.into_iter().enumerate() {
            let (what, about) = describe_unfinished(&upload);
            let (resumed, dropped) = (upload.clone(), upload);
            let resume = ui::row_action(
                theme,
                format!("resume-upload-{i}"),
                "接着传",
                cx.listener(move |this, _, _, cx| this.resume_upload(resumed.clone(), cx)),
            );
            let forget = cx.listener(move |this, _, _, cx| this.forget_upload(&dropped, cx));
            let row = self.undone_row(
                ("undone-upload", i),
                (Icons::UPLOAD, theme.accent_yellow),
                div().child(format!("传到 {host} 的 {what}没传完")),
                about,
                forget,
            );
            rows.push(row.child(resume));
        }
        let room = MOST_UNDONE - rows.len();
        for (i, failure) in failures.iter().take(room).enumerate() {
            let about = format!(
                "{}，{}，退出码 {}",
                short_path(&failure.cwd, home),
                said_of(failure.executed_at),
                failure.exit_code
            );
            let shown = self.output_of(failure).map(|_| {
                let failure = failure.clone();
                ui::row_action(
                    theme,
                    format!("show-failure-{i}"),
                    "看输出",
                    cx.listener(move |this, _, _, cx| this.show_output_of(&failure, cx)),
                )
            });
            let (again, id) = (failure.clone(), failure.id);
            let run_again = ui::row_action(
                theme,
                format!("run-again-{i}"),
                match is_destructive(&failure.command) {
                    true => "放进输入框",
                    false => "再跑一次",
                },
                cx.listener(move |this, _, _, cx| this.run_again(again.clone(), cx)),
            );
            let forget = cx.listener(move |this, _, _, cx| {
                let _ = this.history.set_aside(id);
                for page in this.start_pages.values_mut() {
                    page.failures.retain(|failure| failure.id != id);
                }
                cx.notify();
            });
            let row = self.undone_row(
                ("undone-command", i),
                (Icons::CLOSE, theme.accent_red),
                div()
                    .font_family(self.settings.font_family.clone())
                    .child(failure.command.clone()),
                about,
                forget,
            );
            rows.push(row.children(shown).child(run_again));
        }
        (!rows.is_empty()).then(|| {
            div()
                .child(title_line(theme, StartPart::Undone.label()))
                .child(list(theme, rows))
        })
    }

    /// The icon turns into a button to forget about it while the pointer is on the row.
    fn undone_row(
        &self,
        id: (&'static str, usize),
        (svg, color): (&'static [u8], gpui::Hsla),
        what: Div,
        about: String,
        on_forget: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let hover = format!("{}-{}", id.0, id.1);
        let mark = div()
            .relative()
            .flex_shrink_0()
            .size(px(18.0))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .group_hover(hover.clone(), |s| s.opacity(0.0))
                    .child(icon(svg, px(13.0), color)),
            )
            .child(
                div()
                    .id("forget")
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .opacity(0.0)
                    .group_hover(hover.clone(), |s| s.opacity(1.0))
                    .hover(move |s| s.bg(theme.surface_elevated))
                    .tooltip(make_tooltip("不再提这件事", theme))
                    .on_mouse_down(MouseButton::Left, on_forget)
                    .child(icon(Icons::CLOSE, px(12.0), theme.text_secondary)),
            );
        div()
            .id(id)
            .group(hover)
            .flex()
            .items_center()
            .gap(px(8.0))
            .h(px(UNDONE_H))
            .pl(px(10.0))
            .pr(px(12.0))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        what.truncate()
                            .text_size(px(13.0))
                            .text_color(theme.text_command),
                    )
                    .child(note(theme).truncate().child(about)),
            )
    }

    fn render_commands(
        &self,
        commands: &[(String, u32)],
        lists: &Lists,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let theme = self.theme;
        let commands = commands.iter().take(lists.commands).enumerate();
        let rows: Vec<_> = commands
            .map(|(i, (command, times))| {
                let chosen = command.clone();
                list_row(theme, ("start-command", i), lists.command_h)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.put_into_input(chosen.clone(), cx)),
                    )
                    .child(icon(Icons::TERMINAL, px(13.0), theme.text_muted))
                    .child(
                        self.mono_name()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(command.clone()),
                    )
                    .child(note(theme).flex_shrink_0().child(format!("{times} 次")))
            })
            .collect();
        (!rows.is_empty()).then(|| {
            div()
                .child(title_line(theme, StartPart::Commands.label()))
                .child(list(theme, rows))
        })
    }

    fn render_folders(
        &self,
        folders: &[Folder],
        lists: &Lists,
        home: &str,
        is_local: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let theme = self.theme;
        let folders = folders.iter().take(lists.folders).enumerate();
        let rows: Vec<_> = folders
            .map(|(i, folder)| {
                let target = folder.path.clone();
                list_row(theme, ("start-folder", i), lists.folder_h)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.leave_side_inputs(cx);
                            this.switch_active_tab_dir(target.clone(), cx);
                        }),
                    )
                    .child(icon(Icons::FOLDER, px(14.0), theme.accent_warp))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                self.mono_name()
                                    .child(ui::tail_text(short_path(&folder.path, home))),
                            )
                            .children(render_look(theme, &folder.look)),
                    )
                    .child(note(theme).flex_shrink_0().child(said_of(folder.at)))
            })
            .collect();
        let pick = is_local.then(|| {
            link(
                theme,
                "pick-folder",
                "选择文件夹…",
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.prompt_pick_local_folder(cx);
                }),
            )
        });
        (!rows.is_empty()).then(|| {
            div()
                .child(title_line(theme, StartPart::Folders.label()).children(pick))
                .child(list(theme, rows))
        })
    }

    fn mono_name(&self) -> Div {
        div()
            .font_family(self.settings.font_family.clone())
            .text_size(px(13.0))
            .text_color(self.theme.text_command)
    }
}

/// What a folder is, on the line below its name.
fn render_look(theme: Theme, look: &Look) -> Option<Div> {
    let line = note(theme)
        .flex()
        .items_center()
        .gap(px(8.0))
        .h(px(17.0))
        .whitespace_nowrap();
    let kind = match look {
        Look::Spared => return None,
        Look::Awaited => return Some(line),
        Look::Seen(kind) => kind,
    };
    let FolderKind::Repo {
        branch,
        changed,
        added,
        insertions,
        deletions,
    } = kind
    else {
        return Some(line.child("普通文件夹"));
    };
    let state = match (insertions + deletions, changed, added) {
        (1.., _, _) => div()
            .flex()
            .flex_shrink_0()
            .gap(px(6.0))
            .child(
                div()
                    .text_color(theme.accent_green)
                    .child(format!("+{insertions}")),
            )
            .child(
                div()
                    .text_color(theme.accent_red)
                    .child(format!("−{deletions}")),
            ),
        (0, 0, 0) => div().child("没有改动"),
        (0, 0, added) => div().child(format!("{added} 个新文件")),
        (0, changed, _) => div().child(format!("{changed} 个改动")),
    };
    Some(
        line.child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(4.0))
                .text_color(theme.accent_purple)
                .child(icon(Icons::GIT_BRANCH, px(11.0), theme.accent_purple))
                .child(div().truncate().child(branch.clone())),
        )
        .child(state),
    )
}

/// The name of a part. What belongs to all of it goes to the right end.
fn title_line(theme: Theme, title: &'static str) -> Div {
    div()
        .flex()
        .items_start()
        .justify_between()
        .h(px(TITLE_H))
        .text_size(px(13.0))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_command)
                .child(title),
        )
}

fn link(
    theme: Theme,
    id: &'static str,
    text: &'static str,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(2.0))
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(theme.accent_warp)
        .hover(|s| s.opacity(0.75))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(text)
}

fn note(theme: Theme) -> Div {
    div().text_size(px(11.5)).text_color(theme.text_muted)
}

fn list_row(theme: Theme, id: (&'static str, usize), height: f32) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(11.0))
        .h(px(height))
        .px(px(13.0))
        .cursor_pointer()
        .hover(move |s| s.bg(theme.hover_bg))
}

/// A card with a line between any two of its rows.
fn list(theme: Theme, rows: Vec<Stateful<Div>>) -> Div {
    let last = rows.len().saturating_sub(1);
    let rows = rows.into_iter().enumerate().map(|(i, row)| {
        row.when(i > 0, |el| {
            el.border_t_1().border_color(theme.border_subtle)
        })
        .when(i == 0, |el| el.rounded_t(px(9.0)))
        .when(i == last, |el| el.rounded_b(px(9.0)))
    });
    div()
        .flex()
        .flex_col()
        .rounded(px(10.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .shadow(theme.card_shadow())
        .children(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_when_something_was() {
        let at = |month, day, hour| {
            Local
                .with_ymd_and_hms(2026, month, day, hour, 5, 0)
                .unwrap()
        };
        let now = at(12, 22, 9);
        for (then, words) in [
            (at(12, 22, 8), "今天 08:05"),
            (at(12, 21, 23), "昨天 23:05"),
            (at(12, 20, 23), "周日"),
            (at(12, 16, 1), "周三"),
            (at(12, 15, 1), "12 月 15 日"),
            // The clock was set back.
            (at(12, 22, 11), "今天 11:05"),
        ] {
            assert_eq!(said(then, now), words);
        }
        let last_year = Local.with_ymd_and_hms(2025, 12, 31, 1, 0, 0).unwrap();
        assert_eq!(said(last_year, now), "2025 年 12 月 31 日");
    }

    #[test]
    fn both_columns_end_at_the_same_height() {
        let height = |undone: usize, lists: &Lists| {
            let above = match undone {
                0 => 0.0,
                n => TITLE_H + n as f32 * UNDONE_H + PART_GAP,
            };
            (
                above + lists.commands as f32 * lists.command_h,
                lists.folders as f32 * lists.folder_h,
            )
        };
        for undone in 0..=3 {
            let lists = Lists::fit(undone, 8, 6, true, 500.0);
            let (left, right) = height(undone, &lists);
            assert!((left - right).abs() < 0.1, "{undone}: {lists:?}");
            assert_eq!(lists.folders, 6);
        }
        // Less when the window is low, but never next to nothing.
        assert_eq!(Lists::fit(0, 8, 6, true, 260.0).folders, 4);
        assert_eq!(Lists::fit(0, 8, 6, true, 50.0).folders, 3);
        // Rows are not blown up to fill a gap.
        let few = Lists::fit(0, 1, 6, true, 500.0);
        assert_eq!((few.commands, few.command_h), (1, COMMAND_H));
        let narrow = Lists::fit(2, 8, 6, false, 500.0);
        assert_eq!((narrow.commands, narrow.folders), (4, 4));
        // The only list takes what room there is.
        for (undone, room, commands) in [(0, 500.0, 8), (0, 250.0, 5), (3, 500.0, 6), (3, 90.0, 4)]
        {
            let lists = Lists::fit(undone, 8, 0, false, room);
            assert_eq!((lists.commands, lists.folders), (commands, 0));
        }
        assert_eq!(Lists::fit(0, 0, 6, false, 500.0).folders, 6);
        assert_eq!(Lists::fit(0, 0, 6, false, 300.0).folders, 5);
        assert_eq!(Lists::fit(0, 0, 3, false, 900.0).folders, 3);

        let rows_h = 2.0 * UNDONE_H + 4.0 * COMMAND_H + 4.0 * FOLDER_H;
        let titles_h = 3.0 * TITLE_H + 2.0 * PART_GAP;
        assert_eq!(narrow.height(2, false), rows_h + titles_h);
        assert_eq!(few.height(0, true), TITLE_H + 6.0 * FOLDER_H);
        assert_eq!(Lists::fit(0, 0, 0, true, 500.0).height(0, true), 0.0);
    }

    #[test]
    fn nobody_looks_for_folders_that_are_not_shown() {
        let history = HistoryStore::open_in_memory().unwrap();
        let ran = |command, cwd, exit_code| history.record(command, cwd, "web", exit_code);
        for _ in 0..3 {
            ran("git pull", "/srv/web", 0).unwrap();
        }
        ran("make deploy", "/srv/api", 2).unwrap();
        let owner = Owner {
            key: "web".into(),
            host_id: Some("id-1".into()),
            is_local: false,
            home: "/root".into(),
        };
        let find = |has_folders| StartPage::find(&history, &owner, has_folders).0;
        let (with, without) = (find(true), find(false));
        assert_eq!((with.folders.len(), without.folders.len()), (2, 0));
        assert_eq!(with.commands, without.commands);
        assert_eq!((without.commands.len(), without.failures.len()), (1, 1));
    }

    #[test]
    fn passwords_are_not_put_on_show() {
        for command in [
            "mysql -uroot -pHunter2 shop",
            "sshpass -p x ssh a@b --password=1",
            "curl -u admin:secret https://a.b",
            "curl https://a.b?token=abc",
            "PGPASSWORD=x psql",
        ] {
            assert!(tells_a_secret(command), "{command}");
        }
        for command in [
            "mysql -p shop",
            "docker run -p80:80 web",
            "curl https://a.b:8080/x",
            "git push -u origin main",
        ] {
            assert!(!tells_a_secret(command), "{command}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_is_not_made_to_ask() {
        let guarded = |path: &str| is_guarded(Path::new(path), "/Users/nobody");
        assert!(guarded("/Users/nobody/Documents/work"));
        assert!(guarded("/Users/nobody/Downloads"));
        assert!(guarded("/Volumes/USB/x"));
        assert!(!guarded("/Users/nobody/Projects/Documents"));
        assert!(!guarded("/usr/local"));
        assert!(!is_still_there(Path::new("/Volumes/surely-not-there/x")));
    }
}
