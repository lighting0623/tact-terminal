#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod approvals;
mod command_palette;
mod completion_menu;
mod context_menu;
mod dir_popover;
mod fleet_ui;
mod gpu_grid;
mod host_list;
mod host_picks;
mod icons;
mod links;
mod login_ui;
mod mcp_bridge;
mod modals;
mod monitor;
mod pinned_head;
mod popover;
mod pty_keys;
mod reconnect;
mod render_blocks;
mod render_dialogs;
mod render_panels;
mod render_settings_page;
mod render_sftp;
mod render_spaces;
mod render_ssh_page;
mod render_tunnels_page;
mod selection;
mod send_group;
mod settings;
mod sftp_editor;
mod shortcuts;
mod side_panels;
mod snippets;
mod spaces;
mod start_page;
mod tab;
mod text_field;
mod theme;
mod theme_store;
mod ui;
mod update_ui;
mod updater;
mod upload_ui;
mod views;
mod wallpaper;
mod welcome;
mod window_choices;
mod window_list;
mod workspace;
mod workspace_ext;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[cfg(target_os = "macos")]
use gpui::KeyBinding;
use gpui::{
    App, Bounds, Menu, MenuItem, SystemMenuType, TitlebarOptions, WindowBounds, WindowOptions,
    actions, point, prelude::*, px, size,
};
use gpui_platform::application;
use parking_lot::RwLock;
use term_completer::{CompletionEngine, CompletionEnv, HistoryStore, LocalCompletionEnv};
use term_ssh::{PersistentTunnelDaemon, SshHostStore};
use tracing_subscriber::EnvFilter;

use crate::settings::AppSettings;
use crate::shortcuts::{ShortcutAction, ShortcutMap};
use crate::snippets::SnippetStore;
use crate::spaces::SpaceStore;
use crate::workspace::WorkspaceView;

actions!(
    my_terminal,
    [
        MenuNewWindow,
        MenuQuitApp,
        MenuHideApp,
        MenuHideOtherApps,
        MenuUnhideAllApps,
        MenuOpenSettings,
        MenuCheckUpdates,
        MenuShowWelcome,
        MenuOpenPalette,
        MenuNewTab,
        MenuPrevTab,
        MenuNextTab,
        MenuSplitHorizontal,
        MenuSplitVertical,
        MenuToggleSidebar,
        MenuToggleSftp,
        MenuToggleOverview,
        MenuMinimizeWindow,
        MenuZoomWindow,
        MenuToggleFullScreen,
        MenuShowCharacterPalette,
    ]
);

/// Process-wide services shared across all `⌘N` windows (preventing duplicate SQLite/MCP binds).
#[derive(Clone)]
pub struct AppSharedServices {
    pub rt: tokio::runtime::Handle,
    pub host_store: Arc<RwLock<SshHostStore>>,
    pub snippet_store: Arc<RwLock<SnippetStore>>,
    pub history: Arc<HistoryStore>,
    pub completer: Arc<CompletionEngine>,
    pub tunnel_daemon: Arc<PersistentTunnelDaemon>,
    pub tunnels_booted: Arc<AtomicBool>,
    pub mcp_started: Arc<AtomicBool>,
    pub window_seq: Arc<AtomicUsize>,
    pub dev_open_page: Option<String>,
}

impl AppSharedServices {
    pub fn new(rt: tokio::runtime::Handle, dev_open_page: Option<String>) -> Self {
        let host_store = Arc::new(RwLock::new(SshHostStore::load_default()));
        let snippet_store = Arc::new(RwLock::new(SnippetStore::load_default()));
        let history = Arc::new(
            HistoryStore::open_default()
                .unwrap_or_else(|_| HistoryStore::open_in_memory().expect("in-memory sqlite")),
        );
        let completer = Arc::new(CompletionEngine::new());
        let tunnel_daemon = Arc::new(PersistentTunnelDaemon::new(rt.clone()));
        // Commands on the user's own `PATH` count as known from the first keystroke on.
        let learner = Arc::clone(&completer);
        rt.spawn(async move {
            let env: Arc<dyn CompletionEnv> = Arc::new(LocalCompletionEnv::new("", Vec::new));
            learner.learn_commands(&env).await;
        });
        Self {
            rt,
            host_store,
            snippet_store,
            history,
            completer,
            tunnel_daemon,
            tunnels_booted: Arc::new(AtomicBool::new(false)),
            mcp_started: Arc::new(AtomicBool::new(false)),
            window_seq: Arc::new(AtomicUsize::new(0)),
            dev_open_page,
        }
    }
}

