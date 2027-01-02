use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AsyncApp, Bounds, ClipboardItem, Context, Entity, EntityInputHandler, ExternalPaths,
    FocusHandle, Hsla, Image, IntoElement, KeyDownEvent, PathPromptOptions, Pixels, Point, Render,
    Role, ScrollHandle, Subscription, UTF16Selection, WeakEntity, Window, WindowAppearance, div,
    img, prelude::*, px,
};
use parking_lot::RwLock;
use term_completer::{CompletionEngine, HistoryStore};
use term_core::{BlockId, ParsedSshCommand, TerminalEvent, ViewportMode};
use term_editor::{InputEditor, VimMode};
use term_mcp::{McpApprovalRequest, McpConfig, McpSecurityPolicy, McpServerHandle};
use term_session::{
    BLOCK_MODE_PATIENCE, PromptContextInfo, SessionNotice, ShellOption, TerminalSession,
    detect_available_shells,
};
use term_ssh::{
    ActiveRdpSession, AgentSnapshot, CpuDeltaState, ForwardKind, HostProtocol, KnownAgentSocket,
    LoginError, LoginQuestion, ManagedSshKey, RemoteMetrics, SshAuthMethod, SshConnectOptions,
    SshConnection, SshHostProfile, SshHostStore, UnfinishedUpload, VaultStatus, remote_parent_dir,
    store_secret, store_totp_secret,
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::completion_menu::{CompletionMenu, Step, Then};
use crate::context_menu::ContextMenu;
use crate::dir_popover::DirPopover;
use crate::login_ui::LoginDialog;
use crate::mcp_bridge::{LiveMcpBridge, McpUiCommand};
use crate::modals::{
    ActiveModal, ConfirmState, ConfirmedAction, ConsentGate, FormPart, HistoryModalState,
    HostFormField, HostFormState, HostPane, PageTab, PageTabKind, PasswordPromptState,
    SettingsCategory, SshManagerState, TabSlot, ThemeImportModalState, TunnelCenterState,
    VaultModalKind, VaultModalState, WorkspacePage,
};
use crate::monitor::PictureDrag;
use crate::pty_keys::{encode_pty_key, to_editor_key_event, window_number};
use crate::render_blocks::short_path;
use crate::render_spaces::SpacePreviewSnapshot;
use crate::selection::{Clicked, selected_text};
use crate::send_group::SendGroup;
use crate::settings::{AppSettings, FontOption, ThemePreference};
use crate::sftp_editor::list_for_panel;
use crate::shortcuts::{KeyCombo, ShortcutAction};
use crate::side_panels::{ListEdge, MONITOR_PANEL_W, SidePanel};
use crate::snippets::SnippetStore;
use crate::spaces::{
    OverviewGridLayout, SavedWindowBounds, Space, SpaceKind, SpaceStore, SpaceSwitcherState,
    SpaceZooms,
};
use crate::start_page::StartPage;
use crate::tab::{
    BRIEFLY, NOT_LISTED, Sample, SftpDrawerTab, SplitLayout, TerminalPane, TerminalTab,
};
use crate::text_field::{Field, TextField};
use crate::theme::{Theme, ThemeSpec};
use crate::theme_store::{
    ThemeStore, export_itermcolors, fetch_iterm2_catalog, fetch_iterm2_scheme,
};
use crate::update_ui::UpdateUiState;
use crate::updater::{InstallAction, UpdateCheckOutcome};
use crate::upload_ui::PlannedUpload;
use crate::views::{MonitorPicture, SftpTransferTickerView, SshMonitorView};
use crate::wallpaper::{
    BackgroundMode, WallpaperScope, copy_wallpaper_to_library, load_and_process_wallpaper,
    render_gradient_wallpaper,
};
use crate::{
    AppSharedServices, MenuCheckUpdates, MenuMinimizeWindow, MenuNewTab, MenuNewWindow,
    MenuNextTab, MenuOpenPalette, MenuOpenSettings, MenuPrevTab, MenuQuitApp,
    MenuShowCharacterPalette, MenuShowWelcome, MenuSplitHorizontal, MenuSplitVertical,
    MenuToggleFullScreen, MenuToggleOverview, MenuToggleSftp, MenuToggleSidebar, MenuZoomWindow,
    apply_app_menus, open_workspace_window,
};

/// In-flight SSH / RDP connection tracked for top-center animated progress card & instant cancellation.
pub struct ConnectingState {
    pub id: u64,
    pub host_name: String,
    pub endpoint: String,
    pub detail: String,
    pub started_at: Instant,
    pub cancel_handle: Option<tokio::task::AbortHandle>,
}

/// Events delivered from background Tokio tasks into the GPUI UI event loop.
pub enum UiEvent {
    SessionNotice {
        tab_id: Uuid,
        notice: SessionNotice,
    },
    SshConnected {
        connect_id: u64,
        profile: SshHostProfile,
        space_id: Uuid,
        session: Arc<TerminalSession>,
    },
    SplitPaneConnected {
        connect_id: u64,
        tab_id: Uuid,
        layout: SplitLayout,
        profile: SshHostProfile,
        session: Arc<TerminalSession>,
    },
    SshConnectFailed {
        connect_id: u64,
        profile: SshHostProfile,
        error: anyhow::Error,
    },
    LoginAsked(Box<LoginQuestion>),
    SidecarAttached {
        tab_id: Uuid,
        conn: Arc<SshConnection>,
    },
    SidecarFailed {
        tab_id: Uuid,
        profile: SshHostProfile,
        error: anyhow::Error,
        /// The user has asked for it, and not only logged in to the host in the terminal.
        is_attended: bool,
    },
    SftpListed {
        tab_id: Uuid,
        path: String,
        entries: Result<Vec<term_ssh::RemoteEntry>, String>,
    },
    SftpMessage {
        tab_id: Uuid,
        msg: String,
        is_error: bool,
    },
    UploadPlanned(Box<PlannedUpload>),
    SftpFileLoaded {
        tab_id: Uuid,
        remote_path: String,
        result: Result<String, String>,
    },
    SftpFileSaved {
        tab_id: Uuid,
        remote_path: String,
        saved_content: String,
        result: Result<usize, String>,
    },
    SftpRefreshTick,
    TelemetryTick,
    TelemetryUpdated {
        session_id: Uuid,
        metrics: RemoteMetrics,
        cpu_delta: CpuDeltaState,
        /// With processes and what is read from and written to the disks.
        has_details: bool,
    },
    PromptContextUpdated {
        session_id: Uuid,
        context: PromptContextInfo,
    },
    /// What the start page of the host with this key is made of.
    StartPageFound {
        key: String,
        page: Box<StartPage>,
    },
    RdpConnected {
        connect_id: u64,
        session: ActiveRdpSession,
    },
    RdpConnectFailed {
        connect_id: u64,
        profile: SshHostProfile,
        error: anyhow::Error,
    },
    CompletionsReady {
        tab_id: Uuid,
        request: u64,
        autosuggestion: Option<String>,
        result: term_completer::CompletionResult,
    },
    McpCommand(McpUiCommand),
    McpServerReady(Result<McpServerHandle, String>),
    McpSshConnected {
        space_id: Uuid,
        agent_name: String,
        profile: SshHostProfile,
        result: anyhow::Result<Arc<TerminalSession>>,
        reply: oneshot::Sender<anyhow::Result<serde_json::Value>>,
    },
    SpaceHoverLeaveCheck(u64),
    SpaceHudExpire(u64),
    ToastExpire(u64),
    ThemeCatalogLoaded(Result<Vec<String>, String>),
    ThemeSchemeDownloaded {
        name_hint: String,
        result: Result<(String, String), String>,
    },
    DirPopoverListed {
        session_id: Uuid,
        path: String,
        entries: Result<Vec<String>, String>,
    },
    SshAgentRefreshed(AgentSnapshot),
    SshAgentOpDone(Result<String, String>),
    KeyDeployDone {
        host_name: String,
        result: Result<(), String>,
    },
    TunnelDaemonNotice {
        msg: String,
        is_error: bool,
    },
    UpdateCheckFinished {
        manual: bool,
        result: Result<UpdateCheckOutcome, String>,
    },
    UpdateDownloadProgress {
        downloaded: u64,
        total: u64,
        speed_bps: f64,
    },
    UpdateInstallReady(InstallAction),
    UpdateDownloadFailed(String),
    SystemWakeDetected,
    /// The attempt with this number to get a lost pane connected again does not wait any longer.
    ReconnectBegins {
        pane: Uuid,
        turn: u64,
    },
    Reconnected {
        pane: Uuid,
        turn: u64,
        session: Arc<TerminalSession>,
    },
    ReconnectFailed {
        pane: Uuid,
        turn: u64,
        error: anyhow::Error,
        /// The user has asked for it.
        is_attended: bool,
    },
    ContainersLoaded {
        session_id: Uuid,
        snapshot: term_session::ContainerSnapshot,
    },
    FleetHostUpdate {
        run_id: u64,
        result: term_ssh::FleetHostResult,
    },
    FleetRunFinished {
        run_id: u64,
    },
}

/// Short confirmation ("已复制命令") that floats over whichever page is open and fades by itself.
/// Anything the user must act on or read later belongs in a pane's `status_banner` instead.
#[derive(Clone, Debug)]
pub struct Toast {
    pub seq: u64,
    pub text: String,
}

pub struct WorkspaceView {
    pub shared: AppSharedServices,
    pub rt: tokio::runtime::Handle,
    pub focus_handle: FocusHandle,
    pub spaces: Vec<Space>,
    pub active_space: usize,
    pub space_popover_open: bool,
    pub space_hover_trigger: bool,
    pub space_hover_popover: bool,
    pub space_hover_gen: u64,
    /// Direction and start of the sideways slide after switching to a neighbouring space.
    pub space_slide: Option<(f32, Instant)>,
    pub space_popover_seq: u64,
    /// Page that was open before the overview, to be able to go back to it.
    pub overview_from: WorkspacePage,
    pub space_switcher: SpaceSwitcherState,
    pub space_zooms: SpaceZooms,
    /// What the card of the space chosen last looked like at that moment.
    pub chosen_card: Option<(Uuid, SpacePreviewSnapshot)>,
    pub overview_scroll_handle: ScrollHandle,
    /// How far the introduction is.
    pub welcome_step: usize,
    pub tools_menu_open: bool,
    pub tools_menu_seq: u64,
    pub context_menu: Option<ContextMenu>,
    pub modal_anim_seq: u64,
    pub space_hud: Option<(u64, String, String, usize, usize)>,
    pub space_hud_seq: u64,
    pub toast_seq: u64,
    pub toast: Option<Toast>,
    pub tabs: Vec<TerminalTab>,
    pub active_tab: usize,
    pub host_store: Arc<RwLock<SshHostStore>>,
    pub snippet_store: Arc<RwLock<SnippetStore>>,
    pub history: Arc<HistoryStore>,
    pub completer: Arc<CompletionEngine>,
    /// Window width as of the last frame; decides which side panels fit (see `side_panels`).
    pub window_w: f32,
    pub window_h: f32,
    pub show_ssh_sidebar: bool,
    /// This edge follows the pointer.
    pub dragging_edge: Option<ListEdge>,
    /// The host whose files are to be shown as soon as it is connected.
    pub files_wanted_for: Option<String>,
    /// An upload to go on with as soon as its host is connected.
    pub upload_wanted: Option<UnfinishedUpload>,
    /// What the start pages were made of when they were last looked at.
    pub start_pages: HashMap<String, StartPage>,
    /// The session whose start page was drawn in the last frame.
    pub start_page_for: Cell<Option<Uuid>>,
    /// The empty window that a host was chosen in, and that host.
    pub start_window: Option<(String, Uuid)>,
    pub vim_mode_global: bool,
    pub settings: AppSettings,
    pub theme_store: ThemeStore,
    pub theme: Theme,
    pub active_theme_name: String,
    pub theme_notice: Option<(String, bool)>,
    pub iterm2_catalog_cache: Vec<String>,
    pub system_is_dark: bool,
    pub mono_font_options: Vec<FontOption>,
    pub available_shells: Vec<ShellOption>,
    pub ime_marked_text: Option<String>,
    /// Where the click was that has just closed a popover. The button that opens the popover must not
    /// open it again on that same click.
    pub dismissed_by_click: Option<Point<Pixels>>,
    pub ime_anchor_bounds: Rc<Cell<Bounds<Pixels>>>,
    _appearance_sub: Subscription,
    _activation_sub: Subscription,
    pub window_is_active: bool,
    pub renaming_tab: Option<(usize, String)>,
    pub dragging_split: Option<(usize, f32)>,
    pub page: WorkspacePage,
    pub open_page_tabs: Vec<PageTab>,
    pub settings_category: SettingsCategory,
    pub settings_scroll_handle: ScrollHandle,
    pub ssh_mgr_scroll_handle: ScrollHandle,
    pub palette_scroll_handle: ScrollHandle,
    pub tab_scroll_handle: ScrollHandle,
    /// Active tab, tab count and window width the tab strip was last scrolled for.
    pub tab_scroll_key: Cell<(usize, usize, u32)>,
    /// The same for the list of windows.
    pub window_scroll_handle: ScrollHandle,
    pub window_scroll_key: Cell<(usize, usize, u32)>,
    /// What `seconds_counted` was when the window was drawn.
    pub seconds_shown: Cell<i64>,
    pub daemon_rev_shown: Cell<u64>,
    pub telemetry_probe_tick: u64,
    pub ssh_manager: SshManagerState,
    pub tunnel_center: TunnelCenterState,
    pub fleet: crate::modals::FleetRunState,
    pub audit_search: String,
    pub audit_search_focused: bool,
    pub audit_entries: Vec<term_core::AuditEntry>,
    pub update_state: UpdateUiState,
    pub connecting: Option<ConnectingState>,
    pub connecting_seq: u64,
    /// Last synced monitor signature to avoid cloning metrics/entities on unrelated frames.
    pub monitor_sync_sig: Option<(Uuid, u64, bool, u8, bool, bool, u32)>,
    pub modal: ActiveModal,
    pub pending_mcp_approvals: VecDeque<(McpApprovalRequest, oneshot::Sender<bool>)>,
    pub login_dialogs: VecDeque<LoginDialog>,
    /// Which of them stand in the window in front, and whether a click can be meant for them yet.
    pub questions_shown: RefCell<Vec<(Uuid, ConsentGate)>>,
    pub pending_uploads: VecDeque<Box<PlannedUpload>>,
    pub send_group: SendGroup,
    pub text_field: TextField,
    /// As long as nothing else was clicked.
    pub clicked_output: Option<Clicked>,
    /// The half of a split window that gets the focus when the mouse is released.
    pub pane_to_focus: Option<usize>,
    pub rdp_sessions: Vec<ActiveRdpSession>,
    pub mcp_config: Arc<RwLock<McpConfig>>,
    pub mcp_bridge: Arc<LiveMcpBridge>,
    pub mcp_server: Option<McpServerHandle>,
    pub mcp_server_error: Option<String>,
    pub mcp_port_draft: String,
    pub mcp_port_focused: bool,
    pub recording_shortcut: Option<ShortcutAction>,
    pub shortcut_conflict: Option<(ShortcutAction, KeyCombo, ShortcutAction)>,
    pub shortcut_notice: Option<(String, bool)>,
    pub vault_notice: Option<(String, bool)>,
    pub ssh_agent_snapshot: AgentSnapshot,
    pub ssh_agent_loading: bool,
    pub ssh_agent_socket_draft: String,
    pub ssh_agent_socket_focused: bool,
    pub known_agent_sockets: Vec<KnownAgentSocket>,
    pub managed_ssh_keys: Vec<ManagedSshKey>,
    pub keys_notice: Option<(String, bool)>,
    /// Cached CoreText cell metrics `(font_family, font_size_bits, line_height_bits, scale_bits, cell_w, line_h)`
    /// so we never query CoreText repeatedly on every GPUI frame.
    pub cell_metrics_cache: Option<(String, u32, u32, u32, f32, f32)>,
    pub saved_window_bounds: Option<SavedWindowBounds>,
    pub allow_force_close: bool,
    /// Independent GPUI child entities for zero-root-redraw telemetry & SFTP transfer ticks!
    pub monitor_view: Entity<SshMonitorView>,
    pub monitor_picture: Entity<MonitorPicture>,
    /// The details have been unfolded from the small picture.
    pub monitor_open: bool,
    pub picture_drag: Option<PictureDrag>,
    pub sftp_ticker_view: Entity<SftpTransferTickerView>,
    pub wallpaper_image: Option<Arc<Image>>,
    pub wallpaper_cache_key: Option<String>,
    pub wallpaper_load_gen: u64,
    pub wallpaper_loading: bool,
    pub wallpaper_error: Option<String>,
    pub ui_tx: mpsc::UnboundedSender<UiEvent>,
}

/// The host that a session is on, and the folder as it is written there.
fn visit_of(pane: &TerminalPane, cwd: &str) -> Option<(SshHostProfile, String)> {
    let host = pane.ssh_profile.clone()?;
    let home = pane.session.completion_env().home_dir();
    Some((host, short_path(cwd, &home)))
}

impl WorkspaceView {
    pub fn new(shared: AppSharedServices, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rt = shared.rt.clone();
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let host_store = Arc::clone(&shared.host_store);
        let history = Arc::clone(&shared.history);
        let completer = Arc::clone(&shared.completer);
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel::<UiEvent>();

        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let mut last_output_paint = Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now);
            let frame_budget = Duration::from_millis(8); // ~120fps ceiling for streaming PTY bursts

            while let Some(first) = ui_rx.recv().await {
                let first_is_output = matches!(
                    &first,
                    UiEvent::SessionNotice {
                        notice: SessionNotice::EngineEvent(TerminalEvent::OutputUpdated),
                        ..
                    }
                );
                // First chunk after idle renders with 0ms latency; sustained bursts coalesce cleanly
                // into one GPUI pass per 8ms (~120Hz) instead of hundreds of full-window redraws.
                if first_is_output {
                    let elapsed = last_output_paint.elapsed();
                    if elapsed < frame_budget {
                        cx.background_executor().timer(frame_budget - elapsed).await;
                    }
                }

                let mut batch = Vec::with_capacity(16);
                let mut seen_output_tabs: HashSet<Uuid> = HashSet::new();
                let mut seen_sftp_tick = false;
                let mut seen_telemetry_tick = false;

                let mut push_dedup = |ev: UiEvent| {
                    match &ev {
                        UiEvent::SessionNotice {
                            tab_id,
                            notice: SessionNotice::EngineEvent(TerminalEvent::OutputUpdated),
                        } => {
                            if !seen_output_tabs.insert(*tab_id) {
                                return;
                            }
                        }
                        UiEvent::SftpRefreshTick => {
                            if seen_sftp_tick {
                                return;
                            }
                            seen_sftp_tick = true;
                        }
                        UiEvent::TelemetryTick => {
                            if seen_telemetry_tick {
                                return;
                            }
                            seen_telemetry_tick = true;
                        }
                        _ => {}
                    }
                    batch.push(ev);
                };

                push_dedup(first);
                for _ in 0..255 {
                    match ui_rx.try_recv() {
                        Ok(next) => push_dedup(next),
                        Err(_) => break,
                    }
                }
                drop(push_dedup);

                if !seen_output_tabs.is_empty() {
                    last_output_paint = Instant::now();
                }

                let updated = this.update(cx, |view, cx| {
                    view.handle_ui_events_batch(batch, cx);
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        let tick_tx = ui_tx.clone();
        rt.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(500));
            let mut ticks: u64 = 0;
            let mut last_mono = Instant::now();
            let mut last_wall = std::time::SystemTime::now();
            loop {
                interval.tick().await;
                ticks = ticks.wrapping_add(1);
                let now_mono = Instant::now();
                let now_wall = std::time::SystemTime::now();
                let mono_dt = now_mono.duration_since(last_mono).as_secs_f64();
                let wall_dt = now_wall
                    .duration_since(last_wall)
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(mono_dt);
                last_mono = now_mono;
                last_wall = now_wall;
                if crate::reconnect::has_slept(wall_dt, mono_dt) {
                    let _ = tick_tx.send(UiEvent::SystemWakeDetected);
                }
                if tick_tx.send(UiEvent::SftpRefreshTick).is_err() {
                    break;
                }
                if ticks.is_multiple_of(8) {
                    let _ = tick_tx.send(UiEvent::TelemetryTick);
                }
            }
        });

        let settings = AppSettings::load();
        // Persist initial/migrated settings immediately (including generated MCP auth_token)
        // so `--mcp-stdio` clients always share the exact same Bearer token!
        settings.save();
        let system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let mono_font_options =
            AppSettings::curated_mono_fonts(&window.text_system().all_font_names());
        let available_shells = detect_available_shells();
        let theme_store = ThemeStore::load_default();
        let (initial_spec, theme) =
            theme_store.resolve_theme(settings.resolve_theme_id(system_is_dark), !system_is_dark);
        let active_theme_name = initial_spec.name;
        let vim_default = settings.vim_mode;
        let ssh_auto_warpify = settings.ssh_auto_warpify;
        let ssh_agent_socket_draft = settings.ssh_agent_socket.clone();
        let mcp_port_draft = settings.mcp.port.to_string();
        let mcp_config = Arc::new(RwLock::new(settings.mcp.clone()));
        let snippet_store = Arc::clone(&shared.snippet_store);
        let mcp_bridge = Arc::new(LiveMcpBridge {
            ui_tx: ui_tx.clone(),
            host_store: Arc::clone(&host_store),
            snippet_store: Arc::clone(&snippet_store),
            sessions: Arc::new(RwLock::new(Vec::new())),
            audit_log: Arc::new(RwLock::new(Vec::new())),
        });

        let _appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            this.sync_system_appearance(window, cx);
        });
        let window_is_active = window.is_window_active();
        let _activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            this.window_is_active = window.is_window_active();
            if !this.window_is_active && this.context_menu.take().is_some() {
                cx.notify();
            }
            if this.window_is_active && this.start_page_for.take().is_some() {
                // Much can have happened in the meantime.
                cx.notify();
            }
            if !this.window_is_active
                && (this.space_switcher.mod_held
                    || this.space_switcher.armed
                    || this.space_switcher.entered_from_shortcut)
            {
                this.space_switcher.reset();
                cx.notify();
            }
        });

        let loaded_space_store = SpaceStore::load_default();
        let initial_active_space = loaded_space_store.active_space_index();
        let initial_spaces = loaded_space_store.spaces;
        let initial_show_ssh_sidebar = loaded_space_store.show_ssh_sidebar;
        let saved_window_bounds = loaded_space_store.window_bounds;

        let weak_self = cx.weak_entity();
        let monitor_view = cx.new(|_| SshMonitorView::new(weak_self.clone(), theme));
        let monitor_picture = cx.new(|_| MonitorPicture::new(weak_self.clone(), theme));
        let sftp_ticker_view = cx.new(|_| SftpTransferTickerView::new(weak_self, theme));

        let mut view = Self {
            shared,
            rt,
            focus_handle,
            spaces: initial_spaces,
            active_space: initial_active_space,
            space_popover_open: false,
            space_hover_trigger: false,
            space_hover_popover: false,
            space_hover_gen: 0,
            space_slide: None,
            space_popover_seq: 0,
            overview_from: WorkspacePage::Terminal,
            space_switcher: SpaceSwitcherState::default(),
            space_zooms: SpaceZooms::default(),
            chosen_card: None,
            overview_scroll_handle: ScrollHandle::new(),
            welcome_step: 0,
            tools_menu_open: false,
            tools_menu_seq: 0,
            context_menu: None,
            modal_anim_seq: 0,
            space_hud: None,
            space_hud_seq: 0,
            toast_seq: 0,
            toast: None,
            tabs: Vec::new(),
            active_tab: 0,
            host_store,
            snippet_store,
            history,
            completer,
            window_w: f32::from(window.viewport_size().width),
            window_h: f32::from(window.viewport_size().height),
            show_ssh_sidebar: initial_show_ssh_sidebar,
            dragging_edge: None,
            files_wanted_for: None,
            upload_wanted: None,
            start_pages: HashMap::new(),
            start_page_for: Cell::new(None),
            start_window: None,
            vim_mode_global: vim_default,
            settings,
            theme_store,
            theme,
            active_theme_name,
            theme_notice: None,
            iterm2_catalog_cache: Vec::new(),
            system_is_dark,
            mono_font_options,
            available_shells,
            ime_marked_text: None,
            dismissed_by_click: None,
            ime_anchor_bounds: Rc::new(Cell::new(Bounds::default())),
            _appearance_sub,
            _activation_sub,
            window_is_active,
            renaming_tab: None,
            dragging_split: None,
            page: WorkspacePage::Terminal,
            open_page_tabs: Vec::new(),
            settings_category: SettingsCategory::Appearance,
            settings_scroll_handle: ScrollHandle::new(),
            ssh_mgr_scroll_handle: ScrollHandle::new(),
            palette_scroll_handle: ScrollHandle::new(),
            tab_scroll_handle: ScrollHandle::new(),
            tab_scroll_key: Cell::new((usize::MAX, 0, 0)),
            window_scroll_handle: ScrollHandle::new(),
            window_scroll_key: Cell::new((usize::MAX, 0, 0)),
            seconds_shown: Cell::new(0),
            daemon_rev_shown: Cell::new(0),
            telemetry_probe_tick: 0,
            ssh_manager: SshManagerState::new(ssh_auto_warpify),
            tunnel_center: TunnelCenterState::default(),
            fleet: crate::modals::FleetRunState::default(),
            audit_search: String::new(),
            audit_search_focused: false,
            audit_entries: Vec::new(),
            update_state: UpdateUiState::default(),
            connecting: None,
            connecting_seq: 0,
            monitor_sync_sig: None,
            modal: ActiveModal::None,
            pending_mcp_approvals: VecDeque::new(),
            login_dialogs: VecDeque::new(),
            questions_shown: RefCell::default(),
            pending_uploads: VecDeque::new(),
            send_group: SendGroup::default(),
            text_field: TextField::default(),
            clicked_output: None,
            pane_to_focus: None,
            rdp_sessions: Vec::new(),
            mcp_config,
            mcp_bridge,
            mcp_server: None,
            mcp_server_error: None,
            mcp_port_draft,
            mcp_port_focused: false,
            recording_shortcut: None,
            shortcut_conflict: None,
            shortcut_notice: None,
            vault_notice: None,
            ssh_agent_snapshot: AgentSnapshot::default(),
            ssh_agent_loading: false,
            ssh_agent_socket_draft,
            ssh_agent_socket_focused: false,
            known_agent_sockets: term_ssh::detect_known_agent_sockets(),
            managed_ssh_keys: Vec::new(),
            keys_notice: None,
            cell_metrics_cache: None,
            saved_window_bounds,
            allow_force_close: false,
            monitor_view,
            monitor_picture,
            monitor_open: false,
            picture_drag: None,
            sftp_ticker_view,
            wallpaper_image: None,
            wallpaper_cache_key: None,
            wallpaper_load_gen: 0,
            wallpaper_loading: false,
            wallpaper_error: None,
            ui_tx,
        };

        view.refresh_active_theme();
        view.sync_wallpaper_texture(cx);

        let retention = view.settings.audit_retention_days;
        std::thread::spawn(move || {
            let _ = term_core::prune_old_audit_logs(retention);
        });
        view.open_local_tab(cx);
        view.refresh_ssh_agent_and_keys(cx);
        if view.settings.mcp.enabled
            && !view
                .shared
                .mcp_started
                .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            view.sync_mcp_server(cx);
        }
        let vault_is_locked = term_ssh::vault_status() == VaultStatus::Locked;
        if !vault_is_locked
            && !view
                .shared
                .tunnels_booted
                .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            view.boot_persistent_tunnels();
        }
        // By now all files have been read.
        view.show_config_notices();
        if vault_is_locked {
            view.modal_anim_seq = view.modal_anim_seq.wrapping_add(1);
            view.modal = ActiveModal::VaultPrompt(Box::new(VaultModalState::unlock(
                None,
                Some("解锁以后才能用保存过的密码，也可以先按 Esc 跳过。".into()),
            )));
        }
        if let Some(dev_page) = view.shared.dev_open_page.clone() {
            match dev_page.as_str() {
                "welcome" => {
                    view.page = WorkspacePage::Welcome;
                }
                "terminal" => {
                    view.page = WorkspacePage::Terminal;
                }
                "terminal:side" => {
                    view.page = WorkspacePage::Terminal;
                    view.settings.window_list = crate::settings::WindowListPlace::Side;
                    view.settings.window_list_folded = false;
                }
                "terminal:top" => {
                    view.page = WorkspacePage::Terminal;
                    view.settings.window_list = crate::settings::WindowListPlace::Top;
                }
                "tools" => {
                    view.page = WorkspacePage::Terminal;
                    view.tools_menu_open = true;
                }
                "palette" => {
                    view.page = WorkspacePage::Terminal;
                    view.open_command_palette(crate::command_palette::PaletteCategory::All, cx);
                }
                "palette:settings" => {
                    view.open_settings_tab(Some(SettingsCategory::Appearance), cx);
                    view.open_command_palette(crate::command_palette::PaletteCategory::All, cx);
                }
                "palette:ssh" => {
                    view.open_ssh_manager_page(None, cx);
                    view.open_command_palette(crate::command_palette::PaletteCategory::All, cx);
                }
                "settings" | "settings:appearance" => {
                    view.open_settings_tab(Some(SettingsCategory::Appearance), cx);
                }
                "settings:windows" => {
                    view.open_settings_tab(Some(SettingsCategory::Windows), cx);
                }
                "settings:monitor" => {
                    view.open_settings_tab(Some(SettingsCategory::Monitor), cx);
                }
                "settings:keys" => {
                    view.open_settings_tab(Some(SettingsCategory::Keys), cx);
                }
                "settings:shortcuts" => {
                    view.open_settings_tab(Some(SettingsCategory::Shortcuts), cx);
                }
                "settings:mcp" => {
                    view.open_settings_tab(Some(SettingsCategory::Mcp), cx);
                }
                "settings:terminal" => {
                    view.open_settings_tab(Some(SettingsCategory::Terminal), cx);
                }
                "settings:updates" => {
                    view.open_settings_tab(Some(SettingsCategory::Updates), cx);
                    view.check_for_updates(true, cx);
                }
                "settings:updates:demo" => {
                    if std::env::var("TACT_DEV_DARK").ok().as_deref() == Some("1") {
                        view.settings.theme_mode = ThemePreference::Dark;
                        view.refresh_active_theme();
                    } else if std::env::var("TACT_DEV_LIGHT").ok().as_deref() == Some("1") {
                        view.settings.theme_mode = ThemePreference::Light;
                        view.settings.light_theme = "one_light".to_string();
                        view.refresh_active_theme();
                    }
                    view.open_settings_tab(Some(SettingsCategory::Updates), cx);
                    view.update_state.available = Some(crate::updater::AvailableUpdate {
                        version: "1.0.3".into(),
                        pub_date: "2026-12-31T09:16:13+00:00".into(),
                        mandatory: false,
                        notes: "### 本次更新\n- **主机管理全面重构（卡片工作台 + 收藏）**：升级为「左侧固定智能视图与多级分组树 + 右侧高密度卡片网格」布局，支持已保存主机与 `~/.ssh/config` 主机持久化星标收藏\n- **终端直敲 `ssh` 原生单通道接管**：在终端直接输入 `ssh user@host` 时自动接入原生 SSH 引擎，一次认证同时复用终端、SFTP 文件传输、实时监控与常驻隧道；同步支持嵌套 `ssh` / `sudo -i` / `docker exec -it` 块状输出\n- **远程补全与路径联想精准度修复**：修复 `exit` 误联想 `exitsnoop-bpfcc`，路径参数优先匹配当前目录真实文件，历史建议保留远程 `~/.ssh/config` 主机补全\n  - 详情参见 [GitHub Releases](https://github.com/lighting0623/tact-terminal/releases)\n> 升级前自动完成 SHA-256 完整性校验。".into(),
                        download_url: "https://github.com/lighting0623/tact-terminal/releases/download/v1.0.3/Tact-1.0.3-macos-arm64.dmg".into(),
                        filename: "Tact-1.0.3-macos-arm64.dmg".into(),
                        sha256: "0934b95694f40f840123456789abcdef0123456789abcdef0123456789abcdef".into(),
                        size: 14_155_776,
                        platform_key: "darwin-aarch64".into(),
                    });
                }
                "ssh" | "ssh:bottom" | "ssh:drawer" | "ssh:table" => {
                    view.open_ssh_manager_page(None, cx);
                    if dev_page == "ssh:drawer"
                        && let Some(first) = view.ssh_page_visible_hosts().into_iter().next()
                    {
                        view.ssh_manager_select_host(first, cx);
                    } else if dev_page == "ssh:table" {
                        view.ssh_manager.view_mode = crate::modals::HostViewMode::Table;
                    } else if dev_page == "ssh:bottom" {
                        view.ssh_mgr_scroll_handle
                            .set_offset(gpui::point(px(0.0), px(-900.0)));
                    }
                }
                "tunnels" => {
                    view.open_tunnels_page(None, cx);
                }
                "tabs:demo" => {
                    view.open_ssh_manager_page(None, cx);
                    view.open_settings_tab(Some(SettingsCategory::Appearance), cx);
                }
                "overview" => {
                    view.page = WorkspacePage::SpacesOverview;
                }
                "overview:side" => {
                    view.page = WorkspacePage::SpacesOverview;
                    view.settings.window_list = crate::settings::WindowListPlace::Side;
                    view.settings.window_list_folded = false;
                }
                "wallpaper:terminal"
                | "wallpaper:settings"
                | "wallpaper:card"
                | "wallpaper:image"
                | "wallpaper:image:settings" => {
                    if let Ok(path_str) = std::env::var("TACT_DEV_WALLPAPER")
                        && !path_str.trim().is_empty()
                    {
                        let p = PathBuf::from(path_str.trim());
                        view.settings.background.mode = BackgroundMode::Image;
                        view.settings.background.image_path = p.to_string_lossy().to_string();
                        view.settings.background.blur_radius = 6;
                        view.settings.background.opacity = 0.56;
                        view.settings.background.panel_opacity = 0.76;
                        view.settings.background.scope = WallpaperScope::FullWindow;
                        if let Ok(tex) = load_and_process_wallpaper(&p, 6) {
                            view.wallpaper_image = Some(tex);
                            view.wallpaper_cache_key =
                                view.settings.background.cache_key(view.theme.is_light);
                        }
                    } else {
                        view.settings.background.mode = BackgroundMode::Gradient;
                        view.settings.background.gradient_preset = "deep_ocean".to_string();
                        view.settings.background.opacity = 0.72;
                        view.settings.background.panel_opacity = 0.76;
                        view.settings.background.scope = WallpaperScope::FullWindow;
                    }
                    if std::env::var("TACT_DEV_DARK").ok().as_deref() == Some("1") {
                        view.settings.theme_mode = ThemePreference::Dark;
                    } else if std::env::var("TACT_DEV_LIGHT").ok().as_deref() == Some("1") {
                        view.settings.theme_mode = ThemePreference::Light;
                        view.settings.light_theme = "one_light".to_string();
                    }
                    view.refresh_active_theme();
                    view.sync_wallpaper_texture(cx);
                    if dev_page.ends_with("settings") || dev_page == "wallpaper:card" {
                        view.open_settings_tab(Some(SettingsCategory::Appearance), cx);
                        if dev_page == "wallpaper:card" {
                            view.settings_scroll_handle
                                .set_offset(gpui::point(px(0.0), px(-640.0)));
                        }
                    } else {
                        view.page = WorkspacePage::Terminal;
                    }
                }
                _ => {}
            }
        } else if !view.settings.onboarding_completed && matches!(view.modal, ActiveModal::None) {
            view.page = WorkspacePage::Welcome;
        }
        // Silently check for updates 3 seconds after normal launch so startup stays instant.
        if view.settings.update_auto_check && view.shared.dev_open_page.is_none() {
            let server_url = crate::updater::DEFAULT_UPDATE_SERVER_URL;
            let tx = view.ui_tx.clone();
            view.rt.spawn(async move {
                tokio::time::sleep(Duration::from_secs(3)).await;
                let res = tokio::task::spawn_blocking(move || {
                    crate::updater::check_for_update(server_url).map_err(|e| format!("{e:#}"))
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                let _ = tx.send(UiEvent::UpdateCheckFinished {
                    manual: false,
                    result: res,
                });
            });
        }
        view
    }

    /// Tells about settings files that could not be read, where it stays until it is dismissed.
    fn show_config_notices(&mut self) -> bool {
        let Some(tab) = self.active_tab_mut() else {
            return false;
        };
        let notices = term_core::take_config_notices();
        if !notices.is_empty() {
            tab.status_banner = Some((notices.join("\n"), true));
        }
        !notices.is_empty()
    }

    pub fn persist_space_state(&mut self, window: Option<&Window>) {
        if let Some(w) = window {
            self.saved_window_bounds = Some(SavedWindowBounds::from_gpui(w.window_bounds()));
        }
        let active_space_id = self
            .spaces
            .get(self.active_space)
            .filter(|s| !s.kind.is_agent())
            .map(|s| s.id);
        let store = SpaceStore {
            spaces: self.spaces.clone(),
            active_space_id,
            window_bounds: self.saved_window_bounds,
            show_ssh_sidebar: self.show_ssh_sidebar,
        };
        store.save();
    }

    /// Count active SSH connections, in-flight SFTP transfers, and running port-forward tunnels
    /// so we can guard against accidentally closing the window or quitting (`⌘Q`).
    pub fn active_quit_blockers(&self) -> (usize, usize, usize) {
        let mut ssh_sessions = 0usize;
        let mut active_transfers = 0usize;
        let mut active_tunnels = 0usize;
        for tab in &self.tabs {
            for pane in &tab.panes {
                if pane.session.is_ssh() && pane.disconnected_msg.is_none() {
                    ssh_sessions += 1;
                }
                if let Some(sftp) = pane.session.sftp() {
                    active_transfers += sftp
                        .transfers_snapshot()
                        .iter()
                        .filter(|t| !t.status.is_finished())
                        .count();
                }
                if let Some(tunnels) = pane.session.tunnels() {
                    active_tunnels += tunnels.statuses().iter().filter(|s| s.running).count();
                }
            }
        }
        (ssh_sessions, active_transfers, active_tunnels)
    }

    pub fn close_all_sessions(&mut self) {
        for tab in self.tabs.drain(..) {
            for pane in tab.panes {
                pane.session.close();
            }
        }
        for mut rdp in self.rdp_sessions.drain(..) {
            rdp.close();
        }
    }

    pub fn handle_window_should_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.persist_space_state(Some(window));
        if self.allow_force_close {
            self.close_all_sessions();
            return true;
        }
        let (ssh_sessions, active_transfers, mut active_tunnels) = self.active_quit_blockers();
        if !cfg!(target_os = "macos") && cx.windows().len() <= 1 {
            active_tunnels += self.shared.tunnel_daemon.active_rule_count();
        }
        if ssh_sessions > 0 || active_transfers > 0 || active_tunnels > 0 {
            self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
            self.modal = ActiveModal::QuitConfirm(crate::modals::QuitConfirmState {
                ssh_sessions,
                active_transfers,
                active_tunnels,
                quit_app: false,
            });
            cx.notify();
            return false;
        }
        self.close_all_sessions();
        true
    }

    pub fn request_app_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.persist_space_state(Some(window));
        let (ssh_sessions, active_transfers, mut active_tunnels) = self.active_quit_blockers();
        active_tunnels += self.shared.tunnel_daemon.active_rule_count();
        if ssh_sessions > 0 || active_transfers > 0 || active_tunnels > 0 {
            self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
            self.modal = ActiveModal::QuitConfirm(crate::modals::QuitConfirmState {
                ssh_sessions,
                active_transfers,
                active_tunnels,
                quit_app: true,
            });
            cx.notify();
            return;
        }
        self.allow_force_close = true;
        self.close_all_sessions();
        cx.quit();
    }

    pub fn confirm_force_close_or_quit(
        &mut self,
        quit_app: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.modal = ActiveModal::None;
        self.allow_force_close = true;
        self.persist_space_state(Some(window));
        self.close_all_sessions();
        if quit_app {
            cx.quit();
        } else {
            window.remove_window();
        }
    }

    pub fn cached_cell_metrics(&mut self, window: &Window) -> (f32, f32) {
        let fs_bits = self.settings.font_size.to_bits();
        let lh_bits = self.settings.line_height_ratio.to_bits();
        let scale_bits = window.scale_factor().to_bits();
        if let Some((ref fam, fs, lh, sc, cw, line_h)) = self.cell_metrics_cache
            && fam == &self.settings.font_family
            && fs == fs_bits
            && lh == lh_bits
            && sc == scale_bits
        {
            return (cw, line_h);
        }
        let (cw, line_h) = crate::gpu_grid::measure_cell_metrics(
            window,
            &self.settings.font_family,
            self.settings.font_size,
            self.settings.line_height_ratio,
        );
        self.cell_metrics_cache = Some((
            self.settings.font_family.clone(),
            fs_bits,
            lh_bits,
            scale_bits,
            cw,
            line_h,
        ));
        (cw, line_h)
    }

    pub fn is_session_visible(&self, session_id: Uuid) -> bool {
        self.active_tab()
            .is_some_and(|tab| tab.panes.iter().any(|p| p.id == session_id))
    }

    /// Reorder a tab inside the tab bar (called by drag-and-drop), preserving active tab focus.
    pub fn reorder_tab(&mut self, from_idx: usize, to_idx: usize, cx: &mut Context<Self>) {
        if from_idx == to_idx || from_idx >= self.tabs.len() || to_idx >= self.tabs.len() {
            return;
        }
        let active_id = self.tabs.get(self.active_tab).map(|t| t.tab_id);
        let tab = self.tabs.remove(from_idx);
        self.tabs.insert(to_idx, tab);
        if let Some(aid) = active_id
            && let Some(new_active) = self.tabs.iter().position(|t| t.tab_id == aid)
        {
            self.active_tab = new_active;
        }
        cx.notify();
    }

    pub fn open_detected_link(&mut self, link: crate::links::DetectedLink, cx: &mut Context<Self>) {
        match link {
            crate::links::DetectedLink::Url(url) => {
                cx.open_with_system(Path::new(&url));
                self.show_toast(format!("已在浏览器打开 {url}"), cx);
            }
            crate::links::DetectedLink::FilePath { path, .. } => {
                let is_ssh = self.active_tab().is_some_and(|t| t.session.is_ssh());
                if is_ssh {
                    let cwd = self
                        .active_tab()
                        .map(|t| t.session.cwd())
                        .unwrap_or_else(|| "/".into());
                    let remote = if path.starts_with('/') {
                        path
                    } else {
                        term_ssh::join_remote_path(&cwd, &path)
                    };
                    if self.active_tab().is_some_and(|t| t.session.has_sftp()) {
                        self.open_sftp_remote_editor(remote, cx);
                    } else {
                        self.show_toast(format!("没有连上 SFTP，打不开 {remote}"), cx);
                    }
                } else {
                    let cwd = self
                        .active_tab()
                        .map(|t| t.session.cwd())
                        .unwrap_or_else(|| ".".into());
                    let resolved = crate::links::resolve_local_path(&path, &cwd);
                    cx.open_with_system(Path::new(&resolved));
                    self.show_toast(format!("已打开 {resolved}"), cx);
                }
            }
        }
    }

    pub fn active_tab(&self) -> Option<&TerminalTab> {
        self.tabs.get(self.active_tab)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut TerminalTab> {
        self.tabs.get_mut(self.active_tab)
    }

    pub fn subscribe_session_notices(&self, session: &Arc<TerminalSession>) {
        let tab_id = session.id;
        let mut rx = session.subscribe();
        let ui_tx = self.ui_tx.clone();
        if session.is_ssh() {
            // By then the classic header has something else to say, and a host that stopped
            // reacting sends nothing that would redraw it.
            let ui_tx = ui_tx.clone();
            let session = Arc::downgrade(session);
            self.rt.spawn(async move {
                tokio::time::sleep(BLOCK_MODE_PATIENCE + Duration::from_millis(200)).await;
                if session.upgrade().is_some_and(|s| !s.is_hooked()) {
                    let notice = SessionNotice::EngineEvent(TerminalEvent::OutputUpdated);
                    let _ = ui_tx.send(UiEvent::SessionNotice { tab_id, notice });
                }
            });
        }
        // It may have ended before anybody listened.
        if let Some(reason) = session.end() {
            let notice = SessionNotice::Disconnected(reason.into());
            let _ = ui_tx.send(UiEvent::SessionNotice { tab_id, notice });
        }
        self.rt.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(notice) => {
                        if ui_tx
                            .send(UiEvent::SessionNotice { tab_id, notice })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
    }

    pub fn open_local_tab(&mut self, cx: &mut Context<Self>) {
        let space_id = self.active_space_id();
        self.open_local_tab_in_space(space_id, true, cx);
    }

    pub fn open_local_tab_in_space(
        &mut self,
        space_id: Uuid,
        focus_tab: bool,
        cx: &mut Context<Self>,
    ) {
        let store = Arc::clone(&self.host_store);
        let initial_cwd = dirs::home_dir();
        let preferred_shell = (!self.settings.default_shell.trim().is_empty())
            .then(|| self.settings.default_shell.clone());
        match TerminalSession::spawn_local_with_shell(
            120,
            34,
            initial_cwd,
            preferred_shell,
            move || store.read().completion_pairs(),
            &self.rt,
        ) {
            Ok(session) => {
                self.attach_session_tab_in_space(space_id, session, None, false, focus_tab, cx);
            }
            Err(err) => {
                tracing::error!("启动终端失败：{err}");
            }
        }
    }

    pub fn start_ssh_connect(
        &mut self,
        profile: SshHostProfile,
        runtime_password: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if term_ssh::vault_status() == VaultStatus::Locked && runtime_password.is_none() {
            self.open_vault_modal(
                VaultModalKind::Unlock {
                    pending_connect: Some(Box::new(profile)),
                    hint: Some("解锁以后才能用保存过的密码连接。".into()),
                },
                cx,
            );
            return;
        }
        if profile.protocol == HostProtocol::Rdp {
            self.note_host_visit_cached(&profile);
            self.start_rdp_connect(profile, runtime_password, cx);
            return;
        }
        if profile.auth == SshAuthMethod::Password
            && runtime_password.is_none()
            && term_ssh::load_secret(&profile.id).is_none()
        {
            self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
            self.modal = ActiveModal::PasswordPrompt(Box::new(PasswordPromptState {
                profile,
                sidecar_for_tab: None,
                password: String::new(),
                save_to_vault: true,
                error: None,
            }));
            cx.notify();
            return;
        }

        self.note_host_visit_cached(&profile);
        let endpoint = format!("{}@{}:{}", profile.user, profile.host, profile.port);
        let detail = if profile.proxy_jump.is_some() {
            "正在经由跳板机建立 SSH 连接…".to_string()
        } else {
            "正在建立 SSH 连接…".to_string()
        };
        let connect_id = self.begin_connecting(profile.name.clone(), endpoint, detail, cx);
        self.modal = ActiveModal::None;
        cx.notify();

        let store_arc = Arc::clone(&self.host_store);
        let store_snapshot = store_arc.read().clone();
        let ui_tx = self.ui_tx.clone();
        let rt_handle = self.rt.clone();
        let profile_clone = profile.clone();
        let space_id = self.active_space_id();
        let agent_socket = self.effective_agent_socket_opt();
        let forward_agent = profile.forward_agent || self.settings.ssh_forward_agent_default;
        let asker = self.login_asker();

        let task = self.rt.spawn(async move {
            let opts = SshConnectOptions {
                profile: profile_clone.clone(),
                password: runtime_password,
                totp_secret: None,
                passphrase: None,
                cols: 120,
                rows: 34,
                trust_on_first_use: true,
                agent_socket,
                forward_agent,
                asker: Some(asker),
                start_in: None,
            };
            let store_for_hosts = Arc::clone(&store_arc);
            let result = TerminalSession::connect_ssh(
                opts,
                &store_snapshot,
                move || store_for_hosts.read().completion_pairs(),
                &rt_handle,
            )
            .await;

            match result {
                Ok(session) => {
                    let _ = ui_tx.send(UiEvent::SshConnected {
                        connect_id,
                        profile: profile_clone,
                        space_id,
                        session,
                    });
                }
                Err(error) => {
                    let _ = ui_tx.send(UiEvent::SshConnectFailed {
                        connect_id,
                        profile: profile_clone,
                        error,
                    });
                }
            }
        });
        self.attach_connecting_abort(connect_id, task.abort_handle());
    }

    pub(crate) fn begin_connecting(
        &mut self,
        host_name: String,
        endpoint: String,
        detail: String,
        cx: &mut Context<Self>,
    ) -> u64 {
        if let Some(prev) = self.connecting.take()
            && let Some(abort) = prev.cancel_handle
        {
            abort.abort();
        }
        self.connecting_seq = self.connecting_seq.wrapping_add(1);
        let id = self.connecting_seq;
        self.connecting = Some(ConnectingState {
            id,
            host_name,
            endpoint,
            detail,
            started_at: Instant::now(),
            cancel_handle: None,
        });
        cx.notify();
        id
    }

    pub(crate) fn attach_connecting_abort(&mut self, id: u64, abort: tokio::task::AbortHandle) {
        if let Some(st) = &mut self.connecting
            && st.id == id
        {
            st.cancel_handle = Some(abort);
        }
    }

    pub(crate) fn finish_connecting(&mut self, id: Option<u64>) {
        let should_clear = match (&self.connecting, id) {
            (Some(_), None) => true,
            (Some(st), Some(target)) => st.id == target,
            (None, _) => false,
        };
        if should_clear {
            self.connecting = None;
        }
    }

    pub(crate) fn cancel_connecting(&mut self, cx: &mut Context<Self>) {
        if let Some(st) = self.connecting.take() {
            if let Some(abort) = st.cancel_handle {
                abort.abort();
            }
            self.start_window = None;
            self.upload_wanted = None;
            self.show_toast(format!("已取消连接 {}", st.host_name), cx);
            cx.notify();
        }
    }

    /// Store (when requested) and use the typed password; shared by `Enter` and the 连接 button.
    pub fn submit_password_prompt(&mut self, prompt: PasswordPromptState, cx: &mut Context<Self>) {
        self.modal = ActiveModal::None;
        self.ime_marked_text = None;
        let is_kept = prompt.save_to_vault && self.is_saved_host(&prompt.profile);
        if is_kept && !prompt.password.is_empty() {
            let _ = store_secret(&prompt.profile.id, &prompt.password);
        }
        let password = Some(prompt.password);
        match prompt.sidecar_for_tab {
            Some(tab_id) => self.start_sidecar_ssh(tab_id, prompt.profile, password, cx),
            None => self.start_ssh_connect(prompt.profile, password, cx),
        }
    }

    /// Launch a background SFTP + remote-completion sidecar for a directly-typed `ssh user@host`.
    pub fn start_sidecar_ssh(
        &mut self,
        tab_id: Uuid,
        profile: SshHostProfile,
        runtime_password: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.pending_sidecar_profile = Some(profile.clone());
            tab.sidecar_needs_password = false;
        }
        let ui_tx = self.ui_tx.clone();
        let agent_socket = self.effective_agent_socket_opt();
        // Without a password it was not the user who began this.
        let is_attended = runtime_password.is_some();
        let asker = is_attended.then(|| self.login_asker());
        self.rt.spawn(async move {
            let opts = SshConnectOptions {
                profile: profile.clone(),
                password: runtime_password,
                totp_secret: None,
                passphrase: None,
                cols: 120,
                rows: 34,
                trust_on_first_use: true,
                agent_socket,
                forward_agent: false,
                asker,
                start_in: None,
            };
            let store_snapshot = SshHostStore::load_default();
            match SshConnection::connect_sidecar(opts, &store_snapshot).await {
                Ok(conn) => {
                    let _ = ui_tx.send(UiEvent::SidecarAttached {
                        tab_id,
                        conn: Arc::new(conn),
                    });
                }
                Err(error) => {
                    let _ = ui_tx.send(UiEvent::SidecarFailed {
                        tab_id,
                        profile,
                        error,
                        is_attended,
                    });
                }
            }
        });
        cx.notify();
    }

    fn resolve_parsed_ssh_profile(&self, parsed: &ParsedSshCommand) -> SshHostProfile {
        let store = self.host_store.read();
        // Check saved hosts & ~/.ssh/config alias first
        let mut profile = store
            .find_by_name_or_id(&parsed.host)
            .or_else(|| store.find_by_name_or_id(&parsed.raw_target))
            .unwrap_or_else(|| {
                let user = parsed.user.clone().unwrap_or_else(|| {
                    std::env::var("USER").unwrap_or_else(|_| "root".to_string())
                });
                SshHostProfile::new(parsed.raw_target.clone(), parsed.host.clone(), user)
            });

        if let Some(user) = &parsed.user
            && *user != profile.user
        {
            profile.user = user.clone();
            // What is stored for the host is the password of somebody else.
            profile.id = Uuid::new_v4().to_string();
        }
        if let Some(p) = parsed.port {
            profile.port = p;
        }
        if let Some(id) = &parsed.identity_file {
            profile.identity_file = Some(id.clone());
        }
        if let Some(jump) = &parsed.proxy_jump {
            profile.proxy_jump = Some(jump.clone());
        }
        if parsed.forward_agent {
            profile.forward_agent = true;
        }
        profile
    }

    pub(crate) fn is_saved_host(&self, profile: &SshHostProfile) -> bool {
        let hosts = self.host_store.read().all_hosts();
        hosts.iter().any(|host| host.id == profile.id)
    }

    /// The host at an address. If it is a saved one, it is that one with all that is known of it,
    /// and somebody else on the same host is still on a host of its group: production stays
    /// production.
    pub(crate) fn profile_at(&self, parsed: &ParsedSshCommand) -> SshHostProfile {
        let mut profile = self.resolve_parsed_ssh_profile(parsed);
        if self.is_saved_host(&profile) {
            return profile;
        }
        let mut hosts = self.host_store.read().all_hosts();
        hosts.retain(|host| host.host == profile.host && host.port == profile.port);
        let is_same = |host: &&SshHostProfile| match &parsed.user {
            Some(user) => host.user == *user,
            None => true,
        };
        if let Some(host) = hosts.iter().find(is_same) {
            let mut matched = host.clone();
            if let Some(id) = &parsed.identity_file {
                matched.identity_file = Some(id.clone());
            }
            if let Some(jump) = &parsed.proxy_jump {
                matched.proxy_jump = Some(jump.clone());
            }
            if parsed.forward_agent {
                matched.forward_agent = true;
            }
            return matched;
        }
        if let Some(host) = hosts.first() {
            profile.group = host.group.clone();
            profile.tags = host.tags.clone();
        }
        profile
    }

    pub fn attach_session_tab_in_space(
        &mut self,
        space_id: Uuid,
        session: Arc<TerminalSession>,
        ssh_profile: Option<SshHostProfile>,
        open_sftp: bool,
        focus_tab: bool,
        cx: &mut Context<Self>,
    ) {
        let tab_id = session.id;
        self.subscribe_session_notices(&session);

        if self.settings.default_classic_mode {
            session.set_force_classic(true);
        }
        let is_prod = ssh_profile
            .as_ref()
            .is_some_and(|p| self.host_store.read().is_host_production(p));
        let mut tab = TerminalTab::new(
            space_id,
            Arc::clone(&session),
            self.vim_mode_global,
            ssh_profile,
            is_prod,
        );
        tab.sftp_follow_cwd = self.settings.sftp_follow_cwd;
        tab.history_items = self.history.recent_commands(Some(&session.host_key()), 200);
        let new_tab_id = tab.tab_id;
        self.tabs.push(tab);
        if let Some(sp) = self.spaces.iter_mut().find(|s| s.id == space_id) {
            sp.last_active_tab = Some(new_tab_id);
        }
        if focus_tab {
            if let Some(sp_idx) = self.spaces.iter().position(|s| s.id == space_id) {
                self.active_space = sp_idx;
            }
            self.active_tab = self.tabs.len() - 1;
            self.page = WorkspacePage::Terminal;
            if open_sftp && session.sftp().is_some() {
                self.open_sftp_panel(tab_id);
                let cwd = session.cwd();
                self.refresh_sftp_dir(tab_id, cwd, cx);
            }
        }
        self.poll_prompt_context_of(tab_id);
        if focus_tab && session.is_ssh() {
            self.trigger_telemetry_poll();
        }
        self.sync_session_registry();
        cx.notify();
    }

    pub fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        if index < self.active_tab {
            self.active_tab -= 1;
        }
        self.renaming_tab = None;
        let closed_space_id = tab.space_id;
        for pane in tab.panes {
            pane.session.close();
        }

        let current_space_id = self.active_space_id();
        let remaining_in_space = self.tab_indices_in_space(current_space_id);
        if remaining_in_space.is_empty() {
            if closed_space_id == current_space_id
                && !self.active_space().is_some_and(|s| s.kind.is_agent())
            {
                self.open_local_tab_in_space(current_space_id, true, cx);
            } else if !self.tabs.is_empty() {
                self.active_tab = self.active_tab.min(self.tabs.len() - 1);
            } else {
                self.open_local_tab_in_space(current_space_id, true, cx);
            }
        } else if self.active_tab >= self.tabs.len()
            || self.tabs[self.active_tab].space_id != current_space_id
        {
            self.active_tab = *remaining_in_space.last().unwrap_or(&0);
        }
        self.sync_session_registry();
        cx.notify();
    }

    pub fn select_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.tabs.len() {
            self.active_tab = index;
            let sp_id = self.tabs[index].space_id;
            let tid = self.tabs[index].tab_id;
            if let Some(sp_idx) = self.spaces.iter().position(|s| s.id == sp_id) {
                self.active_space = sp_idx;
                self.spaces[sp_idx].last_active_tab = Some(tid);
            }
            if let Some(tab) = self.tabs.get(index)
                && tab.session.has_sftp()
                && tab.sftp_entries.is_empty()
                && !tab.sftp_loading
            {
                let id = tab.id;
                let path = tab.sftp_cwd.clone();
                self.refresh_sftp_dir(id, path, cx);
            }
            self.trigger_telemetry_poll();
            cx.notify();
        }
    }

    /// Utility page tabs (`偏好设置`, `主机管理`, `运维巡检`) currently open in `space_id`.
    pub fn page_tabs_in_space(&self, space_id: Uuid) -> Vec<PageTabKind> {
        self.open_page_tabs
            .iter()
            .filter(|t| t.space_id == space_id)
            .map(|t| t.kind)
            .collect()
    }

    /// Unified ordered list of tabs in `space_id`: Terminal tabs followed by open Page tabs.
    pub fn visible_tab_slots(&self, space_id: Uuid) -> Vec<TabSlot> {
        let mut slots: Vec<TabSlot> = self
            .tab_indices_in_space(space_id)
            .into_iter()
            .map(TabSlot::Terminal)
            .collect();
        for kind in self.page_tabs_in_space(space_id) {
            slots.push(TabSlot::Page(kind));
        }
        slots
    }

    pub fn active_tab_slot(&self) -> Option<TabSlot> {
        if let Some(kind) = PageTabKind::from_workspace_page(self.page) {
            Some(TabSlot::Page(kind))
        } else if self.active_tab < self.tabs.len() {
            Some(TabSlot::Terminal(self.active_tab))
        } else {
            None
        }
    }

    /// Open (or focus if already open) a utility page tab in the current Space.
    pub fn open_page_tab(&mut self, kind: PageTabKind, cx: &mut Context<Self>) {
        let sid = self.active_space_id();
        if !self
            .open_page_tabs
            .iter()
            .any(|t| t.space_id == sid && t.kind == kind)
        {
            self.open_page_tabs.push(PageTab {
                space_id: sid,
                kind,
            });
        }
        self.tools_menu_open = false;
        self.space_popover_open = false;
        self.ime_marked_text = None;
        self.recording_shortcut = None;
        self.page = kind.workspace_page();
        cx.notify();
    }

    /// Open (or focus) the Settings tab, optionally jumping directly to a specific category.
    pub fn open_settings_tab(
        &mut self,
        category: Option<SettingsCategory>,
        cx: &mut Context<Self>,
    ) {
        if let Some(category) = category {
            self.show_settings(category, cx);
        }
        self.open_page_tab(PageTabKind::Settings, cx);
    }

    /// Close a utility page tab (`⌘W` or tab `×`) and return focus to its left neighbor tab.
    pub fn close_page_tab(&mut self, kind: PageTabKind, cx: &mut Context<Self>) {
        let sid = self.active_space_id();
        let slots_before = self.visible_tab_slots(sid);
        let closed_pos = slots_before.iter().position(|&s| s == TabSlot::Page(kind));
        self.open_page_tabs
            .retain(|t| !(t.space_id == sid && t.kind == kind));
        self.recording_shortcut = None;
        self.mcp_port_focused = false;
        self.ssh_agent_socket_focused = false;
        self.audit_search_focused = false;
        self.ssh_manager.search_focused = false;
        self.ime_marked_text = None;

        if self.page == kind.workspace_page() {
            let slots_after = self.visible_tab_slots(sid);
            if let Some(pos) = closed_pos
                && !slots_after.is_empty()
            {
                let next_idx = pos.saturating_sub(1).min(slots_after.len() - 1);
                let target = slots_after[next_idx];
                self.select_tab_slot(target, cx);
                return;
            }
            self.page = WorkspacePage::Terminal;
        }
        cx.notify();
    }

    pub fn select_tab_slot(&mut self, slot: TabSlot, cx: &mut Context<Self>) {
        self.tools_menu_open = false;
        self.renaming_tab = None;
        self.recording_shortcut = None;
        match slot {
            TabSlot::Terminal(idx) => {
                self.page = WorkspacePage::Terminal;
                self.select_tab(idx, cx);
            }
            TabSlot::Page(kind) => {
                self.open_page_tab(kind, cx);
            }
        }
    }

    /// Cycle to the previous (`-1`) or next (`+1`) tab (including Settings / Host Manager / Fleet tabs)
    /// within the current Space (`⌥⌘←` / `⌥⌘→`).
    pub fn switch_tab_relative(&mut self, delta: isize, cx: &mut Context<Self>) {
        let slots = self.visible_tab_slots(self.active_space_id());
        if slots.len() <= 1 {
            return;
        }
        let active = self.active_tab_slot();
        let pos = active
            .and_then(|a| slots.iter().position(|&s| s == a))
            .unwrap_or(0);
        let len = slots.len() as isize;
        let next_pos = (pos as isize + delta).rem_euclid(len) as usize;
        self.select_tab_slot(slots[next_pos], cx);
    }

    pub fn toggle_vim_mode(&mut self, cx: &mut Context<Self>) {
        self.vim_mode_global = !self.vim_mode_global;
        self.settings.vim_mode = self.vim_mode_global;
        self.settings.save();
        for tab in &mut self.tabs {
            for pane in &mut tab.panes {
                pane.editor.set_vim_enabled(self.vim_mode_global);
            }
        }
        cx.notify();
    }

    pub fn refresh_active_theme(&mut self) {
        let target_id = self
            .settings
            .resolve_theme_id(self.system_is_dark)
            .to_string();
        let fallback_light = match self.settings.theme_mode {
            ThemePreference::Light => true,
            ThemePreference::Dark => false,
            ThemePreference::System => !self.system_is_dark,
        };
        let (spec, mut theme) = self.theme_store.resolve_theme(&target_id, fallback_light);
        if self
            .settings
            .background
            .has_visual_background(theme.is_light)
        {
            theme = theme.with_wallpaper_surface(
                self.settings.background.panel_opacity,
                self.settings.background.scope == WallpaperScope::FullWindow,
            );
        }
        self.theme = theme;
        self.active_theme_name = spec.name;
    }

    /// Synchronize the cached GPU wallpaper texture whenever background settings or Light/Dark
    /// appearance changes. Image decoding & 3-pass Gaussian blur run asynchronously on a Tokio
    /// blocking thread so the UI remains locked at 120fps with zero stutter.
    pub fn sync_wallpaper_texture(&mut self, cx: &mut Context<Self>) {
        let is_light = self.theme.is_light;
        let desired_key = self.settings.background.cache_key(is_light);
        if desired_key == self.wallpaper_cache_key
            && (desired_key.is_none() || self.wallpaper_image.is_some() || self.wallpaper_loading)
        {
            return;
        }
        self.wallpaper_cache_key = desired_key.clone();
        self.wallpaper_error = None;

        let Some(_) = desired_key else {
            self.wallpaper_load_gen = self.wallpaper_load_gen.wrapping_add(1);
            self.wallpaper_image = None;
            self.wallpaper_loading = false;
            return;
        };

        match self.settings.background.mode {
            BackgroundMode::Solid => {
                self.wallpaper_image = None;
                self.wallpaper_loading = false;
            }
            BackgroundMode::Gradient => {
                self.wallpaper_load_gen = self.wallpaper_load_gen.wrapping_add(1);
                self.wallpaper_image = Some(render_gradient_wallpaper(
                    &self.settings.background.gradient_preset,
                    is_light,
                ));
                self.wallpaper_loading = false;
            }
            BackgroundMode::Image => {
                let Some(path_str) = self.settings.background.active_image_path(is_light) else {
                    self.wallpaper_image = None;
                    self.wallpaper_loading = false;
                    return;
                };
                let path = PathBuf::from(path_str);
                let blur = self.settings.background.blur_radius;
                self.wallpaper_load_gen = self.wallpaper_load_gen.wrapping_add(1);
                let load_gen = self.wallpaper_load_gen;
                self.wallpaper_loading = true;
                let (tx, rx) = oneshot::channel::<Result<Arc<Image>, String>>();
                self.rt.spawn_blocking(move || {
                    let res = load_and_process_wallpaper(&path, blur).map_err(|e| e.to_string());
                    let _ = tx.send(res);
                });
                cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                    if let Ok(res) = rx.await {
                        let _ = this.update(cx, |view, cx| {
                            if view.wallpaper_load_gen != load_gen {
                                return;
                            }
                            view.wallpaper_loading = false;
                            match res {
                                Ok(img_arc) => {
                                    view.wallpaper_image = Some(img_arc);
                                    view.wallpaper_error = None;
                                }
                                Err(err) => {
                                    view.wallpaper_image = None;
                                    view.wallpaper_error = Some(err);
                                }
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }
    }

    /// Open native file picker to choose a local wallpaper image (PNG / JPG / WebP) and copy it
    /// into Tact's managed `wallpapers/` library. `slot`: `0` = shared, `1` = light, `2` = dark.
    pub fn prompt_choose_wallpaper_image(&mut self, slot: u8, cx: &mut Context<Self>) {
        let prompt_title = match slot {
            1 => "选择浅色外观壁纸图片（PNG / JPG / WebP）",
            2 => "选择深色外观壁纸图片（PNG / JPG / WebP）",
            _ => "选择终端背景壁纸图片（PNG / JPG / WebP）",
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt_title.into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(src) = paths.into_iter().next()
            {
                let copied = copy_wallpaper_to_library(&src).map_err(|e| e.to_string());
                let _ = this.update(cx, |view, cx| {
                    match copied {
                        Ok(dest) => {
                            let dest_str = dest.to_string_lossy().to_string();
                            view.settings.background.mode = BackgroundMode::Image;
                            match slot {
                                1 => {
                                    view.settings.background.separate_by_appearance = true;
                                    view.settings.background.light_image_path = dest_str;
                                }
                                2 => {
                                    view.settings.background.separate_by_appearance = true;
                                    view.settings.background.dark_image_path = dest_str;
                                }
                                _ => {
                                    view.settings.background.image_path = dest_str;
                                }
                            }
                            view.settings.sanitize();
                            view.refresh_active_theme();
                            view.sync_wallpaper_texture(cx);
                            view.settings.save();
                            view.wallpaper_error = None;
                        }
                        Err(err) => {
                            view.wallpaper_error = Some(err);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn clear_wallpaper_image(&mut self, slot: u8, cx: &mut Context<Self>) {
        match slot {
            1 => self.settings.background.light_image_path.clear(),
            2 => self.settings.background.dark_image_path.clear(),
            _ => {
                self.settings.background.image_path.clear();
                if !self.settings.background.separate_by_appearance {
                    self.settings.background.mode = BackgroundMode::Solid;
                }
            }
        }
        self.settings.sanitize();
        self.refresh_active_theme();
        self.sync_wallpaper_texture(cx);
        self.settings.save();
        cx.notify();
    }

    pub fn render_wallpaper_backdrop(&self) -> Option<impl IntoElement + use<>> {
        let theme = self.theme;
        let bg = &self.settings.background;
        if !bg.has_visual_background(theme.is_light) {
            return None;
        }
        let tex = self.wallpaper_image.clone()?;
        let fit = match bg.mode {
            BackgroundMode::Gradient => gpui::ObjectFit::Fill,
            _ => bg.fit.to_gpui(),
        };
        let scrim = Hsla {
            a: bg.scrim_alpha(),
            ..theme.app_bg_solid
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .child(img(tex).size_full().object_fit(fit))
                .child(div().absolute().inset_0().bg(scrim)),
        )
    }

    pub fn refresh_mono_fonts(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.mono_font_options =
            AppSettings::curated_mono_fonts(&window.text_system().all_font_names());
        let installed_cnt = self
            .mono_font_options
            .iter()
            .filter(|f| f.installed)
            .count();
        self.theme_notice = Some((format!("找到 {installed_cnt} 种等宽字体"), false));
        cx.notify();
    }

    pub fn sync_system_appearance(&mut self, window: &Window, cx: &mut Context<Self>) {
        let is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        if self.system_is_dark != is_dark {
            self.system_is_dark = is_dark;
            self.refresh_active_theme();
            self.sync_wallpaper_texture(cx);
            cx.notify();
        }
    }

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let next = if self.theme.is_light() {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        self.set_theme_mode(next, cx);
    }

    pub fn set_theme_mode(&mut self, pref: ThemePreference, cx: &mut Context<Self>) {
        self.settings.theme_mode = pref;
        self.refresh_active_theme();
        self.sync_wallpaper_texture(cx);
        self.settings.save();
        cx.notify();
    }

    pub fn select_light_theme(&mut self, theme_id: &str, theme_name: &str, cx: &mut Context<Self>) {
        self.settings.light_theme = theme_id.to_string();
        self.refresh_active_theme();
        self.sync_wallpaper_texture(cx);
        self.settings.save();
        if self.settings.theme_mode == ThemePreference::System && self.system_is_dark {
            self.theme_notice = Some((
                format!("浅色主题换成了「{theme_name}」，系统切到浅色时生效"),
                false,
            ));
        } else if self.settings.theme_mode == ThemePreference::Dark {
            self.theme_notice = Some((format!("浅色主题换成了「{theme_name}」"), false));
        } else {
            self.theme_notice = None;
        }
        cx.notify();
    }

    pub fn select_dark_theme(&mut self, theme_id: &str, theme_name: &str, cx: &mut Context<Self>) {
        self.settings.dark_theme = theme_id.to_string();
        self.refresh_active_theme();
        self.sync_wallpaper_texture(cx);
        self.settings.save();
        if self.settings.theme_mode == ThemePreference::System && !self.system_is_dark {
            self.theme_notice = Some((
                format!("深色主题换成了「{theme_name}」，系统切到深色时生效"),
                false,
            ));
        } else if self.settings.theme_mode == ThemePreference::Light {
            self.theme_notice = Some((format!("深色主题换成了「{theme_name}」"), false));
        } else {
            self.theme_notice = None;
        }
        cx.notify();
    }

    pub fn apply_theme_spec(&mut self, spec: &ThemeSpec, cx: &mut Context<Self>) {
        if spec.is_light {
            self.select_light_theme(&spec.id, &spec.name, cx);
        } else {
            self.select_dark_theme(&spec.id, &spec.name, cx);
        }
    }

    pub fn prompt_import_local_themes(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("选择要导入的主题文件（.itermcolors / .json / .yaml / .toml）".into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    let mut imported = Vec::new();
                    let mut errors = Vec::new();
                    for path in paths {
                        match view.theme_store.import_from_file(&path) {
                            Ok(mut list) => imported.append(&mut list),
                            Err(err) => errors.push(err.to_string()),
                        }
                    }
                    if let Some(first) = imported.first().cloned() {
                        view.apply_theme_spec(&first, cx);
                        view.theme_notice = Some((
                            format!("导入了 {} 个主题，已换上「{}」", imported.len(), first.name),
                            false,
                        ));
                    } else if !errors.is_empty() {
                        view.theme_notice =
                            Some((format!("导入主题失败：{}", errors.join("；")), true));
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn open_online_theme_import_modal(&mut self, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.tools_menu_open = false;
        self.space_popover_open = false;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        let cached = self.iterm2_catalog_cache.clone();
        let need_fetch = cached.is_empty();
        self.modal = ActiveModal::ThemeImport(Box::new(ThemeImportModalState::new(cached)));
        if need_fetch {
            let ui_tx = self.ui_tx.clone();
            self.rt.spawn(async move {
                let res = fetch_iterm2_catalog().await.map_err(|e| e.to_string());
                let _ = ui_tx.send(UiEvent::ThemeCatalogLoaded(res));
            });
        }
        cx.notify();
    }

    pub fn download_online_theme(&mut self, name_or_url: String, cx: &mut Context<Self>) {
        let trimmed = name_or_url.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if let ActiveModal::ThemeImport(st) = &mut self.modal {
            st.importing = Some(trimmed.clone());
            st.error = None;
        }
        let ui_tx = self.ui_tx.clone();
        let hint = trimmed.clone();
        self.rt.spawn(async move {
            let res = fetch_iterm2_scheme(&trimmed)
                .await
                .map_err(|e| e.to_string());
            let _ = ui_tx.send(UiEvent::ThemeSchemeDownloaded {
                name_hint: hint,
                result: res,
            });
        });
        cx.notify();
    }

    pub fn prompt_export_theme(&mut self, theme_id: String, cx: &mut Context<Self>) {
        let Some(spec) = self.theme_store.find(&theme_id) else {
            return;
        };
        let plist = export_itermcolors(&spec);
        let suggested = format!("{}.itermcolors", spec.name.replace('/', "_"));
        let default_dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(dest))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    match std::fs::write(&dest, &plist) {
                        Ok(()) => {
                            view.theme_notice = Some((
                                format!("已导出主题「{}」至 {}", spec.name, dest.display()),
                                false,
                            ));
                        }
                        Err(err) => {
                            view.theme_notice = Some((format!("导出主题失败：{err}"), true));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn prompt_export_all_custom_themes(&mut self, cx: &mut Context<Self>) {
        if self.theme_store.custom_themes().is_empty() {
            self.theme_notice = Some(("还没有导入过主题".into(), true));
            cx.notify();
            return;
        }
        let Ok(json) = self.theme_store.export_all_custom_json() else {
            return;
        };
        let default_dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&default_dir, Some("tact-themes.json"));
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(dest))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    match std::fs::write(&dest, &json) {
                        Ok(()) => {
                            view.theme_notice =
                                Some((format!("导入的主题都导出到 {} 了", dest.display()), false));
                        }
                        Err(err) => {
                            view.theme_notice = Some((format!("导出失败：{err}"), true));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn delete_custom_theme(&mut self, theme_id: &str, cx: &mut Context<Self>) {
        let name = self
            .theme_store
            .find(theme_id)
            .map(|t| t.name)
            .unwrap_or_else(|| theme_id.to_string());
        match self.theme_store.delete_custom(theme_id) {
            Ok(true) => {
                if self.settings.light_theme == theme_id {
                    self.settings.light_theme = "solarized_light".to_string();
                }
                if self.settings.dark_theme == theme_id {
                    self.settings.dark_theme = "solarized_dark".to_string();
                }
                self.refresh_active_theme();
                self.sync_wallpaper_texture(cx);
                self.settings.save();
                self.theme_notice = Some((format!("已删除主题「{name}」"), false));
            }
            Ok(false) => {}
            Err(err) => {
                self.theme_notice = Some((err.to_string(), true));
            }
        }
        cx.notify();
    }

    pub fn update_settings(&mut self, f: impl FnOnce(&mut AppSettings), cx: &mut Context<Self>) {
        f(&mut self.settings);
        self.settings.sanitize();
        self.refresh_active_theme();
        self.sync_wallpaper_texture(cx);
        self.settings.save();
        apply_app_menus(&self.settings.shortcuts, cx);
        cx.notify();
    }

    pub fn open_ssh_manager_page(
        &mut self,
        editing: Option<SshHostProfile>,
        cx: &mut Context<Self>,
    ) {
        self.leave_side_inputs(cx);
        self.refresh_host_visits();
        self.ssh_manager.notice = None;
        self.ssh_manager.picks.clear();
        self.ssh_manager.tools_menu_open = false;
        match editing {
            Some(host) => self.edit_host(host, None, cx),
            None => {
                if self.ssh_manager.pane != HostPane::Form {
                    self.ssh_manager.pane = HostPane::Closed;
                }
            }
        }
        self.open_page_tab(PageTabKind::SshManager, cx);
    }

    /// Refresh the cached host visit timestamps from SQLite once (never called during render).
    pub(crate) fn refresh_host_visits(&mut self) {
        let mut visits = HashMap::new();
        for (name, visit) in self.history.last_commands() {
            visits.insert(name, visit.at);
        }
        for (id, visit) in self.history.visits() {
            visits
                .entry(id)
                .and_modify(|at| *at = (*at).max(visit.at))
                .or_insert(visit.at);
        }
        self.ssh_manager.host_visits = visits;
    }

    /// Record a connection timestamp in memory so "最近连接" updates immediately.
    fn note_host_visit_cached(&mut self, profile: &SshHostProfile) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.ssh_manager.host_visits.insert(profile.id.clone(), now);
        self.ssh_manager
            .host_visits
            .insert(profile.name.clone(), now);
    }

    /// Toggle persistent favorite star (`★`) on any saved or `~/.ssh/config` host.
    pub fn toggle_host_favorite(&mut self, host_id: &str, cx: &mut Context<Self>) {
        let res = self.host_store.write().toggle_favorite(host_id);
        match res {
            Ok(now_fav) => {
                if self.ssh_manager.form.editing_id.as_deref() == Some(host_id) {
                    self.ssh_manager.form.favorite = now_fav;
                    self.ssh_manager.opened_form.favorite = now_fav;
                }
                self.show_toast(
                    if now_fav {
                        "已加入常用收藏"
                    } else {
                        "已取消收藏"
                    },
                    cx,
                );
                cx.notify();
            }
            Err(err) => self.show_toast(format!("保存收藏失败：{err}"), cx),
        }
    }

    /// The one that was shown is gone. The form must not go on editing (and save again) it.
    pub(crate) fn show_another_host(&mut self, cx: &mut Context<Self>) {
        let form = HostFormState::new_empty(self.settings.ssh_auto_warpify);
        self.show_host(None, HostPane::Closed, form, cx);
        self.ssh_manager.previous_id = None;
    }

    /// Open the form for `host`, with one of its folded parts opened.
    pub fn edit_host(
        &mut self,
        host: SshHostProfile,
        part: Option<FormPart>,
        cx: &mut Context<Self>,
    ) {
        self.ssh_manager.unfold_group_and_ancestors(&host.group);
        self.ssh_manager_select_host(host, cx);
        let state = &mut self.ssh_manager;
        state.pane = HostPane::Form;
        state.picks.clear();
        // Without the account and the asset there is little to say about such a host.
        let essential = state.form.is_jumpserver().then_some(FormPart::Way);
        state.open_part = part.or(essential);
        if part == Some(FormPart::Forwards) {
            state.form.focused = HostFormField::PfName;
            self.ssh_mgr_scroll_handle.scroll_to_bottom();
        }
    }

    /// Leave the form without saving, back to what was there before.
    pub fn leave_host_form(&mut self, cx: &mut Context<Self>) {
        let was_editing = self.ssh_manager.form.editing_id.is_some();
        if !was_editing {
            self.ssh_manager.selected_id = self.ssh_manager.previous_id.take();
        }
        match self.chosen_host() {
            Some(host) if was_editing => {
                self.ssh_manager_select_host(host, cx);
            }
            _ => {
                self.ssh_manager.pane = HostPane::Closed;
            }
        }
        cx.notify();
    }

    pub fn connect_from_page(&mut self, host: SshHostProfile, cx: &mut Context<Self>) {
        self.files_wanted_for = None;
        self.upload_wanted = None;
        self.start_window = None;
        self.page = WorkspacePage::Terminal;
        self.start_ssh_connect(host, None, cx);
    }

    /// Show the files of `host`, for which a session is needed.
    pub fn open_files_of(&mut self, host: SshHostProfile, cx: &mut Context<Self>) {
        let is_on_it = |pane: &TerminalPane| {
            pane.session.is_ssh()
                && pane.disconnected_msg.is_none()
                && pane.ssh_profile.as_ref().is_some_and(|p| p.id == host.id)
        };
        let found = self.tabs.iter().enumerate().find_map(|(i, tab)| {
            let pane = tab.panes.iter().position(is_on_it)?;
            Some((i, pane))
        });
        match found {
            Some((tab, pane)) => {
                self.page = WorkspacePage::Terminal;
                self.select_tab(tab, cx);
                self.focus_pane(pane, cx);
                if !self.panel_layout().sftp {
                    self.toggle_side_panel(SidePanel::Sftp, cx);
                }
            }
            None => {
                let id = host.id.clone();
                self.connect_from_page(host, cx);
                self.files_wanted_for = Some(id);
            }
        }
    }

    /// Whether a rule for port forwarding is started along with the connection.
    pub fn toggle_forward_auto_start(&mut self, id: &str, rule: usize, cx: &mut Context<Self>) {
        let saved = self.host_store.read().saved_hosts().to_vec();
        let Some(mut host) = saved.into_iter().find(|host| host.id == id) else {
            return;
        };
        let Some(rule) = host.port_forwards.get_mut(rule) else {
            return;
        };
        rule.auto_start = !rule.auto_start;
        let saved = self.host_store.write().upsert(host);
        if let Err(err) = saved {
            self.show_toast(format!("保存失败：{err}"), cx);
        }
        cx.notify();
    }

    /// Start with a new host in `group`, on the page for it.
    pub fn new_host_in_group(&mut self, group: &str, cx: &mut Context<Self>) {
        self.open_ssh_manager_page(None, cx);
        self.ssh_manager_new_host(cx);
        self.ssh_manager.new_group_open = false;
        self.ssh_manager.form.group = group.to_string();
        self.ssh_manager.opened_form.group = group.to_string();
        // The host is to be seen in the list once it is saved.
        self.ssh_manager.unfold_group_and_ancestors(group);
        cx.notify();
    }

    pub fn ssh_manager_new_host(&mut self, cx: &mut Context<Self>) {
        let mut form = HostFormState::new_empty(self.settings.ssh_auto_warpify);
        if let crate::modals::HostScope::Group(group) = &self.ssh_manager.scope {
            form.group = group.clone();
        }
        self.show_host(None, HostPane::Form, form, cx);
        self.ssh_manager.picks.clear();
    }

    pub fn ssh_manager_select_host(&mut self, profile: SshHostProfile, cx: &mut Context<Self>) {
        let form = HostFormState::from_profile(&profile);
        self.show_host(Some(profile.id), HostPane::Info, form, cx);
    }

    /// Turn to another host. Nothing of what was going on with the one before is left.
    fn show_host(
        &mut self,
        id: Option<String>,
        pane: HostPane,
        form: HostFormState,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.ssh_manager;
        let before = std::mem::replace(&mut state.selected_id, id);
        if before.is_some() {
            state.previous_id = before;
        }
        state.search_focused = false;
        state.group_filter_focused = false;
        state.tools_menu_open = false;
        state.group_menu_open = false;
        state.open_part = None;
        state.testing_connection = false;
        state.message = None;
        state.test_gen = state.test_gen.wrapping_add(1);
        state.pane = pane;
        state.opened_form = form.clone();
        state.form = form;
        self.ssh_mgr_scroll_handle
            .set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    }

    pub fn ssh_manager_test_connection(&mut self, cx: &mut Context<Self>) {
        let (profile, secret, totp_secret) = match self.ssh_manager.form.to_profile() {
            Ok(parsed) => parsed,
            Err(err) => {
                self.ssh_manager.say(err, true);
                cx.notify();
                return;
            }
        };
        self.ssh_manager.testing_connection = true;
        self.ssh_manager.message = None;
        self.ssh_manager.test_gen = self.ssh_manager.test_gen.wrapping_add(1);
        let test_gen = self.ssh_manager.test_gen;

        let agent_socket = (!self.settings.ssh_agent_socket.trim().is_empty())
            .then(|| self.settings.ssh_agent_socket.clone());
        let opts = SshConnectOptions {
            profile: profile.clone(),
            password: secret,
            totp_secret,
            passphrase: None,
            cols: 80,
            rows: 24,
            trust_on_first_use: true,
            agent_socket,
            forward_agent: false,
            asker: Some(self.login_asker()),
            start_in: None,
        };
        let store_snap = self.host_store.read().clone();
        let is_rdp = profile.protocol == HostProtocol::Rdp;
        let (tx, rx) = oneshot::channel::<Result<u128, String>>();
        self.rt.spawn(async move {
            let res = term_ssh::test_host_connection(opts, store_snap)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(res) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    if view.ssh_manager.test_gen != test_gen {
                        return;
                    }
                    view.ssh_manager.testing_connection = false;
                    let (text, is_error) = match res {
                        Ok(ms) if is_rdp => (format!("端口能连上，{ms}ms"), false),
                        Ok(ms) => (format!("能登录，{ms}ms"), false),
                        Err(err) => (format!("连不上：{err}"), true),
                    };
                    view.ssh_manager.say(text, is_error);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub fn ssh_manager_save(&mut self, connect_after: bool, cx: &mut Context<Self>) {
        match self.ssh_manager.form.to_profile() {
            Ok((profile, secret, totp_secret)) => {
                if let Some(pw) = secret
                    && let Err(err) = store_secret(&profile.id, &pw)
                {
                    self.ssh_manager.say(format!("保存密码失败：{err}"), true);
                    cx.notify();
                    return;
                }
                if let Some(totp) = totp_secret
                    && let Err(err) = store_totp_secret(&profile.id, &totp)
                {
                    self.ssh_manager
                        .say(format!("保存动态口令失败：{err}"), true);
                    cx.notify();
                    return;
                }
                if let Err(err) = self.host_store.write().upsert(profile.clone()) {
                    self.ssh_manager.say(format!("保存失败：{err}"), true);
                    cx.notify();
                    return;
                }
                let store_snap = self.host_store.read().clone();
                self.shared
                    .tunnel_daemon
                    .update_host_profile(profile.clone(), store_snap);
                self.ssh_manager.unfold_group_and_ancestors(&profile.group);
                self.ssh_manager_select_host(profile.clone(), cx);
                if connect_after {
                    self.connect_from_page(profile, cx);
                } else {
                    self.show_toast(format!("已保存「{}」", profile.name), cx);
                }
            }
            Err(err) => {
                self.ssh_manager.say(err, true);
                cx.notify();
            }
        }
    }

    pub fn prompt_browse_ssh_key(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择 SSH 私钥文件（如 ~/.ssh/id_ed25519）".into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(first) = paths.into_iter().next()
            {
                let path_str = first.to_string_lossy().to_string();
                let _ = this.update(cx, |view, cx| {
                    view.ssh_manager.form.identity_file = path_str;
                    view.ssh_manager.form.auth = SshAuthMethod::PrivateKey;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn prompt_import_ssh_hosts(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                "选择要导入的文件（加密备份 .mtvault.json / JSON / TOML / OpenSSH config / .rdp）"
                    .into(),
            ),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |view, cx| {
                    let raw = match std::fs::read_to_string(&path) {
                        Ok(s) => s,
                        Err(err) => {
                            view.set_vault_feedback(format!("读不了这个文件：{err}"), true);
                            cx.notify();
                            return;
                        }
                    };
                    if term_ssh::is_encrypted_backup_str(&raw) {
                        if term_ssh::vault_status() == VaultStatus::Locked {
                            view.set_vault_feedback("导入前先解锁。".into(), true);
                            view.open_vault_modal(
                                VaultModalKind::Unlock {
                                    pending_connect: None,
                                    hint: Some("这是加密的备份，导入前先解锁。".into()),
                                },
                                cx,
                            );
                            return;
                        }
                        let filename = path
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string());
                        view.open_vault_modal(
                            VaultModalKind::ImportEncrypted {
                                raw_json: raw,
                                filename,
                            },
                            cx,
                        );
                        return;
                    }
                    let import_res = view.host_store.write().import_from_file(&path);
                    match import_res {
                        Ok(summary) => {
                            view.set_vault_feedback(
                                format!(
                                    "导入完成：新增 {} 台、更新 {} 台主机",
                                    summary.added, summary.updated
                                ),
                                false,
                            );
                        }
                        Err(err) => {
                            view.set_vault_feedback(format!("导入失败：{err}"), true);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn prompt_export_encrypted_backup(&mut self, cx: &mut Context<Self>) {
        if term_ssh::vault_status() == VaultStatus::Locked {
            self.open_vault_modal(
                VaultModalKind::Unlock {
                    pending_connect: None,
                    hint: Some("备份里有密码，导出前先解锁。".into()),
                },
                cx,
            );
            return;
        }
        self.open_vault_modal(VaultModalKind::ExportEncrypted, cx);
    }

    pub fn open_vault_modal(&mut self, kind: VaultModalKind, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.tools_menu_open = false;
        self.space_popover_open = false;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::VaultPrompt(Box::new(VaultModalState::from_kind(kind)));
        cx.notify();
    }

    pub fn lock_local_vault(&mut self, cx: &mut Context<Self>) {
        term_ssh::vault_lock();
        self.set_vault_feedback("已锁定".into(), false);
        cx.notify();
    }

    pub fn set_vault_feedback(&mut self, msg: String, is_error: bool) {
        self.vault_notice = Some((msg.clone(), is_error));
        self.ssh_manager.notice = Some((msg.clone(), is_error));
        if let Some(tab) = self.active_tab_mut() {
            tab.status_banner = Some((msg, is_error));
        }
    }

    pub fn submit_vault_modal(&mut self, cx: &mut Context<Self>) {
        let modal = std::mem::replace(&mut self.modal, ActiveModal::None);
        let ActiveModal::VaultPrompt(mut vp) = modal else {
            self.modal = modal;
            return;
        };

        let result: Result<Option<SshHostProfile>, String> = match &vp.kind {
            VaultModalKind::SetMasterPassword => {
                if vp.new_password.chars().count() < 4 {
                    Err("主密码至少要 4 位".into())
                } else if vp.new_password != vp.confirm_password {
                    Err("两次输入的不一样".into())
                } else {
                    term_ssh::vault_set_master_password(None, &vp.new_password)
                        .map(|()| None)
                        .map_err(|e| e.to_string())
                }
            }
            VaultModalKind::ChangeMasterPassword => {
                if vp.current_password.is_empty() {
                    Err("请输入现在的主密码".into())
                } else if vp.new_password.chars().count() < 4 {
                    Err("新的主密码至少要 4 位".into())
                } else if vp.new_password != vp.confirm_password {
                    Err("两次输入的不一样".into())
                } else {
                    term_ssh::vault_set_master_password(
                        Some(&vp.current_password),
                        &vp.new_password,
                    )
                    .map(|()| None)
                    .map_err(|e| e.to_string())
                }
            }
            VaultModalKind::Unlock {
                pending_connect, ..
            } => {
                if vp.current_password.is_empty() {
                    Err("请输入主密码".into())
                } else {
                    let pending = pending_connect.as_deref().cloned();
                    term_ssh::vault_unlock(&vp.current_password)
                        .map(|()| pending)
                        .map_err(|e| e.to_string())
                }
            }
            VaultModalKind::ExportEncrypted => {
                if vp.new_password.chars().count() < 4 {
                    Err("备份密码至少要 4 位".into())
                } else if vp.new_password != vp.confirm_password {
                    Err("两次输入的不一样".into())
                } else {
                    match self
                        .host_store
                        .read()
                        .export_encrypted_backup(&vp.new_password)
                    {
                        Ok(encrypted_body) => {
                            self.ime_marked_text = None;
                            let default_dir = dirs::download_dir()
                                .or_else(dirs::home_dir)
                                .unwrap_or_else(|| PathBuf::from("."));
                            let rx = cx.prompt_for_new_path(
                                &default_dir,
                                Some("tact-backup.mtvault.json"),
                            );
                            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                                if let Ok(Ok(Some(dest))) = rx.await {
                                    let _ = this.update(cx, |view, cx| {
                                        match std::fs::write(&dest, &encrypted_body) {
                                            Ok(()) => {
                                                view.set_vault_feedback(
                                                    format!("已备份到 {}", dest.display()),
                                                    false,
                                                );
                                            }
                                            Err(err) => {
                                                view.set_vault_feedback(
                                                    format!("备份失败：{err}"),
                                                    true,
                                                );
                                            }
                                        }
                                        cx.notify();
                                    });
                                }
                            })
                            .detach();
                            cx.notify();
                            return;
                        }
                        Err(err) => Err(err.to_string()),
                    }
                }
            }
            VaultModalKind::ImportEncrypted { raw_json, filename } => {
                if vp.current_password.is_empty() {
                    Err("请输入备份密码".into())
                } else {
                    let fname = filename.clone();
                    let import_res = self
                        .host_store
                        .write()
                        .import_encrypted_backup(raw_json, &vp.current_password);
                    match import_res {
                        Ok(sum) => {
                            self.ime_marked_text = None;
                            self.set_vault_feedback(
                                format!(
                                    "已从 {} 导入：新增 {} 台、更新 {} 台主机，{} 条密码和口令",
                                    fname, sum.added, sum.updated, sum.secrets_restored
                                ),
                                false,
                            );
                            cx.notify();
                            return;
                        }
                        Err(err) => Err(err.to_string()),
                    }
                }
            }
        };

        match result {
            Ok(pending_connect) => {
                self.ime_marked_text = None;
                let feedback = match &vp.kind {
                    VaultModalKind::SetMasterPassword => "已设置主密码",
                    VaultModalKind::ChangeMasterPassword => "已修改主密码",
                    VaultModalKind::Unlock { .. } => "已解锁",
                    _ => "操作完成",
                };
                self.set_vault_feedback(feedback.into(), false);
                self.boot_persistent_tunnels();
                self.shared.tunnel_daemon.notify_wake();
                if let Some(profile) = pending_connect {
                    self.start_ssh_connect(profile, None, cx);
                } else {
                    cx.notify();
                }
            }
            Err(err_msg) => {
                vp.error = Some(err_msg);
                self.modal = ActiveModal::VaultPrompt(vp);
                cx.notify();
            }
        }
    }

    pub fn prompt_export_ssh_hosts(&mut self, as_json: bool, cx: &mut Context<Self>) {
        let default_dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let suggested = if as_json {
            "ssh_hosts.json"
        } else {
            "ssh_config"
        };
        let rx = cx.prompt_for_new_path(&default_dir, Some(suggested));
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(dest))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    let content_res = if as_json {
                        view.host_store.read().export_json()
                    } else {
                        Ok(view.host_store.read().export_ssh_config())
                    };
                    match content_res.and_then(|body| Ok(std::fs::write(&dest, body)?)) {
                        Ok(()) => {
                            view.ssh_manager.notice = Some((
                                format!(
                                    "已导出到 {}。里面没有密码，要连密码一起带走请用「备份」",
                                    dest.display()
                                ),
                                false,
                            ));
                        }
                        Err(err) => {
                            view.ssh_manager.notice = Some((format!("导出失败：{err}"), true));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn refresh_sftp_dir(&mut self, tab_id: Uuid, path: String, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_by_session_id_mut(tab_id) else {
            return;
        };
        let Some(sftp) = pane.session.sftp() else {
            return;
        };
        pane.sftp_cwd = path.clone();
        pane.sftp_loading = true;
        pane.sftp_error = None;
        let ui_tx = self.ui_tx.clone();
        self.rt
            .spawn(async move { list_for_panel(&sftp, &ui_tx, tab_id, path).await });
        cx.notify();
    }

    pub fn prompt_sftp_upload(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("选择要上传的文件或文件夹".into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    view.upload_external_paths(paths, cx);
                });
            }
        })
        .detach();
    }

    pub fn download_sftp_file(&mut self, remote_path: String, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let Some(sftp) = tab.session.sftp() else {
            return;
        };
        let tab_id = tab.id;
        let dest = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
        tab.status_banner = Some((format!("正在下载 {remote_path} 到 ~/Downloads…"), false));
        tab.sftp_tab = SftpDrawerTab::Transfers;
        self.open_sftp_panel(tab_id);
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            match sftp.download_file(&remote_path, &dest).await {
                Ok(local_path) => {
                    let renamed = local_path.file_name() != Path::new(&remote_path).file_name();
                    let note = if renamed {
                        "，原有的同名文件没有动"
                    } else {
                        ""
                    };
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("已下载到 {}{note}", local_path.display()),
                        is_error: false,
                    });
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("下载失败：{err}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn retry_sftp_transfer(&mut self, tab_id: Uuid, task_id: Uuid, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_by_session_id(tab_id) else {
            return;
        };
        let Some(sftp) = pane.session.sftp() else {
            return;
        };
        let cwd = pane.sftp_cwd.clone();
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            match sftp.retry_transfer(task_id).await {
                Ok(()) => {
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: "重试传输已完成".into(),
                        is_error: false,
                    });
                    list_for_panel(&sftp, &ui_tx, tab_id, cwd).await;
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("重试传输失败：{err}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn delete_sftp_entry(&mut self, remote_path: String, is_dir: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let Some(sftp) = tab.session.sftp() else {
            return;
        };
        let tab_id = tab.id;
        let cwd = tab.sftp_cwd.clone();
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let res = if is_dir {
                sftp.remove_dir(&remote_path).await
            } else {
                sftp.remove_file(&remote_path).await
            };
            match res {
                Ok(()) => {
                    list_for_panel(&sftp, &ui_tx, tab_id, cwd).await;
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("删除失败：{err}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn create_sftp_folder(&mut self, name: String, cx: &mut Context<Self>) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let Some(sftp) = tab.session.sftp() else {
            return;
        };
        let tab_id = tab.id;
        let cwd = tab.sftp_cwd.clone();
        let target = term_ssh::join_remote_path(&cwd, trimmed);
        tab.sftp_new_folder_name = None;
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            match sftp.create_dir(&target).await {
                Ok(()) => {
                    list_for_panel(&sftp, &ui_tx, tab_id, cwd).await;
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("创建目录失败：{err}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn navigate_sftp_up(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let tab_id = tab.id;
        if let Some(parent) = remote_parent_dir(&tab.sftp_cwd) {
            if let Some(t) = self.active_tab_mut() {
                t.sftp_follow_cwd = false;
            }
            self.refresh_sftp_dir(tab_id, parent, cx);
        }
    }

    fn handle_ui_events_batch(&mut self, events: Vec<UiEvent>, cx: &mut Context<Self>) {
        let mut needs_redraw = false;
        for ev in events {
            if self.handle_ui_event(ev, cx) {
                needs_redraw = true;
            }
        }
        if self.show_next_dialog() || needs_redraw {
            cx.notify();
        }
    }

    /// Returns `true` only when the event mutated state visible in the current window view,
    /// avoiding redundant whole-window GPUI re-renders on background tabs or hidden pages.
    fn handle_ui_event(&mut self, ev: UiEvent, cx: &mut Context<Self>) -> bool {
        match ev {
            UiEvent::SessionNotice { tab_id, notice } => {
                let mut sftp_sync_path: Option<String> = None;
                let mut record_history: Option<(String, String, String, i32, u64)> = None;
                let mut audit_payload: Option<term_core::AuditEntry> = None;
                let mut lost = None;
                let mut sidecar_target: Option<ParsedSshCommand> = None;
                let is_output_only = matches!(
                    &notice,
                    SessionNotice::EngineEvent(TerminalEvent::OutputUpdated)
                );

                let mut need_context_refresh = false;
                let mut is_another_host = false;
                let mut back_to_local = false;
                let mut has_finished = false;
                let mut typed_ahead = None;
                let mut visited: Option<(SshHostProfile, String)> = None;
                let is_in_view =
                    self.page == WorkspacePage::Terminal && self.is_session_visible(tab_id);
                if let Some(tab) = self.pane_by_session_id_mut(tab_id) {
                    match notice {
                        SessionNotice::SshSidecarNeeded(parsed) => {
                            sidecar_target = Some(parsed);
                        }
                        SessionNotice::EngineEvent(engine_ev) => match engine_ev {
                            TerminalEvent::HookInitialized { .. } => {
                                need_context_refresh = true;
                                is_another_host = tab.session.is_behind_menu()
                                    || tab.session.is_on_another_host();
                                if is_another_host {
                                    tab.editor.autosuggestion = None;
                                    tab.completion.close();
                                    tab.completion_latest_req
                                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                }
                            }
                            // No banner: `sudo -i` or `docker exec` end up here too, and for SSH
                            // the outcome follows as `SidecarAttached` / `SidecarFailed`.
                            TerminalEvent::SubshellEntered { cwd, .. } => {
                                need_context_refresh = true;
                                is_another_host = true;
                                tab.editor.autosuggestion = None;
                                tab.completion.close();
                                tab.completion_latest_req
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if !tab.session.has_sftp() {
                                    tab.sftp_cwd = cwd;
                                }
                                tab.scroll_handle.scroll_to_bottom();
                            }
                            TerminalEvent::SubshellExited { .. } => {
                                need_context_refresh = true;
                                is_another_host = true;
                                back_to_local = true;
                                tab.editor.autosuggestion = None;
                                tab.completion.close();
                                tab.completion_latest_req
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if !tab.session.is_native_ssh() {
                                    tab.ssh_profile = None;
                                    tab.is_production = false;
                                }
                                tab.pending_sidecar_profile = None;
                                tab.sidecar_needs_password = false;
                                tab.sftp_entries.clear();
                                tab.remote_metrics = None;
                                tab.samples.clear();
                                tab.measured_at = None;
                                tab.measures_anyway = false;
                                tab.cpu_delta = term_ssh::CpuDeltaState::default();
                                tab.metrics_rev = tab.metrics_rev.wrapping_add(1);
                                // Whatever it said was about the session that just ended.
                                tab.status_banner = None;
                                tab.scroll_handle.scroll_to_bottom();
                            }
                            TerminalEvent::CommandFinished {
                                block_id,
                                exit_code,
                                duration_ms,
                                cwd,
                                ..
                            } => {
                                need_context_refresh = true;
                                has_finished = true;
                                visited = visit_of(tab, &cwd);
                                tab.has_news = !is_in_view;
                                tab.record_recent_dir(&cwd);
                                if let Some(b) = tab
                                    .session
                                    .blocks_snapshot()
                                    .into_iter()
                                    .find(|b| b.id == block_id)
                                {
                                    if tab.is_production {
                                        let grp = tab
                                            .ssh_profile
                                            .as_ref()
                                            .map(|p| p.group.clone())
                                            .unwrap_or_else(|| "生产环境".into());
                                        audit_payload = Some(term_core::AuditEntry {
                                            timestamp: chrono::Local::now()
                                                .format("%Y-%m-%d %H:%M:%S")
                                                .to_string(),
                                            host: tab.session.host_key(),
                                            group: grp,
                                            is_production: true,
                                            user: tab.session.user(),
                                            cwd: b.cwd.clone(),
                                            command: b.command.clone(),
                                            exit_code,
                                            duration_ms,
                                            output_excerpt: b.plain_output(),
                                        });
                                    }
                                    record_history = Some((
                                        b.command,
                                        b.cwd,
                                        tab.session.host_key(),
                                        exit_code,
                                        duration_ms,
                                    ));
                                }
                                if tab.session.has_sftp()
                                    && tab.sftp_follow_cwd
                                    && cwd != tab.sftp_cwd
                                {
                                    sftp_sync_path = Some(cwd);
                                }
                            }
                            TerminalEvent::CwdChanged { cwd, .. } => {
                                need_context_refresh = true;
                                visited = visit_of(tab, &cwd);
                                tab.record_recent_dir(&cwd);
                                if tab.session.has_sftp()
                                    && tab.sftp_follow_cwd
                                    && cwd != tab.sftp_cwd
                                {
                                    sftp_sync_path = Some(cwd);
                                }
                            }
                            TerminalEvent::CommandStarted { .. } => {
                                tab.scroll_handle.scroll_to_bottom();
                                self.settle_after(BRIEFLY, tab_id, cx);
                            }
                            TerminalEvent::AltScreenChanged(true) => self.settle(tab_id, cx),
                            TerminalEvent::AltScreenChanged(false) => {
                                self.settle_after(BRIEFLY, tab_id, cx);
                            }
                            TerminalEvent::TypedAhead(text) => typed_ahead = Some(text),
                            _ => {}
                        },
                        SessionNotice::Disconnected(reason) => lost = Some(reason),
                    }
                }
                if let Some(text) = typed_ahead {
                    self.take_back_typed(tab_id, &text, cx);
                }
                if need_context_refresh {
                    if let Some(pane) = self.pane_by_session_id_mut(tab_id)
                        && pane.session.is_recorded()
                    {
                        // The command may have changed it, and it is not looked up again by itself.
                        pane.prompt_context = Default::default();
                        pane.knows_context = false;
                    }
                    self.poll_prompt_context_of(tab_id);
                }
                if let Some((host, cwd)) = visited {
                    self.note_visit(&host, &cwd);
                }
                if is_another_host && let Some(pane) = self.pane_by_session_id(tab_id) {
                    let host = pane.session.host_key();
                    let recent = self.history.recent_commands(Some(&host), 200);
                    if let Some(pane) = self.pane_by_session_id_mut(tab_id) {
                        pane.history_items = recent;
                    }
                }
                if has_finished {
                    self.run_next_command(tab_id, cx);
                }
                if back_to_local
                    && self.page == WorkspacePage::Terminal
                    && self.is_session_visible(tab_id)
                {
                    if self.monitor_open && self.active_tab().is_some_and(|t| t.id == tab_id) {
                        self.monitor_open = false;
                    }
                    self.show_toast("已返回本地终端", cx);
                }
                if let Some(reason) = lost {
                    self.on_lost(tab_id, reason);
                }
                if self.settings.audit_prod_sessions
                    && let Some(entry) = audit_payload
                {
                    std::thread::spawn(move || {
                        let _ = term_core::append_audit_entry(entry);
                    });
                }

                if let Some((cmd, cwd, host, code, duration_ms)) = record_history {
                    let trimmed = cmd.trim().to_string();
                    if !trimmed.is_empty() && !cmd.starts_with(' ') {
                        if let Some(tab) = self.pane_by_session_id_mut(tab_id) {
                            tab.history_items.retain(|h| h != &trimmed);
                            tab.history_items.insert(0, trimmed);
                            if tab.history_items.len() > 200 {
                                tab.history_items.truncate(200);
                            }
                        }
                        let hist = Arc::clone(&self.history);
                        let cmd_bg = cmd.clone();
                        let cwd_bg = cwd.clone();
                        let host_bg = host.clone();
                        self.rt.spawn_blocking(move || {
                            let _ = hist.record(&cmd_bg, &cwd_bg, &host_bg, code);
                        });
                    }
                    let threshold_ms = self.settings.notify_long_command_secs.saturating_mul(1000);
                    if threshold_ms > 0 && duration_ms >= threshold_ms && !self.window_is_active {
                        let secs = duration_ms as f64 / 1000.0;
                        let status_label = if code == 0 {
                            format!("已完成 ({secs:.1}s)")
                        } else {
                            format!("失败退出码 {code} ({secs:.1}s)")
                        };
                        let short_cmd: String = cmd.chars().take(60).collect();
                        crate::links::send_macos_notification(
                            "Tact 命令完成",
                            &format!("{host} · {status_label}"),
                            &short_cmd,
                        );
                    }
                }
                if let Some(parsed) = sidecar_target {
                    let already_attached = self.pane_by_session_id(tab_id).is_some_and(|tab| {
                        tab.session.ssh_connection().is_some()
                            || tab.pending_sidecar_profile.is_some()
                    });
                    if !already_attached {
                        let profile = self.profile_at(&parsed);
                        let is_prod = self.host_store.read().is_host_production(&profile);
                        if let Some(tab) = self.pane_by_session_id_mut(tab_id) {
                            tab.ssh_profile = Some(profile.clone());
                            tab.is_production = is_prod;
                        }
                        self.start_sidecar_ssh(tab_id, profile, None, cx);
                    }
                }
                if let Some(path) = sftp_sync_path {
                    self.refresh_sftp_dir(tab_id, path, cx);
                }
                if is_output_only {
                    is_in_view
                } else {
                    self.page == WorkspacePage::Terminal || self.windows_at_side()
                }
            }
            UiEvent::SshConnected {
                connect_id,
                profile,
                space_id,
                session,
            } => {
                self.finish_connecting(Some(connect_id));
                let is_wanted = self.files_wanted_for.as_ref() == Some(&profile.id);
                if is_wanted {
                    self.files_wanted_for = None;
                }
                let open_sftp = self.settings.sftp_open_on_connect || is_wanted;
                // That is where everybody starts.
                self.note_visit(&profile, "~");
                self.attach_session_tab_in_space(
                    space_id,
                    session,
                    Some(profile.clone()),
                    open_sftp,
                    true,
                    cx,
                );
                self.take_place_of_start(&profile, cx);
                self.go_on_with_wanted_upload(&profile, cx);
                true
            }
            UiEvent::StartPageFound { key, page } => {
                self.start_pages.insert(key, *page);
                // The list of transfers shows the uploads that can be taken up again.
                self.start_page_for.get().is_some() || self.panel_layout().sftp
            }
            UiEvent::SplitPaneConnected {
                connect_id,
                tab_id,
                layout,
                profile,
                session,
            } => {
                self.finish_connecting(Some(connect_id));
                let is_prod = self.host_store.read().is_host_production(&profile);
                self.attach_pane_to_tab(tab_id, layout, session, Some(profile), is_prod, cx);
                true
            }
            UiEvent::SshConnectFailed {
                connect_id,
                profile,
                error,
            } => {
                self.login_failed(Some(connect_id), profile, &error, cx);
                true
            }
            UiEvent::LoginAsked(question) => {
                self.login_dialogs
                    .push_back(LoginDialog::Question(question));
                true
            }
            UiEvent::SidecarAttached { tab_id, conn } => {
                let is_still_ssh = self
                    .pane_by_session_id(tab_id)
                    .is_some_and(|t| t.session.is_ssh());
                if !is_still_ssh {
                    conn.close();
                    return false;
                }
                let profile = conn.profile.clone();
                let is_prod = self.host_store.read().is_host_production(&profile);
                let history = Arc::clone(&self.history);
                let mut sync_cwd = None;
                let mut needs_completion_refresh = false;
                if let Some(tab) = self.pane_by_session_id_mut(tab_id) {
                    tab.session.attach_sidecar(conn);
                    let host = tab.session.host_key();
                    tab.history_items = history.recent_commands(Some(&host), 200);
                    tab.editor.autosuggestion = None;
                    tab.completion.close();
                    tab.completion_latest_req
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    needs_completion_refresh = !tab.editor.text().is_empty();
                    tab.ssh_profile = Some(profile);
                    tab.is_production = is_prod;
                    tab.pending_sidecar_profile = None;
                    tab.sidecar_needs_password = false;
                    tab.metrics_rev = tab.metrics_rev.wrapping_add(1);
                    let cwd = tab.session.cwd();
                    tab.sftp_cwd = cwd.clone();
                    tab.status_banner = None;
                    sync_cwd = Some(cwd);
                }
                if needs_completion_refresh {
                    self.refresh_completions_of(tab_id, cx);
                }
                if self.page == WorkspacePage::Terminal && self.is_session_visible(tab_id) {
                    self.show_toast("已连上 SFTP", cx);
                }
                if self.settings.sftp_open_on_connect {
                    self.open_sftp_panel(tab_id);
                }
                if let Some(cwd) = sync_cwd {
                    self.refresh_sftp_dir(tab_id, cwd, cx);
                }
                true
            }
            UiEvent::SidecarFailed {
                tab_id,
                profile,
                error,
                is_attended,
            } => {
                let Some(tab) = self.pane_by_session_id_mut(tab_id) else {
                    return false;
                };
                if !tab.session.is_ssh() {
                    return false;
                }
                tab.pending_sidecar_profile = Some(profile.clone());
                tab.sidecar_needs_password = true;
                match error.downcast_ref::<LoginError>() {
                    _ if !is_attended => {
                        tab.status_banner = Some((
                            "点「启用 SFTP」再输一次密码，就能传文件和补全远程路径".into(),
                            false,
                        ));
                    }
                    Some(LoginError::Cancelled) => {}
                    Some(LoginError::NeedsPassword { was_refused }) => {
                        self.ask_for_password(profile, Some(tab_id), *was_refused);
                    }
                    _ => {
                        tab.status_banner = Some((format!("没能启用 SFTP：{error:#}"), true));
                    }
                }
                true
            }
            UiEvent::SftpListed {
                tab_id,
                path,
                entries,
            } => {
                let mut updated = false;
                if let Some(tab) = self.pane_by_session_id_mut(tab_id)
                    && tab.sftp_cwd == path
                {
                    tab.sftp_loading = false;
                    match entries {
                        Ok(list) => {
                            tab.sftp_entries = list;
                            tab.sftp_error = None;
                        }
                        Err(_) if tab.disconnected_msg.is_some() => {
                            tab.sftp_error = Some(NOT_LISTED.into());
                        }
                        Err(err) => {
                            tab.sftp_error = Some(err);
                        }
                    }
                    updated = true;
                }
                updated
                    && self.page == WorkspacePage::Terminal
                    && self.panel_layout().sftp
                    && self.is_session_visible(tab_id)
            }
            UiEvent::SftpMessage {
                tab_id,
                msg,
                is_error,
            } => {
                // Nothing goes well without a connection, and it says so there already.
                let is_shown =
                    |pane: &&mut TerminalPane| !is_error || pane.disconnected_msg.is_none();
                if let Some(tab) = self.pane_by_session_id_mut(tab_id).filter(is_shown) {
                    tab.status_banner = Some((msg, is_error));
                }
                self.page == WorkspacePage::Terminal && self.is_session_visible(tab_id)
            }
            UiEvent::UploadPlanned(upload) => {
                self.on_upload_planned(upload, cx);
                true
            }
            UiEvent::SftpFileLoaded {
                tab_id,
                remote_path,
                result,
            } => {
                if let ActiveModal::RemoteFileEditor(st) = &mut self.modal
                    && st.tab_id == tab_id
                    && st.remote_path == remote_path
                {
                    st.loading = false;
                    match result {
                        Ok(text) => {
                            st.original_text = text.clone();
                            st.editor.set_text(text);
                            st.editor.set_cursor_line_col(0, 0, false);
                            st.error = None;
                            st.status = None;
                        }
                        Err(err) => {
                            st.error = Some(err);
                        }
                    }
                    true
                } else {
                    false
                }
            }
            UiEvent::SftpFileSaved {
                tab_id,
                remote_path,
                saved_content,
                result,
            } => {
                if let ActiveModal::RemoteFileEditor(st) = &mut self.modal
                    && st.tab_id == tab_id
                    && st.remote_path == remote_path
                {
                    st.saving = false;
                    match result {
                        Ok(bytes) => {
                            st.original_text = saved_content;
                            st.error = None;
                            st.status = Some(format!(
                                "已保存 ({})",
                                term_ssh::format_human_size(bytes as u64)
                            ));
                        }
                        Err(err) => {
                            st.error = Some(format!("保存失败：{err}"));
                            st.status = None;
                        }
                    }
                    true
                } else {
                    false
                }
            }
            UiEvent::SftpRefreshTick => {
                let daemon_rev = self.shared.tunnel_daemon.revision();
                if self.daemon_rev_shown.replace(daemon_rev) != daemon_rev {
                    return true;
                }
                if self.page == WorkspacePage::Tunnels
                    && self.shared.tunnel_daemon.active_rule_count() > 0
                {
                    return true;
                }
                let counts = self.page == WorkspacePage::Terminal || self.windows_at_side();
                if counts && self.seconds_counted() != self.seconds_shown.get() {
                    return true;
                }
                if self.page != WorkspacePage::Terminal || !self.panel_layout().sftp {
                    return false;
                }
                let sftp_tab_mode = self
                    .active_tab()
                    .map(|t| t.sftp_tab)
                    .unwrap_or(SftpDrawerTab::Files);
                let has_active_transfers = self.active_tab().is_some_and(|tab| {
                    tab.session.sftp().is_some_and(|sftp| {
                        sftp.transfers_snapshot()
                            .iter()
                            .any(|t| !t.status.is_finished())
                    })
                });
                let has_active_tunnels = self.active_tab().is_some_and(|tab| {
                    tab.sftp_tab == SftpDrawerTab::Tunnels
                        && tab
                            .session
                            .tunnels()
                            .is_some_and(|t| t.statuses().iter().any(|s| s.running))
                });
                // When viewing the Files tab, repaint ONLY the child SftpTransferTickerView entity
                // (ZERO root WorkspaceView re-renders during multi-GB transfers!).
                if has_active_transfers && sftp_tab_mode == SftpDrawerTab::Files {
                    self.sftp_ticker_view.update(cx, |v, cx| v.tick(cx));
                    return false;
                }
                has_active_transfers || has_active_tunnels
            }
            UiEvent::TelemetryTick => {
                self.telemetry_probe_tick = self.telemetry_probe_tick.wrapping_add(1);
                if self.telemetry_probe_tick.is_multiple_of(5) {
                    self.probe_idle_ssh_sessions();
                }
                if self.page != WorkspacePage::Terminal {
                    return false;
                }
                if self.show_config_notices() {
                    return true;
                }
                self.trigger_telemetry_poll();
                if let Some(id) = self.active_tab().map(|tab| tab.id) {
                    self.poll_prompt_context_of(id);
                }
                !self.rdp_sessions.is_empty()
            }
            UiEvent::TelemetryUpdated {
                session_id,
                mut metrics,
                cpu_delta,
                has_details,
            } => {
                let is_in_front = self.active_tab().is_some_and(|tab| tab.id == session_id);
                let Some(pane) = self.pane_by_session_id_mut(session_id) else {
                    return false;
                };
                // How busy it is and how much goes in and out takes two samples to tell, with some
                // time in between.
                let is_first = pane.cpu_delta.prev_sample_ms == 0;
                let is_early = pane
                    .measured_at
                    .is_some_and(|at| at.elapsed() < Duration::from_millis(700));
                if let Some(before) = &pane.remote_metrics {
                    if !has_details {
                        metrics.top_procs.clone_from(&before.top_procs);
                        metrics.gpus.clone_from(&before.gpus);
                    }
                    if !has_details || is_early {
                        metrics.disk_read_bps = before.disk_read_bps;
                        metrics.disk_write_bps = before.disk_write_bps;
                    }
                    if is_early {
                        metrics.cpu_pct = before.cpu_pct;
                        metrics.net_rx_bps = before.net_rx_bps;
                        metrics.net_tx_bps = before.net_tx_bps;
                    }
                }
                if !is_early {
                    pane.cpu_delta = cpu_delta;
                    pane.measured_at = Some(Instant::now());
                }
                if !is_first && !is_early {
                    pane.keep_sample(Sample {
                        at: Instant::now(),
                        cpu: metrics.cpu_pct,
                        down: metrics.net_rx_bps,
                        up: metrics.net_tx_bps,
                    });
                }
                pane.remote_metrics = Some(metrics);
                pane.metrics_rev = pane.metrics_rev.wrapping_add(1);
                let data = Self::monitor_data_of(pane);
                if is_first {
                    cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        let _ = this.update(cx, |view, _| view.trigger_telemetry_poll());
                    })
                    .detach();
                }
                if is_in_front {
                    self.update_monitor(data, cx);
                }
                false
            }
            UiEvent::PromptContextUpdated {
                session_id,
                context,
            } => {
                let is_visible = self.is_session_visible(session_id);
                let Some(pane) = self.pane_by_session_id_mut(session_id) else {
                    return false;
                };
                let is_news = !pane.knows_context || pane.prompt_context != context;
                pane.knows_context = true;
                pane.prompt_context = context;
                is_news && self.page == WorkspacePage::Terminal && is_visible
            }
            UiEvent::RdpConnected {
                connect_id,
                session,
            } => {
                self.finish_connecting(Some(connect_id));
                self.note_visit(&session.profile, "");
                let msg = if let Some(ref b) = session.via_bastion {
                    format!(
                        "已经过「{b}」({}) 用 {} 打开",
                        session.local_endpoint, session.client_name
                    )
                } else {
                    format!("已用 {} 打开 {}", session.client_name, session.profile.name)
                };
                self.rdp_sessions.push(session);
                if let Some(tab) = self.active_tab_mut() {
                    tab.status_banner = Some((msg, false));
                }
                true
            }
            UiEvent::RdpConnectFailed {
                connect_id,
                profile,
                error,
            } => {
                self.finish_connecting(Some(connect_id));
                if error.downcast_ref() != Some(&LoginError::Cancelled) {
                    self.show_connect_error(&profile, &error, cx);
                }
                true
            }
            UiEvent::CompletionsReady {
                tab_id,
                request,
                autosuggestion,
                result,
            } => {
                let then = self.pane_by_session_id_mut(tab_id).and_then(|t| {
                    if t.completion.is_waiting_for(request, &t.editor) {
                        t.editor.autosuggestion = autosuggestion;
                    }
                    t.completion.receive(request, result, &mut t.editor)
                });
                if then == Some(Then::Refresh) {
                    self.refresh_completions_of(tab_id, cx);
                }
                then.is_some()
                    && self.page == WorkspacePage::Terminal
                    && self.is_session_visible(tab_id)
            }
            UiEvent::McpCommand(cmd) => {
                self.handle_mcp_command(cmd, cx);
                true
            }
            UiEvent::McpServerReady(res) => {
                match res {
                    Ok(handle) => {
                        self.mcp_server = Some(handle);
                        self.mcp_server_error = None;
                    }
                    Err(err) => {
                        self.mcp_server = None;
                        self.mcp_server_error = Some(err);
                    }
                }
                true
            }
            UiEvent::McpSshConnected {
                space_id,
                agent_name,
                profile,
                result,
                reply,
            } => {
                if let Some(sp) = self.spaces.iter_mut().find(|s| s.id == space_id)
                    && let SpaceKind::Agent {
                        busy, active_task, ..
                    } = &mut sp.kind
                {
                    *busy = false;
                    *active_task = None;
                }
                match result {
                    Ok(session) => {
                        // It may have been closed while the connection was being made.
                        let space_id = self.ensure_agent_space(&agent_name);
                        let sid = session.id;
                        let cwd = session.cwd();
                        let has_sftp = session.has_sftp();
                        let space_name = self
                            .spaces
                            .iter()
                            .find(|s| s.id == space_id)
                            .map(|s| s.name.clone())
                            .unwrap_or_else(|| agent_name.clone());
                        // ego-lite core UX: attach inside the isolated AI Space WITHOUT stealing the user's active tab!
                        self.attach_session_tab_in_space(
                            space_id,
                            session,
                            Some(profile.clone()),
                            false,
                            false,
                            cx,
                        );
                        let _ = reply.send(Ok(serde_json::json!({
                            "session_id": sid.to_string(),
                            "host": profile.name,
                            "group": profile.group,
                            "space_name": space_name,
                            "cwd": cwd,
                            "has_sftp": has_sftp,
                            "message": "已在隔离的 AI Agent 工作区建立连接（不干扰用户当前操作）"
                        })));
                    }
                    Err(err) => {
                        self.discard_unused_agent_space(space_id, cx);
                        let login = err.downcast_ref::<LoginError>();
                        let err = match login.filter(|err| err.needs_the_user()) {
                            Some(reason) => anyhow::anyhow!(
                                "登录「{}」失败：{reason}。请让用户先在 Tact 里自己连接它，\
                                 再用 list_sessions 找到那个会话",
                                profile.name
                            ),
                            None => err,
                        };
                        let _ = reply.send(Err(err));
                    }
                }
                true
            }
            UiEvent::SpaceHoverLeaveCheck(gen_id) => {
                if self.space_hover_gen == gen_id
                    && !self.space_hover_trigger
                    && !self.space_hover_popover
                    && self.space_popover_open
                {
                    self.space_popover_open = false;
                    true
                } else {
                    false
                }
            }
            UiEvent::SpaceHudExpire(seq) => {
                if self.space_hud.as_ref().is_some_and(|(s, ..)| *s == seq) {
                    self.space_hud = None;
                    true
                } else {
                    false
                }
            }
            UiEvent::ToastExpire(seq) => {
                let expired = self.toast.as_ref().is_some_and(|t| t.seq == seq);
                if expired {
                    self.toast = None;
                }
                expired
            }
            UiEvent::ThemeCatalogLoaded(res) => {
                match res {
                    Ok(list) => {
                        self.iterm2_catalog_cache = list.clone();
                        if let ActiveModal::ThemeImport(st) = &mut self.modal {
                            st.catalog = list;
                            st.loading_catalog = false;
                        }
                    }
                    Err(err) => {
                        if let ActiveModal::ThemeImport(st) = &mut self.modal {
                            st.loading_catalog = false;
                            st.error =
                                Some(format!("取不到完整的列表，下面这些仍然可以下载：{err}"));
                        }
                    }
                }
                true
            }
            UiEvent::ThemeSchemeDownloaded { name_hint, result } => {
                match result {
                    Ok((display_name, body)) => {
                        let import_res = self.theme_store.import_from_str(
                            &display_name,
                            &body,
                            "iTerm2-Color-Schemes",
                        );
                        match import_res {
                            Ok(saved) => {
                                self.modal = ActiveModal::None;
                                self.ime_marked_text = None;
                                if let Some(first) = saved.first().cloned() {
                                    self.apply_theme_spec(&first, cx);
                                    self.theme_notice = Some((
                                        format!(
                                            "导入了「{}」，已换上（{}）",
                                            first.name,
                                            if first.is_light { "浅色" } else { "深色" }
                                        ),
                                        false,
                                    ));
                                }
                            }
                            Err(err) => {
                                if let ActiveModal::ThemeImport(st) = &mut self.modal {
                                    st.importing = None;
                                    st.error = Some(format!("解析「{name_hint}」失败：{err}"));
                                }
                            }
                        }
                    }
                    Err(err) => {
                        if let ActiveModal::ThemeImport(st) = &mut self.modal {
                            st.importing = None;
                            st.error = Some(err);
                        }
                    }
                }
                true
            }
            UiEvent::DirPopoverListed {
                session_id,
                path,
                entries,
            } => {
                let listed = self
                    .pane_by_session_id_mut(session_id)
                    .is_some_and(|pane| pane.dir_popover.listed(&path, entries));
                listed
                    && self.page == WorkspacePage::Terminal
                    && self.is_session_visible(session_id)
            }
            UiEvent::SshAgentRefreshed(snapshot) => {
                self.ssh_agent_loading = false;
                self.ssh_agent_snapshot = snapshot;
                self.rescan_managed_ssh_keys();
                self.page == WorkspacePage::Settings
                    && self.settings_category == SettingsCategory::Keys
            }
            UiEvent::SshAgentOpDone(res) => {
                match res {
                    Ok(msg) => {
                        self.keys_notice = Some((msg, false));
                        self.refresh_ssh_agent_and_keys(cx);
                    }
                    Err(err) => {
                        self.keys_notice = Some((err, true));
                    }
                }
                true
            }
            UiEvent::KeyDeployDone { host_name, result } => {
                match result {
                    Ok(()) => {
                        if matches!(self.modal, ActiveModal::KeyDeploy(_)) {
                            self.take_modal();
                        }
                        self.keys_notice = Some((format!("公钥已装到「{host_name}」"), false));
                    }
                    Err(err) => {
                        if let ActiveModal::KeyDeploy(st) = &mut self.modal {
                            st.busy_host = None;
                            st.error = Some(format!("装到「{host_name}」失败：{err}"));
                        } else {
                            self.keys_notice =
                                Some((format!("装到「{host_name}」失败：{err}"), true));
                        }
                    }
                }
                true
            }
            UiEvent::TunnelDaemonNotice { msg, is_error } => {
                if self.page == WorkspacePage::Tunnels {
                    self.tunnel_center.notice = Some((msg.clone(), is_error));
                }
                self.show_toast(msg, cx);
                true
            }
            UiEvent::UpdateCheckFinished { manual, result } => {
                self.on_update_check_finished(manual, result, cx);
                true
            }
            UiEvent::UpdateDownloadProgress {
                downloaded,
                total,
                speed_bps,
            } => {
                self.update_state.downloaded_bytes = downloaded;
                if total > 0 {
                    self.update_state.total_bytes = total;
                }
                self.update_state.speed_bps = speed_bps;
                true
            }
            UiEvent::UpdateInstallReady(action) => {
                self.on_update_install_ready(action, cx);
                true
            }
            UiEvent::UpdateDownloadFailed(err) => {
                self.update_state.downloading = false;
                self.update_state.installing = false;
                self.update_state.error = Some(err.clone());
                self.update_state.notice = None;
                self.show_toast(format!("更新失败：{err}"), cx);
                true
            }
            UiEvent::SystemWakeDetected => {
                self.handle_system_wake();
                false
            }
            UiEvent::ReconnectBegins { pane, turn } => {
                self.on_reconnect_begins(pane, turn);
                true
            }
            UiEvent::Reconnected {
                pane,
                turn,
                session,
            } => {
                self.on_reconnected(pane, turn, session, cx);
                true
            }
            UiEvent::ReconnectFailed {
                pane,
                turn,
                error,
                is_attended,
            } => {
                self.on_reconnect_failed(pane, turn, &error, is_attended);
                true
            }
            UiEvent::ContainersLoaded {
                session_id,
                snapshot,
            } => {
                if let ActiveModal::Containers(st) = &mut self.modal
                    && st.session_id == session_id
                {
                    st.loading = false;
                    st.snapshot = snapshot;
                    true
                } else {
                    false
                }
            }
            UiEvent::FleetHostUpdate { run_id, result } => {
                if self.fleet.run_id == run_id {
                    if let Some(slot) = self
                        .fleet
                        .results
                        .iter_mut()
                        .find(|r| r.host_id == result.host_id)
                    {
                        *slot = result;
                    } else {
                        self.fleet.results.push(result);
                    }
                    self.page == WorkspacePage::FleetRun
                } else {
                    false
                }
            }
            UiEvent::FleetRunFinished { run_id } => {
                self.fleet.finish(run_id) && self.page == WorkspacePage::FleetRun
            }
        }
    }

    /// The input line changed or its cursor moved: refresh the grey suggestion and the candidates.
    pub fn update_autosuggestion_and_completions(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active_tab().map(|t| t.id) {
            self.refresh_completions_of(id, cx);
        }
    }

    fn refresh_completions_of(&mut self, tab_id: Uuid, cx: &mut Context<Self>) {
        let history = Arc::clone(&self.history);
        let completer = Arc::clone(&self.completer);
        let ui_tx = self.ui_tx.clone();
        let suggest = self.settings.inline_suggestions;
        let Some(tab) = self.pane_by_session_id_mut(tab_id) else {
            return;
        };

        let input = tab.editor.text().to_string();
        let has_input = !tab.is_occupied();
        if !has_input || (input.is_empty() && !tab.completion.is_wanted()) {
            tab.editor.autosuggestion = None;
            tab.completion.close();
            cx.notify();
            return;
        }
        let cursor = tab.editor.cursor();
        let cwd = tab.session.cwd();
        let host_key = tab.session.host_key();

        // Keep existing inline ghost-text instantaneously when still valid (0ms latency, zero
        // main-thread SQLite lock contention!); fresh SQLite autosuggestions compute off-thread.
        if !suggest {
            tab.editor.autosuggestion = None;
        } else if let Some(prev) = &tab.editor.autosuggestion
            && !(prev.starts_with(&input) && prev.len() > input.len())
        {
            tab.editor.autosuggestion = None;
        }
        let is_wanted = tab.completion.is_wanted();
        let request = tab.completion.ask(&tab.editor);
        let latest_req = Arc::clone(&tab.completion_latest_req);
        latest_req.store(request, std::sync::atomic::Ordering::Relaxed);
        let env = tab.completion.look_up_in(tab.session.completion_env());

        self.rt.spawn(async move {
            // Brief 25ms typing debounce coalesces rapid bursts without adding lag to `Tab`.
            if !is_wanted {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if latest_req.load(std::sync::atomic::Ordering::Relaxed) != request {
                    return;
                }
            }
            let autosuggestion = if suggest && !input.is_empty() {
                let h = Arc::clone(&history);
                let inp = input.clone();
                let c = cwd.clone();
                let hk = host_key.clone();
                tokio::task::spawn_blocking(move || h.autosuggest(&inp, &c, &hk))
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            if latest_req.load(std::sync::atomic::Ordering::Relaxed) != request {
                return;
            }
            let mut result = completer
                .complete_with_history(&input, cursor, &cwd, &host_key, Some(&history), &env)
                .await;
            if latest_req.load(std::sync::atomic::Ordering::Relaxed) != request {
                return;
            }
            if !suggest {
                result.inline_preview = None;
            }
            let _ = ui_tx.send(UiEvent::CompletionsReady {
                tab_id,
                request,
                autosuggestion,
                result,
            });
        });
        cx.notify();
    }

    /// Let the completion list and the input line act together, then look up what has become of it.
    pub fn with_completion(
        &mut self,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut CompletionMenu, &mut InputEditor) -> Then,
    ) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let pane: &mut TerminalPane = tab;
        match act(&mut pane.completion, &mut pane.editor) {
            Then::Refresh => self.update_autosuggestion_and_completions(cx),
            Then::Redraw => cx.notify(),
        }
    }

    /// Accept the inline dimmed ghost-text suggestion (triggered by `→` or clicking `→` on the pill).
    pub fn accept_inline_autosuggestion(&mut self, cx: &mut Context<Self>) {
        let accepted = self
            .active_tab_mut()
            .is_some_and(|t| t.editor.accept_autosuggestion());
        if accepted {
            self.update_autosuggestion_and_completions(cx);
        }
        cx.notify();
    }

    pub fn submit_active_editor(&mut self, cx: &mut Context<Self>) {
        self.submit_active_editor_guarded(cx);
    }

    /// Looks again at a pane in which something begins, when a moment has passed.
    pub fn settle_after(&self, moment: Duration, pane: Uuid, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(moment).await;
            let _ = this.update(cx, |view, cx| view.settle(pane, cx));
        })
        .detach();
    }

    /// What goes on running gets the place of the input line, and what was typed there for it.
    fn settle(&mut self, pane: Uuid, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_by_session_id_mut(pane)
            && pane.is_occupied()
        {
            pane.completion.close();
            pane.dir_popover = DirPopover::default();
            pane.git_popover_open = false;
            if std::mem::take(&mut pane.is_typed_early) && !pane.editor.is_empty() {
                let _ = pane.session.write_raw(pane.editor.text().as_bytes());
                pane.editor.clear();
            }
        }
        cx.notify();
    }

    /// What was typed while a command was running goes on in the input line.
    fn take_back_typed(&mut self, id: Uuid, text: &str, cx: &mut Context<Self>) {
        let is_in_front = self.active_tab().is_some_and(|tab| tab.id == id);
        // The rest of a group was sent the same, but is not what one types into.
        if !is_in_front && self.is_in_send_group(id) {
            return;
        }
        if let Some(pane) = self.pane_by_session_id_mut(id) {
            // It comes before what was typed since then.
            let cursor = pane.editor.cursor() + text.len();
            pane.editor.set_cursor(0, false);
            pane.editor.insert_str(text);
            pane.editor.set_cursor(cursor, false);
            self.refresh_completions_of(id, cx);
        }
    }

    pub fn rerun_command(&mut self, command: String, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut() {
            if let Some(reason) = tab.why_not() {
                self.show_toast(reason, cx);
                return;
            }
            tab.editor.set_text(command);
        }
        self.submit_active_editor(cx);
    }

    pub fn copy_text(&mut self, text: String, toast: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_toast(toast, cx);
    }

    /// Show a self-dismissing confirmation above the current page (and above any open dialog).
    pub fn show_toast(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let text = text.into();
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        // Longer messages stay up longer, within 1.8s..=5s.
        let hold = (1500 + 50 * text.chars().count() as u64).clamp(1800, 5000);
        self.toast = Some(Toast { seq, text });
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(hold)).await;
            let _ = ui_tx.send(UiEvent::ToastExpire(seq));
        });
        cx.notify();
    }

    /// Copy active mouse text selection from a Block output, Classic terminal, or Alt-Screen grid.
    pub fn copy_output_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.selected_output() else {
            return false;
        };
        self.copy_text(text, "已复制选中内容", cx);
        true
    }

    /// The text that is selected in the output of the active session.
    pub fn selected_output(&self) -> Option<String> {
        let tab = self.active_tab()?;
        let selection = tab.output_selection.as_ref()?;
        let span = selection.span()?;
        let text = selected_text(&selection.source.lines(&tab.session)?, span);
        Some(text).filter(|text| !text.is_empty())
    }

    /// Pastes into what is running, or else into the input line.
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.types_into_program() {
            self.write_raw_input(text.as_bytes());
        } else {
            tab.editor.insert_str(&text);
            self.update_autosuggestion_and_completions(cx);
        }
        cx.notify();
    }

    /// Opens the search in the output, or goes back to it.
    pub fn open_find(&mut self, cx: &mut Context<Self>) {
        let line_h = self.settings.line_height_px();
        if let Some(tab) = self.active_tab_mut() {
            tab.filter_active = true;
            tab.sftp_search_focused = false;
            tab.recompute_search_matches(true);
            tab.scroll_to_active_search_match(line_h);
        }
        self.ssh_manager.search_focused = false;
        cx.notify();
    }

    /// Whether the currently focused UI control accepts text & macOS IME input.
    pub fn accepts_ime_text_input(&self) -> bool {
        if self.recording_shortcut.is_some() {
            return false;
        }
        if self.focused_field().is_some() || matches!(self.modal, ActiveModal::RemoteFileEditor(_))
        {
            return true;
        }
        if !matches!(self.modal, ActiveModal::None) || self.page != WorkspacePage::Terminal {
            return false;
        }
        let Some(tab) = self.active_tab() else {
            return false;
        };
        match tab.session.viewport_mode() {
            ViewportMode::AltScreen => false,
            ViewportMode::Classic => true,
            ViewportMode::Blocks => {
                let is_vim_command =
                    tab.editor.vim_enabled && tab.editor.vim_mode != VimMode::Insert;
                tab.types_into_program() || !is_vim_command
            }
        }
    }

    /// Insert committed UTF-8 text (both English keystrokes and committed CJK IME strings)
    /// into whichever input field currently holds logical focus.
    pub fn insert_committed_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        // From an input method it comes without a key that would have closed the menu.
        self.context_menu = None;
        if let ActiveModal::RemoteFileEditor(st) = &mut self.modal {
            if !st.loading {
                st.editor.insert_str(text);
                st.status = None;
                cx.notify();
            }
            return;
        }
        if self.type_way_in_dir_popover(text, cx) || self.type_into_field(text, cx) {
            return;
        }
        if !matches!(self.modal, ActiveModal::None) || self.page != WorkspacePage::Terminal {
            return;
        }

        if let Some(tab) = self.active_tab_mut() {
            if tab.types_into_program() {
                self.write_raw_input(text.as_bytes());
                cx.notify();
                return;
            }
            tab.output_selection = None;
            if tab.editor.is_empty() {
                tab.is_typed_early = tab.is_starting_command();
            }
            let dialect = tab.session.dialect();
            self.with_completion(cx, |menu, editor| menu.type_text(text, editor, dialect));
        }
    }

    pub fn toggle_block_collapsed(&mut self, id: BlockId, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.session.toggle_block_collapsed(id);
            cx.notify();
        }
    }

    pub fn toggle_block_bookmark(&mut self, id: BlockId, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab() {
            tab.session.toggle_block_bookmark(id);
            cx.notify();
        }
    }

    pub fn handle_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &ev.keystroke;
        let key = ks.key.to_lowercase();

        // Guard `⌘Q` against accidentally dropping active SSH sessions or SFTP transfers.
        if ks.modifiers.platform
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.shift
            && key == "q"
            && self.recording_shortcut.is_none()
        {
            cx.stop_propagation();
            if matches!(self.modal, ActiveModal::QuitConfirm(_)) {
                self.confirm_force_close_or_quit(true, window, cx);
            } else {
                self.request_app_quit(window, cx);
            }
            return;
        }

        if self.key_in_context_menu(ks, cx) {
            cx.stop_propagation();
            return;
        }

        // 0. Live Shortcut Recording Mode (in Settings -> 快捷键设置):
        //    Intercepts ALL keystrokes (before IME & global shortcuts) so the user can bind any combo!
        if let Some(action) = self.recording_shortcut {
            cx.stop_propagation();
            let no_mods = !ks.modifiers.platform
                && !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.shift;
            if key == "escape" && no_mods {
                self.recording_shortcut = None;
                self.shortcut_notice = None;
                cx.notify();
                return;
            }
            if (key == "backspace" || key == "delete") && no_mods {
                self.recording_shortcut = None;
                self.shortcut_conflict = None;
                self.update_settings(|s| s.shortcuts.set(action, None), cx);
                self.shortcut_notice = None;
                self.show_toast(format!("已清空「{}」的快捷键", action.label()), cx);
                return;
            }
            let Some(combo) = KeyCombo::from_gpui(ks) else {
                return;
            };
            if !combo.is_safe_binding() {
                let text = match cfg!(target_os = "macos") {
                    true => "字母和数字要配上 ⌘、⌃ 或 ⌥",
                    false => "字母和数字要配上 Ctrl 或 Alt",
                };
                self.shortcut_notice = Some((text.into(), true));
                cx.notify();
                return;
            }
            if let Some(conflict) = self.settings.shortcuts.find_conflict(&combo, action) {
                self.recording_shortcut = None;
                self.shortcut_conflict = Some((action, combo.clone(), conflict));
                self.shortcut_notice = Some((
                    format!("{} 已被「{}」占用", combo.display_label(), conflict.label()),
                    true,
                ));
                cx.notify();
                return;
            }
            let lbl = combo.display_label();
            self.recording_shortcut = None;
            self.shortcut_conflict = None;
            self.update_settings(|s| s.shortcuts.set(action, Some(combo)), cx);
            self.shortcut_notice = None;
            self.show_toast(format!("「{}」已设为 {lbl}", action.label()), cx);
            return;
        }

        // Plain printable keys (both English and CJK IME) are deferred to macOS NSTextInputClient
        // -> `EntityInputHandler::replace_text_in_range` whenever a text input holds focus.
        // Leaving propagation enabled here lets GPUI forward the event cleanly to AppKit's
        // inputContext with zero double-insertion and proper IME candidate positioning.
        let is_plain_printable = !ks.modifiers.platform
            && !ks.modifiers.control
            && !ks.modifiers.function
            && ks
                .key_char
                .as_ref()
                .is_some_and(|s| !s.is_empty() && s.chars().all(|c| !c.is_control()));
        let matches_alt_shortcut = matches!(self.modal, ActiveModal::None)
            && ks.modifiers.alt
            && self
                .settings
                .shortcuts
                .match_any(&ShortcutAction::ALL, ks)
                .is_some();
        if is_plain_printable && !matches_alt_shortcut && self.accepts_ime_text_input() {
            return;
        }

        // 1. Active modal captures all keyboard input.
        if !matches!(self.modal, ActiveModal::None) {
            self.handle_modal_key(ev, window, cx);
            return;
        }

        // 1b. Global page navigation, Command Palette, Tabs, Spaces & font/theme shortcuts
        const GLOBAL_SHORTCUTS: &[ShortcutAction] = &[
            ShortcutAction::QuickConnect,
            ShortcutAction::NewWindow,
            ShortcutAction::PrevTab,
            ShortcutAction::NextTab,
            ShortcutAction::OpenSettings,
            ShortcutAction::OpenSshManager,
            ShortcutAction::ToggleSpacesOverview,
            ShortcutAction::PrevSpace,
            ShortcutAction::NextSpace,
            ShortcutAction::FontZoomIn,
            ShortcutAction::FontZoomOut,
            ShortcutAction::FontZoomReset,
            ShortcutAction::ToggleTheme,
        ];
        if self.page != WorkspacePage::Welcome
            && let Some(action) = self.settings.shortcuts.match_any(GLOBAL_SHORTCUTS, ks)
        {
            match action {
                ShortcutAction::QuickConnect => {
                    self.open_command_palette(crate::command_palette::PaletteCategory::All, cx);
                }
                ShortcutAction::NewWindow => {
                    let shared = self.shared.clone();
                    cx.defer(move |cx| {
                        open_workspace_window(shared, cx);
                    });
                }
                ShortcutAction::PrevTab => {
                    self.switch_tab_relative(-1, cx);
                }
                ShortcutAction::NextTab => {
                    self.switch_tab_relative(1, cx);
                }
                ShortcutAction::OpenSettings => {
                    self.open_settings_tab(None, cx);
                }
                ShortcutAction::OpenSshManager => {
                    self.open_ssh_manager_page(None, cx);
                }
                ShortcutAction::ToggleSpacesOverview => {
                    self.recording_shortcut = None;
                    self.handle_spaces_overview_shortcut(ks, false, cx);
                }
                ShortcutAction::PrevSpace => {
                    self.switch_space_relative(-1, cx);
                }
                ShortcutAction::NextSpace => {
                    self.switch_space_relative(1, cx);
                }
                ShortcutAction::FontZoomIn => {
                    self.update_settings(|s| s.font_size += 0.5, cx);
                }
                ShortcutAction::FontZoomOut => {
                    self.update_settings(|s| s.font_size -= 0.5, cx);
                }
                ShortcutAction::FontZoomReset => {
                    self.update_settings(|s| s.font_size = 14.0, cx);
                }
                ShortcutAction::ToggleTheme => {
                    self.toggle_theme(cx);
                }
                _ => {}
            }
            cx.stop_propagation();
            return;
        }

        // 1b-tab. Utility page tabs (`偏好设置`, `主机管理`, `运维巡检`) support `⌘W` to close,
        // `⌘T` to open a fresh local terminal tab, and `⌘1..9` to jump across all tabs in the Space.
        if let Some(page_kind) = PageTabKind::from_workspace_page(self.page) {
            if self
                .settings
                .shortcuts
                .matches(ShortcutAction::ClosePane, ks)
                || self
                    .settings
                    .shortcuts
                    .matches(ShortcutAction::CloseTab, ks)
            {
                self.close_page_tab(page_kind, cx);
                cx.stop_propagation();
                return;
            }
            if self.settings.shortcuts.matches(ShortcutAction::NewTab, ks) {
                self.page = WorkspacePage::Terminal;
                self.open_local_tab(cx);
                cx.stop_propagation();
                return;
            }
            if self
                .settings
                .shortcuts
                .matches(ShortcutAction::ToggleSshSidebar, ks)
            {
                self.toggle_side_panel(SidePanel::Left, cx);
                cx.stop_propagation();
                return;
            }
            if let Some(n) = window_number(ks, cx) {
                let slots = self.visible_tab_slots(self.active_space_id());
                if let Some(&slot) = slots.get(n.saturating_sub(1)) {
                    self.select_tab_slot(slot, cx);
                    cx.stop_propagation();
                    return;
                }
            }
        }

        // 1c. Dedicated Settings / SSH Manager page keyboard routing
        if self.handle_field_key(ev, cx) {
            return;
        }
        let field = self.focused_field();
        // The shortcuts of the terminal go on working in the search boxes beside it.
        // Without a ⌘ they cannot be told from what stops a command, except one by one.
        let is_shortcut = self.page == WorkspacePage::Terminal
            && (ks.modifiers.platform
                || (!cfg!(target_os = "macos")
                    && ks.modifiers.control
                    && (window_number(ks, cx).is_some()
                        || (self.settings.shortcuts)
                            .match_any(&ShortcutAction::ALL, ks)
                            .is_some())));
        if matches!(field, Some(Field::HostQuery | Field::GroupName)) {
            if matches!(key.as_str(), "escape" | "enter") {
                self.ime_marked_text = None;
                cx.stop_propagation();
                if field == Some(Field::GroupName) && key == "enter" {
                    self.ssh_manager_create_group(cx);
                } else {
                    self.leave_side_inputs(cx);
                }
                return;
            }
            if !is_shortcut {
                return;
            }
        }
        match self.page {
            WorkspacePage::Settings => {
                if field == Some(Field::McpPort) {
                    match key.as_str() {
                        "enter" => {
                            if let Ok(port) = self.mcp_port_draft.trim().parse::<u16>()
                                && port >= 1024
                            {
                                self.update_settings(|s| s.mcp.port = port, cx);
                                self.sync_mcp_server(cx);
                            }
                            self.mcp_port_focused = false;
                            cx.stop_propagation();
                            cx.notify();
                        }
                        "escape" => {
                            self.mcp_port_focused = false;
                            cx.stop_propagation();
                            cx.notify();
                        }
                        _ => {}
                    }
                    return;
                }
                if field == Some(Field::AgentSocket) {
                    match key.as_str() {
                        "enter" => {
                            let sock = self.ssh_agent_socket_draft.trim().to_string();
                            self.ssh_agent_socket_focused = false;
                            cx.stop_propagation();
                            self.apply_ssh_agent_socket(sock, cx);
                        }
                        "escape" => {
                            self.ssh_agent_socket_focused = false;
                            cx.stop_propagation();
                            cx.notify();
                        }
                        _ => {}
                    }
                    return;
                }
                if field == Some(Field::AuditQuery) {
                    match key.as_str() {
                        "escape" | "enter" => {
                            self.audit_search_focused = false;
                            cx.stop_propagation();
                            cx.notify();
                        }
                        _ => {}
                    }
                    return;
                }
                return;
            }
            WorkspacePage::FleetRun => {
                self.handle_fleet_page_key(ev, cx);
                return;
            }
            WorkspacePage::Welcome => {
                match key.as_str() {
                    "escape" => self.complete_welcome(cx),
                    "enter" | "right" => self.next_welcome_step(cx),
                    "left" => self.previous_welcome_step(cx),
                    _ => return,
                }
                cx.stop_propagation();
                return;
            }
            WorkspacePage::SshManager => {
                self.handle_ssh_manager_key(ev, cx);
                return;
            }
            WorkspacePage::SpacesOverview => {
                let vp = window.viewport_size();
                let grid_cols =
                    OverviewGridLayout::compute(f32::from(vp.width), f32::from(vp.height)).cols
                        as isize;
                let row_step = if self.spaces.len() as isize > grid_cols {
                    grid_cols
                } else {
                    1
                };
                // Reverse cycle when user holds the configured Overview modifier + Shift + key (e.g. `⌥⇧S`)
                let is_reverse_overview_shortcut = self
                    .settings
                    .shortcuts
                    .get(ShortcutAction::ToggleSpacesOverview)
                    .is_some_and(|combo| {
                        !combo.shift
                            && ks.modifiers.shift
                            && ks.key.eq_ignore_ascii_case(&combo.key)
                            && ks.modifiers.alt == combo.alt
                            && ks.modifiers.platform == combo.cmd
                            && ks.modifiers.control == combo.ctrl
                    });
                if is_reverse_overview_shortcut {
                    self.handle_spaces_overview_shortcut(ks, true, cx);
                    cx.stop_propagation();
                    return;
                }
                match key.as_str() {
                    "escape" => {
                        self.toggle_spaces_overview(cx);
                        cx.stop_propagation();
                    }
                    "right" => {
                        self.step_overview_selection(1, cx);
                        cx.stop_propagation();
                    }
                    "down" => {
                        self.step_overview_selection(row_step, cx);
                        cx.stop_propagation();
                    }
                    "left" => {
                        self.step_overview_selection(-1, cx);
                        cx.stop_propagation();
                    }
                    "up" => {
                        self.step_overview_selection(-row_step, cx);
                        cx.stop_propagation();
                    }
                    "tab" => {
                        self.step_overview_selection(if ks.modifiers.shift { -1 } else { 1 }, cx);
                        cx.stop_propagation();
                    }
                    "enter" | "space" => {
                        self.confirm_overview_selection(cx);
                        cx.stop_propagation();
                    }
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
                        if !ks.modifiers.platform && !ks.modifiers.control =>
                    {
                        if let Ok(n) = key.parse::<usize>()
                            && n >= 1
                            && n <= self.spaces.len()
                        {
                            let sid = self.spaces[n - 1].id;
                            self.select_space(sid, cx);
                            cx.stop_propagation();
                        }
                    }
                    _ => {}
                }
                return;
            }
            WorkspacePage::Tunnels => {
                if let Some(Field::TunnelCenter(at)) = field {
                    match key.as_str() {
                        "escape" => {
                            self.tunnel_center.creating = false;
                            cx.stop_propagation();
                            cx.notify();
                        }
                        "tab" => {
                            let fields = match self.tunnel_center.kind {
                                ForwardKind::DynamicSocks5 => 2,
                                _ => 4,
                            };
                            self.tunnel_center.focused = (at + 1) % fields;
                            cx.stop_propagation();
                            cx.notify();
                        }
                        "enter" => {
                            cx.stop_propagation();
                            self.create_and_start_persistent_tunnel(cx);
                        }
                        _ => {}
                    }
                    return;
                }
                if key == "escape" {
                    self.page = WorkspacePage::Terminal;
                    cx.stop_propagation();
                    cx.notify();
                }
                return;
            }
            WorkspacePage::Terminal => {}
        }

        // 2b. Inline SFTP quick tunnel draft input
        if let Some(Field::Tunnel(at)) = field {
            match key.as_str() {
                "escape" => {
                    if let Some(t) = self.active_tab_mut() {
                        t.tunnel_draft.open = false;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
                "tab" => {
                    if let Some(t) = self.active_tab_mut() {
                        let draft = &mut t.tunnel_draft;
                        // A SOCKS proxy has no target to enter.
                        let fields = match draft.kind {
                            ForwardKind::DynamicSocks5 => 2,
                            _ => 4,
                        };
                        draft.focused = (at + 1) % fields;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
                "enter" => {
                    cx.stop_propagation();
                    self.add_and_start_draft_tunnel(cx);
                }
                _ => {}
            }
            return;
        }

        // 3. Inline SFTP new folder input
        if field == Some(Field::FolderName) {
            match key.as_str() {
                "escape" => {
                    if let Some(t) = self.active_tab_mut() {
                        t.sftp_new_folder_name = None;
                    }
                    self.ime_marked_text = None;
                    cx.stop_propagation();
                    cx.notify();
                }
                "enter" => {
                    let name = self
                        .active_tab()
                        .and_then(|t| t.sftp_new_folder_name.clone())
                        .unwrap_or_default();
                    self.ime_marked_text = None;
                    cx.stop_propagation();
                    self.create_sftp_folder(name, cx);
                }
                _ => {}
            }
            return;
        }

        // 3a-rename-tab. Inline double-click tab title rename
        if let Some((tab_idx, _)) = self.renaming_tab.clone() {
            match key.as_str() {
                "escape" => {
                    self.renaming_tab = None;
                    self.ime_marked_text = None;
                    cx.stop_propagation();
                    cx.notify();
                }
                "enter" => {
                    let name = self.renaming_tab.take().map(|(_, name)| name);
                    if let Some(tab) = self.tabs.get_mut(tab_idx) {
                        tab.rename(&name.unwrap_or_default());
                    }
                    self.ime_marked_text = None;
                    cx.stop_propagation();
                    cx.notify();
                }
                _ => {}
            }
            return;
        }

        // 3a-sftp-search. SFTP file search filter box
        if field == Some(Field::FileQuery) {
            if matches!(key.as_str(), "escape" | "enter") {
                if let Some(t) = self.active_tab_mut() {
                    t.sftp_search_focused = false;
                    if key == "escape" {
                        t.sftp_search.clear();
                    }
                }
                self.ime_marked_text = None;
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if !is_shortcut {
                return;
            }
        }

        // 3a-dir. Folder switcher above the input line
        if self.handle_dir_popover_key(ks, cx) {
            cx.stop_propagation();
            return;
        }

        // 3b. Inline terminal search & highlight bar (`Cmd+F`)
        if self.active_tab().is_some_and(|t| t.filter_active) {
            let line_h = self.settings.line_height_px();
            match key.as_str() {
                "escape" => {
                    if let Some(t) = self.active_tab_mut() {
                        t.filter_active = false;
                        t.block_filter.clear();
                        t.search_matches.clear();
                        t.search_current = 0;
                    }
                    self.ime_marked_text = None;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "enter" => {
                    if let Some(t) = self.active_tab_mut() {
                        t.step_search_match(!ks.modifiers.shift, line_h);
                    }
                    self.ime_marked_text = None;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "down" => {
                    if let Some(t) = self.active_tab_mut() {
                        t.step_search_match(true, line_h);
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "up" => {
                    if let Some(t) = self.active_tab_mut() {
                        t.step_search_match(false, line_h);
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "g" if ks.modifiers.secondary(cx) => {
                    if let Some(t) = self.active_tab_mut() {
                        t.step_search_match(!ks.modifiers.shift, line_h);
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // Standard `Cmd+G` / `Cmd+Shift+G` jump between search highlights even when Find input is unfocused
        if ks.modifiers.secondary(cx)
            && key == "g"
            && self.active_tab().is_some_and(|t| {
                // Without a ⌘ it means something to programs as well.
                !t.block_filter.is_empty() && (ks.modifiers.platform || !t.types_into_program())
            })
        {
            let line_h = self.settings.line_height_px();
            if let Some(t) = self.active_tab_mut() {
                t.step_search_match(!ks.modifiers.shift, line_h);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // 4. Customizable terminal-level app shortcuts
        if self.settings.shortcuts.matches(ShortcutAction::Copy, ks) {
            if self.copy_output_selection(cx) {
                cx.stop_propagation();
                return;
            }
            // Without selected output, copy what is selected in the input line, or all of it
            let has_input = self.active_tab().is_some_and(|t| !t.types_into_program());
            if has_input
                && let Some(text) = self.active_tab().and_then(|t| {
                    t.editor
                        .selected_text()
                        .map(str::to_string)
                        .or_else(|| (!t.editor.is_empty()).then(|| t.editor.text().to_string()))
                })
            {
                self.copy_text(text, "已复制选中文本", cx);
                cx.stop_propagation();
                return;
            }
        }

        const TERMINAL_SHORTCUTS: &[ShortcutAction] = &[
            ShortcutAction::OpenSnippets,
            ShortcutAction::SplitVertical,
            ShortcutAction::SplitHorizontal,
            ShortcutAction::ToggleBroadcast,
            ShortcutAction::NextPane,
            ShortcutAction::PrevPane,
            ShortcutAction::FilterBlocks,
            ShortcutAction::JumpPrevBlock,
            ShortcutAction::JumpNextBlock,
            ShortcutAction::NewTab,
            ShortcutAction::CloseTab,
            ShortcutAction::ClosePane,
            ShortcutAction::ClearBlocks,
            ShortcutAction::QuickConnect,
            ShortcutAction::ToggleSshSidebar,
            ShortcutAction::ToggleSftpDrawer,
            ShortcutAction::ToggleClassicMode,
            ShortcutAction::ToggleVimMode,
        ];
        if let Some(action) = self.settings.shortcuts.match_any(TERMINAL_SHORTCUTS, ks) {
            match action {
                ShortcutAction::OpenSnippets => {
                    self.open_snippets_modal(cx);
                }
                ShortcutAction::SplitVertical => {
                    self.split_active_tab(SplitLayout::Vertical, cx);
                }
                ShortcutAction::SplitHorizontal => {
                    self.split_active_tab(SplitLayout::Horizontal, cx);
                }
                ShortcutAction::ToggleBroadcast => {
                    self.toggle_send_group(cx);
                }
                ShortcutAction::NextPane => {
                    self.cycle_pane(true, cx);
                }
                ShortcutAction::PrevPane => {
                    self.cycle_pane(false, cx);
                }
                ShortcutAction::FilterBlocks => {
                    let is_unused =
                        |t: &&mut TerminalTab| t.filter_active && t.block_filter.is_empty();
                    if let Some(t) = self.active_tab_mut().filter(is_unused) {
                        t.filter_active = false;
                        t.search_matches.clear();
                        t.search_current = 0;
                        self.ssh_manager.search_focused = false;
                        cx.notify();
                    } else {
                        self.open_find(cx);
                    }
                }
                ShortcutAction::JumpPrevBlock => {
                    let line_h = self.settings.line_height_px();
                    if let Some(t) = self.active_tab_mut() {
                        t.jump_block(-1, line_h);
                    }
                    cx.notify();
                }
                ShortcutAction::JumpNextBlock => {
                    let line_h = self.settings.line_height_px();
                    if let Some(t) = self.active_tab_mut() {
                        t.jump_block(1, line_h);
                    }
                    cx.notify();
                }
                ShortcutAction::NewTab => {
                    self.open_local_tab(cx);
                }
                ShortcutAction::CloseTab => {
                    self.close_tab(self.active_tab, cx);
                }
                ShortcutAction::ClosePane => {
                    let pane_idx = self.active_tab().map(|t| t.active_pane).unwrap_or(0);
                    self.close_pane(pane_idx, cx);
                }
                ShortcutAction::ClearBlocks => {
                    if let Some(t) = self.active_tab() {
                        t.session.clear_blocks();
                        cx.notify();
                    }
                }
                ShortcutAction::QuickConnect => {
                    self.open_command_palette(crate::command_palette::PaletteCategory::All, cx);
                }
                ShortcutAction::ToggleSshSidebar => {
                    self.toggle_side_panel(SidePanel::Left, cx);
                }
                ShortcutAction::ToggleSftpDrawer => {
                    self.toggle_side_panel(SidePanel::Sftp, cx);
                }
                ShortcutAction::ToggleClassicMode => {
                    if let Some(tab) = self.active_tab_mut() {
                        let make_classic = tab.session.viewport_mode() == ViewportMode::Blocks;
                        tab.session.set_force_classic(make_classic);
                        tab.scroll_handle.scroll_to_bottom();
                    }
                    cx.notify();
                }
                ShortcutAction::ToggleVimMode => {
                    self.toggle_vim_mode(cx);
                }
                _ => {}
            }
            cx.stop_propagation();
            return;
        }

        // Standard Cmd+1..9 tab switching across Terminal + open Page tabs within the active Space
        if let Some(n) = window_number(ks, cx) {
            let slots = self.visible_tab_slots(self.active_space_id());
            if let Some(&slot) = slots.get(n.saturating_sub(1)) {
                self.select_tab_slot(slot, cx);
                cx.stop_propagation();
                return;
            }
        }

        // Ctrl+C copies on Windows if something is selected. The next one stops what is running.
        let is_ctrl_c =
            ks.modifiers.control && ks.modifiers.number_of_modifiers() == 1 && key == "c";
        if cfg!(windows) && is_ctrl_c && self.copy_output_selection(cx) {
            if let Some(t) = self.active_tab_mut() {
                t.output_selection = None;
            }
            cx.stop_propagation();
            return;
        }

        let Some(is_raw) = self.active_tab().map(|t| t.types_into_program()) else {
            return;
        };

        // 5. Raw PTY passthrough for AltScreen, Classic mode, or while a command is running.
        if is_raw {
            if self.settings.shortcuts.matches(ShortcutAction::Paste, ks) {
                self.paste(cx);
                cx.stop_propagation();
                return;
            }
            let app_cursor = self
                .active_tab()
                .is_some_and(|t| t.session.app_cursor_keys());
            if let Some(bytes) = encode_pty_key(ev, app_cursor) {
                self.write_raw_input(&bytes);
                cx.stop_propagation();
            }
            return;
        }

        // 6. Keys of the open completion list. (Space and `/` arrive as text, see
        //    `insert_committed_text`; Enter runs the line as it stands.)
        let list_open = self.active_tab().is_some_and(|t| t.completion.is_open());
        if list_open && self.ime_marked_text.is_none() && !ks.modifiers.platform {
            let step = match (key.as_str(), ks.modifiers.control) {
                ("tab", false) if ks.modifiers.shift => Some(Step::Prev),
                ("tab" | "down", false) | ("n", true) => Some(Step::Next),
                ("up", false) | ("p", true) => Some(Step::Prev),
                _ => None,
            };
            if let Some(step) = step {
                cx.stop_propagation();
                self.with_completion(cx, |menu, editor| menu.step(step, editor));
                return;
            }
            let into_dir = key == "right"
                && self
                    .active_tab_mut()
                    .is_some_and(|t| t.completion.enter_dir());
            if into_dir {
                cx.stop_propagation();
                self.update_autosuggestion_and_completions(cx);
                return;
            }
            if key == "escape" {
                cx.stop_propagation();
                self.with_completion(cx, CompletionMenu::cancel);
                return;
            }
        }

        // Escape closes floating Tools menu, Spaces popover, Git popover, or active output selection
        if key == "escape" && self.tools_menu_open {
            self.tools_menu_open = false;
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Escape closes floating Spaces popover, Git quick-view popover, or active output selection
        if key == "escape" && self.space_popover_open {
            self.space_popover_open = false;
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Escape folds the monitor, closes the popover of the branch, or clears the selection.
        if key == "escape" && self.monitor_open {
            self.fold_monitor(cx);
            cx.stop_propagation();
            return;
        }

        if key == "escape" && self.active_tab().is_some_and(|t| t.git_popover_open) {
            if let Some(t) = self.active_tab_mut() {
                t.git_popover_open = false;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Escape clears any active mouse text selection in Block outputs
        if key == "escape"
            && self
                .active_tab()
                .and_then(|t| t.output_selection.as_ref()?.span())
                .is_some()
        {
            if let Some(t) = self.active_tab_mut() {
                t.output_selection = None;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // 6b. Customizable Editor Shortcuts (Paste, HistorySearch, TriggerCompletion,
        //     AcceptSuggestion, AcceptSuggestionWord, InsertNewline)
        if self.settings.shortcuts.matches(ShortcutAction::Paste, ks) {
            self.paste(cx);
            cx.stop_propagation();
            return;
        }
        if self
            .settings
            .shortcuts
            .matches(ShortcutAction::HistorySearch, ks)
        {
            self.open_history_search_modal(cx);
            cx.stop_propagation();
            return;
        }
        if self
            .settings
            .shortcuts
            .matches(ShortcutAction::TriggerCompletion, ks)
        {
            self.with_completion(cx, |menu, editor| menu.step(Step::Next, editor));
            cx.stop_propagation();
            return;
        }
        if self
            .settings
            .shortcuts
            .matches(ShortcutAction::InsertNewline, ks)
        {
            if let Some(t) = self.active_tab_mut() {
                t.editor.insert_newline();
            }
            self.update_autosuggestion_and_completions(cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let can_accept_ghost = self.active_tab().is_some_and(|t| {
            t.editor.cursor() == t.editor.text().len() && t.editor.ghost_suffix().is_some()
        });
        if can_accept_ghost {
            if self
                .settings
                .shortcuts
                .matches(ShortcutAction::AcceptSuggestionWord, ks)
            {
                if let Some(t) = self.active_tab_mut() {
                    t.editor.accept_autosuggestion_word();
                }
                self.update_autosuggestion_and_completions(cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if self
                .settings
                .shortcuts
                .matches(ShortcutAction::AcceptSuggestion, ks)
            {
                self.accept_inline_autosuggestion(cx);
                cx.stop_propagation();
                return;
            }
        }

        // 7. Warp-style Text Editor Input (with Vim mode + History + Inline Ghost Suggestions)
        let Some(editor) = self.active_tab().map(|t| &t.editor) else {
            return;
        };
        let ed_ev = to_editor_key_event(ev, editor);
        // Zero-leak guards: if user rebound an editor shortcut away from its built-in default,
        // prevent the old default key from still triggering the built-in editor action.
        if ed_ev.key == "right" && !ed_ev.cmd && !ed_ev.ctrl && !ed_ev.shift {
            if !ed_ev.alt
                && self
                    .settings
                    .shortcuts
                    .is_customized(ShortcutAction::AcceptSuggestion)
            {
                if let Some(t) = self.active_tab_mut() {
                    t.editor.move_right(false);
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if ed_ev.alt
                && self
                    .settings
                    .shortcuts
                    .is_customized(ShortcutAction::AcceptSuggestionWord)
            {
                if let Some(t) = self.active_tab_mut() {
                    t.editor.move_word_right(false);
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if ed_ev.key == "enter"
            && (ed_ev.shift || ed_ev.alt)
            && self
                .settings
                .shortcuts
                .is_customized(ShortcutAction::InsertNewline)
        {
            return;
        }

        let action = match self.active_tab_mut() {
            Some(t) => t.editor.handle_key(&ed_ev),
            None => return,
        };

        if !matches!(action, term_editor::EditorAction::Ignored) {
            cx.stop_propagation();
        }

        match action {
            term_editor::EditorAction::Submit => {
                self.submit_active_editor(cx);
            }
            term_editor::EditorAction::TriggerCompletion => {
                if !self
                    .settings
                    .shortcuts
                    .is_customized(ShortcutAction::TriggerCompletion)
                {
                    let step = if ed_ev.shift { Step::Prev } else { Step::Next };
                    self.with_completion(cx, |menu, editor| menu.step(step, editor));
                }
            }
            term_editor::EditorAction::AcceptAutosuggestion => {
                self.update_autosuggestion_and_completions(cx);
            }
            term_editor::EditorAction::HistoryPrev => {
                self.navigate_history(true, cx);
            }
            term_editor::EditorAction::HistoryNext => {
                self.navigate_history(false, cx);
            }
            term_editor::EditorAction::HistorySearch => {
                if !self
                    .settings
                    .shortcuts
                    .is_customized(ShortcutAction::HistorySearch)
                {
                    self.open_history_search_modal(cx);
                }
            }
            term_editor::EditorAction::Interrupt => {
                if let Some(t) = self.active_tab_mut().filter(|t| !t.editor.is_empty()) {
                    t.editor.clear();
                    t.completion.close();
                } else {
                    // It can have finished here, and still be running in the rest of a group.
                    self.write_raw_input(&[0x03]);
                }
                cx.notify();
            }
            term_editor::EditorAction::ClearScreen => {
                if !(ed_ev.cmd
                    && self
                        .settings
                        .shortcuts
                        .is_customized(ShortcutAction::ClearBlocks))
                {
                    if let Some(t) = self.active_tab() {
                        t.session.clear_blocks();
                    }
                    cx.notify();
                }
            }
            term_editor::EditorAction::Copy(text) => {
                if !self.settings.shortcuts.is_customized(ShortcutAction::Copy) {
                    self.copy_text(text, "已复制选中文本", cx);
                }
            }
            term_editor::EditorAction::Cut(text) => {
                self.copy_text(text, "已剪切选中文本", cx);
            }
            term_editor::EditorAction::RequestPaste => {
                if !self.settings.shortcuts.is_customized(ShortcutAction::Paste) {
                    self.paste(cx);
                }
            }
            term_editor::EditorAction::Handled => {
                self.update_autosuggestion_and_completions(cx);
                cx.notify();
            }
            term_editor::EditorAction::Ignored => {}
        }
    }

    pub fn open_history_search_modal(&mut self, cx: &mut Context<Self>) {
        let host = self
            .active_tab()
            .map(|t| t.session.host_key())
            .unwrap_or_else(|| "local".into());
        let results = self.history.fuzzy_search("", &host, 20);
        self.ime_marked_text = None;
        self.tools_menu_open = false;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::HistorySearch(HistoryModalState {
            query: String::new(),
            results,
            selected: 0,
        });
        cx.notify();
    }

    pub fn apply_shortcut_conflict_override(&mut self, cx: &mut Context<Self>) {
        if let Some((target, combo, conflict)) = self.shortcut_conflict.take() {
            let lbl = combo.display_label();
            self.update_settings(
                |s| {
                    s.shortcuts.set(conflict, None);
                    s.shortcuts.set(target, Some(combo));
                },
                cx,
            );
            self.shortcut_notice = None;
            self.show_toast(
                format!(
                    "「{}」已设为 {lbl}，「{}」不再绑定",
                    target.label(),
                    conflict.label()
                ),
                cx,
            );
        }
    }

    fn navigate_history(&mut self, prev: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.history_items.is_empty() {
            return;
        }
        tab.completion.close();
        if prev {
            match tab.history_idx {
                None => {
                    tab.history_draft = tab.editor.text().to_string();
                    tab.history_idx = Some(0);
                    let first = tab.history_items[0].clone();
                    tab.editor.set_text(first);
                }
                Some(i) if i + 1 < tab.history_items.len() => {
                    let next = i + 1;
                    tab.history_idx = Some(next);
                    let item = tab.history_items[next].clone();
                    tab.editor.set_text(item);
                }
                _ => {}
            }
        } else if let Some(i) = tab.history_idx {
            if i == 0 {
                tab.history_idx = None;
                let draft = std::mem::take(&mut tab.history_draft);
                tab.editor.set_text(draft);
            } else {
                let next = i - 1;
                tab.history_idx = Some(next);
                let item = tab.history_items[next].clone();
                tab.editor.set_text(item);
            }
        }
        cx.notify();
    }

    fn handle_ssh_manager_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let key = ks.key.to_lowercase();

        if self.key_for_picks(ks, cx) {
            cx.stop_propagation();
            return;
        }
        let state = &mut self.ssh_manager;
        if key == "escape" {
            self.ime_marked_text = None;
            if state.tools_menu_open {
                state.tools_menu_open = false;
            } else if state.new_group_open {
                state.new_group_open = false;
            } else if state.group_menu_open {
                state.group_menu_open = false;
            } else if state.search_focused {
                state.search_focused = false;
            } else if state.group_filter_focused {
                state.group_filter_focused = false;
            } else {
                match state.pane {
                    HostPane::Info => state.pane = HostPane::Closed,
                    HostPane::Form if state.form.has_changed_since(&state.opened_form) => {
                        self.remind_to_save_host(cx);
                    }
                    HostPane::Form => self.leave_host_form(cx),
                    HostPane::Closed => {}
                }
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if state.pane != HostPane::Form {
            return;
        }
        if ks.modifiers.secondary(cx) && key == "s" {
            self.ime_marked_text = None;
            self.ssh_manager_save(false, cx);
            cx.stop_propagation();
            return;
        }
        match key.as_str() {
            "tab" => {
                state.form.move_focus(ks.modifiers.shift, state.open_part);
                self.ime_marked_text = None;
                cx.stop_propagation();
                cx.notify();
            }
            "enter" => {
                self.ime_marked_text = None;
                cx.stop_propagation();
                self.ssh_manager_save(false, cx);
            }
            _ => {}
        }
    }

    pub(crate) fn remind_to_save_host(&mut self, cx: &mut Context<Self>) {
        let text = match cfg!(target_os = "macos") {
            true => "改动还没保存，⌘S 保存，或点「取消」放弃",
            false => "改动还没保存，Ctrl+S 保存，或点「取消」放弃",
        };
        self.show_toast(text, cx);
    }

    fn handle_modal_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        let key = ks.key.to_lowercase();

        // A key that is still held down was pressed for what was there before the dialog.
        let asks_for_consent = matches!(
            self.modal,
            ActiveModal::McpApproval(_)
                | ActiveModal::DangerConfirm(_)
                | ActiveModal::UploadConfirm(_)
                | ActiveModal::QuitConfirm(_)
                | ActiveModal::Confirm(_)
        );
        let meant_for_it = match &mut self.modal {
            ActiveModal::McpApproval(st) => st.gate.accepts_key(Instant::now()),
            ActiveModal::UploadConfirm(st) => st.gate.accepts_key(Instant::now()),
            _ => true,
        };
        if (asks_for_consent && ev.is_held) || !meant_for_it {
            cx.stop_propagation();
            return;
        }

        if key == "escape" {
            if matches!(self.modal, ActiveModal::McpApproval(_)) {
                self.resolve_mcp_approval(false, cx);
            } else {
                self.take_modal();
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }

        if self.handle_field_key(ev, cx) {
            return;
        }
        if matches!(self.modal, ActiveModal::LoginQuestion(_)) {
            cx.stop_propagation();
            self.handle_login_key(ev, cx);
            return;
        }

        let mut modal = std::mem::replace(&mut self.modal, ActiveModal::None);
        let mut handled = false;
        match &mut modal {
            ActiveModal::None | ActiveModal::LoginQuestion(_) => {}
            ActiveModal::PasswordPrompt(prompt) => {
                if key == "enter" {
                    cx.stop_propagation();
                    self.submit_password_prompt((**prompt).clone(), cx);
                    return;
                }
                self.modal = modal;
            }
            ActiveModal::VaultPrompt(vp) => match key.as_str() {
                "tab" => {
                    vp.cycle_focus(ks.modifiers.shift);
                    self.modal = modal;
                    handled = true;
                }
                "enter" => {
                    let next_idx = vp.focused + 1;
                    if next_idx < vp.field_count() && vp.field_value(next_idx).is_empty() {
                        vp.focused = next_idx;
                        self.modal = modal;
                        handled = true;
                    } else {
                        self.modal = modal;
                        cx.stop_propagation();
                        self.submit_vault_modal(cx);
                        return;
                    }
                }
                _ => {
                    self.modal = modal;
                }
            },
            ActiveModal::ThemeImport(ti) => {
                let target = ti.query.trim().to_string();
                self.modal = modal;
                if key == "enter" {
                    if !target.is_empty() {
                        cx.stop_propagation();
                        self.download_online_theme(target, cx);
                        return;
                    }
                    handled = true;
                }
            }
            ActiveModal::KeyCreate(kc) => match key.as_str() {
                "tab" => {
                    kc.cycle_focus(ks.modifiers.shift);
                    self.modal = modal;
                    handled = true;
                }
                "enter" => {
                    self.modal = modal;
                    cx.stop_propagation();
                    self.submit_key_create_modal(cx);
                    return;
                }
                _ => {
                    self.modal = modal;
                }
            },
            ActiveModal::KeyAgentUnlock(_) => {
                self.modal = modal;
                if key == "enter" {
                    cx.stop_propagation();
                    self.submit_key_agent_unlock_modal(cx);
                    return;
                }
            }
            ActiveModal::KeyDeploy(_) => {
                self.modal = modal;
            }
            ActiveModal::HistorySearch(hist) => match key.as_str() {
                "up" => {
                    if !hist.results.is_empty() {
                        hist.selected =
                            (hist.selected + hist.results.len() - 1) % hist.results.len();
                    }
                    self.modal = modal;
                    handled = true;
                }
                "down" => {
                    if !hist.results.is_empty() {
                        hist.selected = (hist.selected + 1) % hist.results.len();
                    }
                    self.modal = modal;
                    handled = true;
                }
                "enter" => {
                    if let Some(entry) = hist.results.get(hist.selected) {
                        self.put_into_input(entry.command.clone(), cx);
                    }
                    self.modal = ActiveModal::None;
                    self.ime_marked_text = None;
                    handled = true;
                }
                _ => {
                    self.modal = modal;
                }
            },
            ActiveModal::QuickConnect(qc) => {
                let items = self.build_palette_items(qc);
                match key.as_str() {
                    "up" => {
                        if !items.is_empty() {
                            qc.selected = (qc.selected + items.len() - 1) % items.len();
                            self.palette_scroll_handle.scroll_to_item(qc.selected);
                        }
                        self.modal = modal;
                        handled = true;
                    }
                    "down" => {
                        if !items.is_empty() {
                            qc.selected = (qc.selected + 1) % items.len();
                            self.palette_scroll_handle.scroll_to_item(qc.selected);
                        }
                        self.modal = modal;
                        handled = true;
                    }
                    "tab" => {
                        qc.category = if ks.modifiers.shift {
                            qc.category.prev()
                        } else {
                            qc.category.next()
                        };
                        qc.selected = 0;
                        self.palette_scroll_handle
                            .set_offset(gpui::point(px(0.0), px(0.0)));
                        self.modal = modal;
                        handled = true;
                    }
                    "enter" => {
                        let idx = qc.selected.min(items.len().saturating_sub(1));
                        if let Some(item) = items.get(idx).cloned() {
                            cx.stop_propagation();
                            self.execute_palette_item(item, cx);
                            return;
                        }
                        self.modal = modal;
                        handled = true;
                    }
                    _ => {
                        self.modal = modal;
                    }
                }
            }
            ActiveModal::McpApproval(_) => {
                self.modal = modal;
                match key.as_str() {
                    "enter" => {
                        self.resolve_mcp_approval(true, cx);
                        cx.stop_propagation();
                        return;
                    }
                    "n" | "backspace" => {
                        self.resolve_mcp_approval(false, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
            }
            ActiveModal::DangerConfirm(dc) => {
                if key == "enter" && dc.gate.accepts_key(Instant::now()) {
                    cx.stop_propagation();
                    self.run_confirmed_command(dc, cx);
                    return;
                }
                self.modal = modal;
            }
            ActiveModal::UploadConfirm(_) => {
                self.modal = modal;
                if key == "enter" {
                    cx.stop_propagation();
                    self.confirm_upload(true, cx);
                    return;
                }
            }
            ActiveModal::QuitConfirm(qc) => {
                if key == "enter" {
                    let quit_app = qc.quit_app;
                    cx.stop_propagation();
                    self.confirm_force_close_or_quit(quit_app, window, cx);
                    return;
                }
                self.modal = modal;
            }
            ActiveModal::UpdatePrompt => {
                self.modal = modal;
                if key == "enter" && !self.update_state.downloading {
                    cx.stop_propagation();
                    self.start_download_and_install_update(cx);
                    return;
                }
            }
            ActiveModal::Confirm(dc) => {
                if key == "enter" && dc.instead.is_none() {
                    let action = dc.action.clone();
                    cx.stop_propagation();
                    self.run_confirmed(action, cx);
                    return;
                }
                self.modal = modal;
            }
            ActiveModal::RemoteFileEditor(st) => {
                if ks.modifiers.secondary(cx) && key == "s" {
                    self.modal = modal;
                    cx.stop_propagation();
                    self.save_sftp_remote_editor(cx);
                    return;
                }
                if !st.loading && self.handle_remote_editor_key(st, ev, cx) {
                    handled = true;
                }
                self.modal = modal;
            }
            ActiveModal::SftpRename(_) => {
                self.modal = modal;
                if key == "enter" {
                    cx.stop_propagation();
                    self.submit_sftp_rename(cx);
                    return;
                }
            }
            ActiveModal::SftpChmod(_) => {
                self.modal = modal;
                if key == "enter" {
                    cx.stop_propagation();
                    self.submit_sftp_chmod(cx);
                    return;
                }
            }
            ActiveModal::Containers(_) => {
                self.modal = modal;
            }
            ActiveModal::NewSpace(ns) => match key.as_str() {
                "enter" => {
                    let name = ns.name.clone();
                    let color = ns.color_hex.clone();
                    let group = ns.bound_group.clone();
                    self.modal = ActiveModal::None;
                    self.ime_marked_text = None;
                    cx.stop_propagation();
                    self.create_user_space(name, color, group, cx);
                    return;
                }
                _ => {
                    self.modal = modal;
                }
            },
            ActiveModal::Snippets(sn) => {
                if sn.creating {
                    match key.as_str() {
                        "tab" => {
                            sn.create_field = (sn.create_field + 1) % 4;
                            self.modal = modal;
                            handled = true;
                        }
                        "enter" => {
                            self.modal = modal;
                            cx.stop_propagation();
                            self.save_new_snippet_from_modal(cx);
                            return;
                        }
                        _ => {
                            self.modal = modal;
                        }
                    }
                } else {
                    let matches = self.snippet_store.read().search(&sn.query);
                    match key.as_str() {
                        "up" if sn.focused_param.is_none() => {
                            if !matches.is_empty() {
                                sn.selected = (sn.selected + matches.len() - 1) % matches.len();
                                sn.param_values.clear();
                            }
                            self.modal = modal;
                            handled = true;
                        }
                        "down" if sn.focused_param.is_none() => {
                            if !matches.is_empty() {
                                sn.selected = (sn.selected + 1) % matches.len();
                                sn.param_values.clear();
                            }
                            self.modal = modal;
                            handled = true;
                        }
                        "tab" => {
                            let param_len = matches
                                .get(sn.selected)
                                .map(|s| s.placeholders().len())
                                .unwrap_or(0);
                            if param_len > 0 {
                                sn.focused_param = match sn.focused_param {
                                    None => Some(0),
                                    Some(i) if i + 1 < param_len => Some(i + 1),
                                    Some(_) => None,
                                };
                            }
                            self.modal = modal;
                            handled = true;
                        }
                        "enter" => {
                            let run_now = ks.modifiers.shift;
                            self.modal = modal;
                            cx.stop_propagation();
                            self.apply_selected_snippet(run_now, cx);
                            return;
                        }
                        _ => {
                            self.modal = modal;
                        }
                    }
                }
            }
        }
        if handled {
            cx.stop_propagation();
            cx.notify();
        } else if !ks.modifiers.platform && !ks.modifiers.function {
            cx.stop_propagation();
        }
    }

    /// Ask before something that cannot be undone, or that gives away control.
    pub fn ask_first(&mut self, state: ConfirmState, cx: &mut Context<Self>) {
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::Confirm(Box::new(state));
        cx.notify();
    }

    pub fn run_confirmed(&mut self, action: ConfirmedAction, cx: &mut Context<Self>) {
        self.modal = ActiveModal::None;
        match action {
            ConfirmedAction::RemoveHosts { hosts, groups } => {
                self.remove_hosts(&hosts, &groups, cx);
            }
            ConfirmedAction::DeleteSshKey { name, path } => {
                self.delete_managed_ssh_key(name, path, cx)
            }
            ConfirmedAction::DeleteRemoteEntry { path, is_dir } => {
                self.delete_sftp_entry(path, is_dir, cx)
            }
            ConfirmedAction::GiveMcpFullAccess => {
                self.set_mcp_policy(McpSecurityPolicy::FullAccess, cx);
            }
        }
    }
}

impl EntityInputHandler for WorkspaceView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.ime_marked_text.as_deref().unwrap_or("");
        let units: Vec<u16> = marked.encode_utf16().collect();
        let start = range_utf16.start.min(units.len());
        let end = range_utf16.end.min(units.len()).max(start);
        *adjusted_range = Some(start..end);
        Some(String::from_utf16_lossy(&units[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self
            .ime_marked_text
            .as_deref()
            .map_or(0, |s| s.encode_utf16().count());
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime_marked_text
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| 0..s.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.ime_marked_text.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime_marked_text = None;
        if !new_text.is_empty() {
            self.insert_committed_text(new_text, cx);
        } else {
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime_marked_text = (!new_text.is_empty()).then(|| new_text.to_string());
        self.context_menu = None;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let anchor = self.ime_anchor_bounds.get();
        if anchor.size.height > px(0.0) {
            Some(anchor)
        } else {
            Some(element_bounds)
        }
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(0)
    }

    fn accepts_text_input(&self, window: &mut Window, _cx: &mut Context<Self>) -> bool {
        // Bypass macOS IME-first dispatch when Option (Alt) is held (and not mid-composition)
        // so Option shortcuts like `⌥S` (Workspace Overview cycling) work reliably under Chinese Pinyin IME!
        if window.modifiers().alt && self.ime_marked_text.is_none() {
            return false;
        }
        self.accepts_ime_text_input()
    }
}

impl WorkspaceView {
    /// The current page as it fills the window, tabs included. (The overview is not a page of a
    /// space, it shows all of them.)
    pub(crate) fn render_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        self.note_questions_shown();
        self.note_start_page();
        let body = match self.page {
            WorkspacePage::Terminal | WorkspacePage::SpacesOverview => {
                self.render_terminal_page(window, cx).into_any_element()
            }
            WorkspacePage::Welcome => self.render_welcome_page(window, cx).into_any_element(),
            WorkspacePage::SshManager => self.render_ssh_manager_page(cx).into_any_element(),
            WorkspacePage::Tunnels => self.render_tunnels_page(cx).into_any_element(),
            WorkspacePage::FleetRun => self.render_fleet_run_page(cx).into_any_element(),
            WorkspacePage::Settings => div()
                .flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .when(self.hosts_sidebar_shown(), |el| {
                    el.child(self.render_hosts_sidebar(self.hosts_w(), None, cx))
                })
                .child(self.render_settings_page(cx))
                .into_any_element(),
        };
        let background = &self.settings.background;
        let has_wallpaper = background.has_visual_background(theme.is_light)
            && (background.scope == WallpaperScope::FullWindow
                || self.page == WorkspacePage::Terminal);
        let at_side = self.windows_at_side();
        let windows = at_side.then(|| self.render_windows_panel(window, cx));
        let top = match self.page {
            WorkspacePage::Welcome => None,
            _ if at_side => Some(self.render_window_head(window, cx).into_any_element()),
            _ => Some(self.render_tabbar(window, cx).into_any_element()),
        };

        div()
            .relative()
            .flex()
            .size_full()
            .when(has_wallpaper, |el| {
                el.children(self.render_wallpaper_backdrop())
            })
            .children(windows)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .children(top)
                    .child(body),
            )
            .into_any_element()
    }

    /// The active session with the side panels around it.
    fn render_terminal_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        const SLIDE_MS: f32 = 240.0;

        let theme = self.theme;
        let panels = self.panel_layout();
        self.sync_monitor(cx);
        for pane in self
            .active_tab_mut()
            .into_iter()
            .flat_map(|tab| &mut tab.panes)
        {
            pane.has_news = false;
        }

        // Coming from a neighbouring space, the page slides in from its side.
        let slide = self.space_slide.and_then(|(side, since)| {
            let t = since.elapsed().as_secs_f32() * 1000.0 / SLIDE_MS;
            (t < 1.0 && !cx.reduce_motion()).then(|| (side, (1.0 - t).powi(5)))
        });
        if slide.is_some() {
            window.request_animation_frame();
        } else {
            self.space_slide = None;
        }

        div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .when_some(slide, |el, (side, left)| {
                el.left(px(56.0 * side * left)).opacity(1.0 - 0.62 * left)
            })
            .when(self.hosts_sidebar_shown(), |el| {
                let picture = self.picture_in_sidebar();
                el.child(self.render_hosts_sidebar(self.hosts_w(), picture, cx))
            })
            .child(self.render_center_terminal(window, cx))
            .when(panels.sftp, |el| el.child(self.render_sftp_drawer(cx)))
            .when(panels.monitor, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .w(px(MONITOR_PANEL_W))
                        .h_full()
                        .bg(theme.sidebar_bg)
                        .border_l_1()
                        .border_color(theme.border_subtle)
                        .child(self.monitor_view.clone()),
                )
            })
            .children(self.render_monitor_below_tabs(cx))
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keep system Light/Dark appearance synced automatically even if macOS switched while unfocused.
        let sys_dark_now = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        if self.system_is_dark != sys_dark_now {
            self.system_is_dark = sys_dark_now;
            self.refresh_active_theme();
            self.sync_wallpaper_texture(cx);
        }
        self.window_w = f32::from(window.viewport_size().width);
        self.window_h = f32::from(window.viewport_size().height);
        self.sync_text_field();
        self.tidy_send_group();
        self.tidy_context_menu();
        self.seconds_shown.set(self.seconds_counted());
        let theme = self.theme;
        let now = Instant::now();
        if cx.reduce_motion() {
            self.space_zooms.clear();
        }
        self.space_zooms.advance(now);
        let zooms = self.space_zooms.frames(now);
        let content = if !zooms.is_empty() {
            window.request_animation_frame();
            self.render_space_zooms(&zooms, window, cx)
        } else if self.page == WorkspacePage::SpacesOverview {
            self.chosen_card = None;
            self.render_spaces_overview_page(window, cx)
                .into_any_element()
        } else {
            self.render_page(window, cx)
        };

        div()
            .id("workspace-root")
            .role(Role::Application)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.app_bg_solid)
            .text_color(theme.text_primary)
            .track_focus(&self.focus_handle)
            .capture_any_mouse_down(cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                if this.press_output_again(ev, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_any_mouse_up(cx.listener(|this, _, _, cx| this.release_mouse(cx)))
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release_mouse(cx)),
            )
            .on_action(cx.listener(|this, _: &MenuQuitApp, window, cx| {
                if matches!(this.modal, ActiveModal::QuitConfirm(_)) {
                    this.confirm_force_close_or_quit(true, window, cx);
                } else {
                    this.request_app_quit(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &MenuNewWindow, _, cx| {
                let shared = this.shared.clone();
                cx.defer(move |cx| open_workspace_window(shared, cx));
            }))
            .on_action(cx.listener(|this, _: &MenuOpenSettings, _, cx| {
                this.open_settings_tab(None, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuCheckUpdates, _, cx| {
                this.open_settings_tab(Some(SettingsCategory::Updates), cx);
                this.check_for_updates(true, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuShowWelcome, _, cx| {
                this.open_welcome_page(cx);
            }))
            .on_action(cx.listener(|this, _: &MenuOpenPalette, _, cx| {
                this.open_command_palette(crate::command_palette::PaletteCategory::All, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuNewTab, _, cx| {
                this.page = WorkspacePage::Terminal;
                this.open_local_tab(cx);
            }))
            .on_action(cx.listener(|this, _: &MenuPrevTab, _, cx| {
                this.switch_tab_relative(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuNextTab, _, cx| {
                this.switch_tab_relative(1, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuSplitHorizontal, _, cx| {
                this.page = WorkspacePage::Terminal;
                this.split_active_tab(SplitLayout::Horizontal, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuSplitVertical, _, cx| {
                this.page = WorkspacePage::Terminal;
                this.split_active_tab(SplitLayout::Vertical, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuToggleSidebar, _, cx| {
                this.toggle_side_panel(SidePanel::Left, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuToggleSftp, _, cx| {
                this.toggle_side_panel(SidePanel::Sftp, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuToggleOverview, _, cx| {
                this.toggle_spaces_overview(cx);
            }))
            .on_action(cx.listener(|_this, _: &MenuMinimizeWindow, window, _| {
                window.minimize_window();
            }))
            .on_action(cx.listener(|_this, _: &MenuZoomWindow, window, _| {
                window.zoom_window();
            }))
            .on_action(cx.listener(|_this, _: &MenuToggleFullScreen, window, _| {
                window.toggle_fullscreen();
            }))
            .on_action(
                cx.listener(|_this, _: &MenuShowCharacterPalette, window, _| {
                    window.show_character_palette();
                }),
            )
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_modifiers_changed(cx.listener(Self::handle_modifiers_changed))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style
                    .border_2()
                    .border_dashed()
                    .border_color(theme.accent_warp)
                    .bg(theme.drop_overlay_bg)
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                this.upload_external_paths(paths.paths().to_vec(), cx);
            }))
            .child(content)
            .when(
                self.space_hud.is_some() && self.page == WorkspacePage::Terminal,
                |el| el.child(self.render_space_switch_hud()),
            )
            .when(
                self.tools_menu_open
                    && !matches!(
                        self.page,
                        WorkspacePage::SpacesOverview | WorkspacePage::Welcome
                    ),
                |el| el.child(self.render_tools_menu_popover(cx)),
            )
            .when(
                self.space_popover_open
                    && !matches!(
                        self.page,
                        WorkspacePage::SpacesOverview | WorkspacePage::Welcome
                    ),
                |el| el.child(self.render_spaces_popover(cx)),
            )
            .children(self.render_context_menu(cx))
            .children(self.render_connecting_card(window, cx))
            .when(!matches!(self.modal, ActiveModal::None), |el| {
                el.child(self.render_active_modal(cx))
            })
            .children(self.render_drag_layer(cx))
            .when_some(self.toast.clone(), |el, toast| {
                el.child(self.render_toast(toast))
            })
    }
}