/// Build the native macOS menu bar dynamically from the user's current `ShortcutMap`
/// so modifying any shortcut in Settings immediately updates the menu bar labels too.
pub fn build_app_menus(shortcuts: &ShortcutMap) -> Vec<Menu> {
    let lbl = |name: &str, act: ShortcutAction| -> String {
        format!("{name}{}", shortcuts.tooltip_suffix(act))
    };
    vec![
        Menu {
            name: "Tact".into(),
            items: vec![
                MenuItem::action(
                    lbl("偏好设置…", ShortcutAction::OpenSettings),
                    MenuOpenSettings,
                ),
                MenuItem::action("检查更新…", MenuCheckUpdates),
                MenuItem::action("欢迎页", MenuShowWelcome),
                MenuItem::separator(),
                MenuItem::os_submenu("服务", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("隐藏 Tact", MenuHideApp),
                MenuItem::action("隐藏其他", MenuHideOtherApps),
                MenuItem::action("全部显示", MenuUnhideAllApps),
                MenuItem::separator(),
                MenuItem::action("退出 Tact", MenuQuitApp),
            ],
            disabled: false,
        },
        Menu {
            name: "文件".into(),
            items: vec![
                MenuItem::action(
                    lbl("新建独立窗口", ShortcutAction::NewWindow),
                    MenuNewWindow,
                ),
                MenuItem::action(lbl("新建窗口", ShortcutAction::NewTab), MenuNewTab),
                MenuItem::separator(),
                MenuItem::action(lbl("上一个窗口", ShortcutAction::PrevTab), MenuPrevTab),
                MenuItem::action(lbl("下一个窗口", ShortcutAction::NextTab), MenuNextTab),
                MenuItem::separator(),
                MenuItem::action(
                    lbl("左右分屏", ShortcutAction::SplitHorizontal),
                    MenuSplitHorizontal,
                ),
                MenuItem::action(
                    lbl("上下分屏", ShortcutAction::SplitVertical),
                    MenuSplitVertical,
                ),
            ],
            disabled: false,
        },
        Menu {
            name: "视图".into(),
            items: vec![
                MenuItem::action(
                    lbl("命令面板", ShortcutAction::QuickConnect),
                    MenuOpenPalette,
                ),
                MenuItem::action(
                    lbl("全部工作区", ShortcutAction::ToggleSpacesOverview),
                    MenuToggleOverview,
                ),
                MenuItem::separator(),
                MenuItem::action(
                    lbl("侧边栏", ShortcutAction::ToggleSshSidebar),
                    MenuToggleSidebar,
                ),
                MenuItem::action(
                    lbl("SFTP 面板", ShortcutAction::ToggleSftpDrawer),
                    MenuToggleSftp,
                ),
            ],
            disabled: false,
        },
        Menu {
            name: "窗口".into(),
            items: vec![
                MenuItem::action("最小化", MenuMinimizeWindow),
                MenuItem::action("缩放", MenuZoomWindow),
                MenuItem::separator(),
                MenuItem::action("进入全屏幕", MenuToggleFullScreen),
            ],
            disabled: false,
        },
    ]
}

/// Install the application menu bar and, on macOS, register the `"窗口"` menu with AppKit
/// (`[NSApp setWindowsMenu:]`) and connect the Full Screen item to `@selector(toggleFullScreen:)`
/// so native macOS window tiling (`Fn+Ctrl+...`), `Fn+F`, `⌃⌘F`, and the open-windows list work.
pub fn apply_app_menus(shortcuts: &ShortcutMap, cx: &mut App) {
    cx.set_menus(build_app_menus(shortcuts));
    #[cfg(target_os = "macos")]
    register_macos_native_window_menu();
}

#[cfg(target_os = "macos")]
fn bind_macos_system_keys(cx: &mut App) {
    // Put `ctrl-cmd-f` before `fn-f` so GPUI shows `⌃⌘F` as the menu bar key equivalent
    // while both `⌃⌘F` and macOS `Fn+F` (Globe+F) toggle native fullscreen seamlessly.
    cx.bind_keys([
        KeyBinding::new("cmd-q", MenuQuitApp, None),
        KeyBinding::new("cmd-h", MenuHideApp, None),
        KeyBinding::new("alt-cmd-h", MenuHideOtherApps, None),
        KeyBinding::new("cmd-m", MenuMinimizeWindow, None),
        KeyBinding::new("ctrl-cmd-f", MenuToggleFullScreen, None),
        KeyBinding::new("fn-f", MenuToggleFullScreen, None),
        KeyBinding::new("ctrl-cmd-space", MenuShowCharacterPalette, None),
    ]);
}

#[cfg(target_os = "macos")]
fn register_macos_native_window_menu() {
    use std::ffi::c_void;

    #[link(name = "objc", kind = "dylib")]
    unsafe extern "C" {
        fn objc_getClass(name: *const std::ffi::c_char) -> *mut c_void;
        fn sel_registerName(name: *const std::ffi::c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    type Msg0 = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
    type Msg1Void = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);

    unsafe {
        let msg0 = std::mem::transmute::<*const (), Msg0>(objc_msgSend as *const ());
        let msg1_void = std::mem::transmute::<*const (), Msg1Void>(objc_msgSend as *const ());

        let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
        if ns_app_cls.is_null() {
            return;
        }
        let app = msg0(ns_app_cls, sel_registerName(c"sharedApplication".as_ptr()));
        if app.is_null() {
            return;
        }
        let main_menu = msg0(app, sel_registerName(c"mainMenu".as_ptr()));
        if main_menu.is_null() {
            return;
        }
        let items = msg0(main_menu, sel_registerName(c"itemArray".as_ptr()));
        if items.is_null() {
            return;
        }
        let window_menu_item = msg0(items, sel_registerName(c"lastObject".as_ptr()));
        if window_menu_item.is_null() {
            return;
        }
        let window_submenu = msg0(window_menu_item, sel_registerName(c"submenu".as_ptr()));
        if window_submenu.is_null() {
            return;
        }
        // Wire the last item ("进入全屏幕") to AppKit's native `toggleFullScreen:` selector
        // BEFORE calling `setWindowsMenu:` (which appends AppKit window-tiling/list items),
        // so macOS automatically flips its label to "退出全屏幕" and routes Globe/Fn+F natively.
        let sub_items = msg0(window_submenu, sel_registerName(c"itemArray".as_ptr()));
        if !sub_items.is_null() {
            let fs_item = msg0(sub_items, sel_registerName(c"lastObject".as_ptr()));
            if !fs_item.is_null() {
                msg1_void(
                    fs_item,
                    sel_registerName(c"setAction:".as_ptr()),
                    sel_registerName(c"toggleFullScreen:".as_ptr()),
                );
            }
        }

        msg1_void(
            app,
            sel_registerName(c"setWindowsMenu:".as_ptr()),
            window_submenu,
        );
    }
}

pub fn open_workspace_window(shared: AppSharedServices, cx: &mut App) {
    let has_existing_windows = !cx.windows().is_empty();
    let idx = shared.window_seq.fetch_add(1, Ordering::Relaxed);
    let saved_store = SpaceStore::load_default();
    let initial_bounds = if !has_existing_windows {
        saved_store
            .window_bounds
            .map(|b| b.to_gpui())
            .unwrap_or_else(|| {
                WindowBounds::Windowed(Bounds::centered(None, size(px(1360.0), px(840.0)), cx))
            })
    } else {
        // Offset secondary `⌘N` windows gracefully so they cascade visually
        let offset = (((idx.max(1)) % 6) as f32) * 28.0;
        let base = Bounds::centered(None, size(px(1360.0), px(840.0)), cx);
        WindowBounds::Windowed(Bounds::new(
            point(base.origin.x + px(offset), base.origin.y + px(offset)),
            base.size,
        ))
    };

    let options = WindowOptions {
        window_bounds: Some(initial_bounds),
        // Below this even a single side panel would leave no usable terminal.
        window_min_size: Some(size(px(640.0), px(420.0))),
        titlebar: Some(TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: if cfg!(target_os = "macos") {
                Some(point(px(14.0), px(13.5)))
            } else {
                None
            },
        }),
        app_owns_titlebar_drag: true,
        use_display_p3: cfg!(target_os = "macos"),
        focus: true,
        show: true,
        ..Default::default()
    };

    cx.open_window(options, move |window, cx| {
        let entity = cx.new(|cx| WorkspaceView::new(shared.clone(), window, cx));
        let weak_close = entity.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak_close
                .update(cx, |view, cx| view.handle_window_should_close(window, cx))
                .unwrap_or(true)
        });
        entity
    })
    .detach();
}

#[cfg(target_os = "macos")]
fn apply_macos_crisp_font_preference(crisp: bool) {
    use std::ffi::{CStr, c_void};

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFPreferencesCurrentApplication: *const c_void;
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const std::ffi::c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFNumberCreate(
            allocator: *const c_void,
            the_type: isize,
            value_ptr: *const c_void,
        ) -> *const c_void;
        fn CFPreferencesSetAppValue(
            key: *const c_void,
            value: *const c_void,
            app_id: *const c_void,
        );
        fn CFRelease(cf: *const c_void);
    }

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT64_TYPE: isize = 4;
    const KEY: &CStr = c"AppleFontSmoothing";

    unsafe {
        let cf_key =
            CFStringCreateWithCString(std::ptr::null(), KEY.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_key.is_null() {
            return;
        }
        if crisp {
            let zero: i64 = 0;
            let cf_num = CFNumberCreate(
                std::ptr::null(),
                K_CF_NUMBER_SINT64_TYPE,
                (&raw const zero).cast(),
            );
            if !cf_num.is_null() {
                CFPreferencesSetAppValue(cf_key, cf_num, kCFPreferencesCurrentApplication);
                CFRelease(cf_num);
            }
        } else {
            CFPreferencesSetAppValue(cf_key, std::ptr::null(), kCFPreferencesCurrentApplication);
        }
        CFRelease(cf_key);
    }
}

fn main() {
    // Support `--mcp-stdio` bridge mode so Claude Desktop / Cursor / Claude Code can connect
    // directly over stdio to the running GUI `my-terminal` MCP HTTP endpoint!
    if std::env::args().any(|a| a == "--mcp-stdio") {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("failed to initialize Tokio runtime for MCP stdio");
        let cfg = AppSettings::load().mcp;
        if let Err(err) = rt.block_on(term_mcp::run_stdio_bridge(cfg)) {
            eprintln!("Tact MCP stdio bridge error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let dev_open_page =
        std::env::args().find_map(|a| a.strip_prefix("--dev-page=").map(str::to_string));

    let boot_settings = AppSettings::load();
    #[cfg(target_os = "macos")]
    {
        apply_macos_crisp_font_preference(boot_settings.crisp_font_rendering);
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to initialize Tokio runtime");
    let rt_handle = runtime.handle().clone();

    let shared = AppSharedServices::new(rt_handle, dev_open_page);
    let initial_shortcuts = boot_settings.shortcuts;

    let app = application();
    // Clicking the Dock icon on macOS (or re-launching while already running):
    // - If a window exists (e.g. minimized to Dock), un-minimize and bring it to front.
    // - If all windows were closed with `×`, immediately open a new workspace window!
    let shared_for_reopen = shared.clone();
    app.on_reopen(move |cx| {
        let windows = cx.window_stack().unwrap_or_else(|| cx.windows());
        if let Some(win) = windows.first().copied() {
            let _ = win.update(cx, |_, window, _| {
                window.activate_window();
            });
        } else {
            open_workspace_window(shared_for_reopen.clone(), cx);
        }
        cx.activate(true);
    });

    app.run(move |cx: &mut App| {
        #[cfg(target_os = "macos")]
        bind_macos_system_keys(cx);
        apply_app_menus(&initial_shortcuts, cx);

        let shared_for_new = shared.clone();
        cx.on_action(move |_: &MenuNewWindow, cx| {
            open_workspace_window(shared_for_new.clone(), cx);
        });
        let shared_for_tab = shared.clone();
        cx.on_action(move |_: &MenuNewTab, cx| {
            if cx.windows().is_empty() {
                open_workspace_window(shared_for_tab.clone(), cx);
            }
        });
        let shared_for_settings = shared.clone();
        cx.on_action(move |_: &MenuOpenSettings, cx| {
            if cx.windows().is_empty() {
                let mut s = shared_for_settings.clone();
                s.dev_open_page = Some("settings".into());
                open_workspace_window(s, cx);
            }
        });
        let shared_for_updates = shared.clone();
        cx.on_action(move |_: &MenuCheckUpdates, cx| {
            if cx.windows().is_empty() {
                let mut s = shared_for_updates.clone();
                s.dev_open_page = Some("settings:updates".into());
                open_workspace_window(s, cx);
            }
        });
        let shared_for_welcome = shared.clone();
        cx.on_action(move |_: &MenuShowWelcome, cx| {
            if cx.windows().is_empty() {
                let mut s = shared_for_welcome.clone();
                s.dev_open_page = Some("welcome".into());
                open_workspace_window(s, cx);
            }
        });
        cx.on_action(|_: &MenuHideApp, cx| cx.hide());
        cx.on_action(|_: &MenuHideOtherApps, cx| cx.hide_other_apps());
        cx.on_action(|_: &MenuUnhideAllApps, cx| cx.unhide_other_apps());
        cx.on_action(|_: &MenuQuitApp, cx| cx.quit());

        open_workspace_window(shared.clone(), cx);
        cx.activate(true);
    });

    drop(runtime);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Keystroke;

    #[test]
    fn macos_system_window_keybindings_and_menus_are_valid() {
        for spec in [
            "cmd-q",
            "cmd-h",
            "alt-cmd-h",
            "cmd-m",
            "ctrl-cmd-f",
            "fn-f",
            "ctrl-cmd-space",
        ] {
            let ks = Keystroke::parse(spec).unwrap_or_else(|e| panic!("invalid '{spec}': {e}"));
            assert!(
                !ks.key.is_empty(),
                "parsed empty key for system binding {spec}"
            );
        }
        let fn_f = Keystroke::parse("fn-f").expect("fn-f");
        assert!(fn_f.modifiers.function && !fn_f.modifiers.platform && fn_f.key == "f");
        let ctrl_cmd_f = Keystroke::parse("ctrl-cmd-f").expect("ctrl-cmd-f");
        assert!(
            ctrl_cmd_f.modifiers.control && ctrl_cmd_f.modifiers.platform && ctrl_cmd_f.key == "f"
        );

        let menus = build_app_menus(&ShortcutMap::default());
        assert_eq!(menus.first().map(|m| m.name.as_ref()), Some("Tact"));
        assert_eq!(menus.last().map(|m| m.name.as_ref()), Some("窗口"));
        // Last item of "窗口" must remain "进入全屏幕" for `register_macos_native_window_menu`.
        let win_items = &menus.last().unwrap().items;
        let last_name = match win_items.last() {
            Some(MenuItem::Action { name, .. }) => Some(name.as_ref()),
            _ => None,
        };
        assert_eq!(last_name, Some("进入全屏幕"));
    }
}
