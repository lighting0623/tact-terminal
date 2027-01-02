//! What stands beside the terminal: the windows with the hosts at the left edge, the files and the
//! monitor at the right one, and how they share the window with the terminal.
//!
//! In a narrow or half-screen window all three together would squeeze the terminal to nothing, so
//! whatever does not fit is left out until there is room again. The user's own on/off choice is kept
//! untouched.

use gpui::{Context, IntoElement, MouseButton, Pixels, div, prelude::*, px};
use uuid::Uuid;

use crate::modals::WorkspacePage;
use crate::settings::WindowListPlace;
use crate::tab::TerminalTab;
use crate::workspace::WorkspaceView;

/// The list of windows is as wide as it has been dragged, within these limits.
pub const WINDOWS_PANEL_W: f32 = 288.0;
pub const WINDOWS_PANEL_MIN_W: f32 = 224.0;
pub const WINDOWS_PANEL_MAX_W: f32 = 480.0;
/// And so is the list of hosts.
pub const HOSTS_PANEL_W: f32 = 300.0;
pub const HOSTS_PANEL_MIN_W: f32 = 240.0;
pub const HOSTS_PANEL_MAX_W: f32 = 760.0;
/// Left group navigation tree on the dedicated Host Manager page.
pub const SSH_NAV_W: f32 = 296.0;
pub const SSH_NAV_MIN_W: f32 = 236.0;
pub const SSH_NAV_MAX_W: f32 = 440.0;
pub const MONITOR_PANEL_W: f32 = 344.0;
const SFTP_PANEL_W: f32 = 340.0;
const SFTP_PANEL_WIDE_W: f32 = 460.0;

/// Room always reserved for the terminal (about 40 columns at the default font size).
const MIN_TERMINAL_W: f32 = 340.0;
/// Reserve when a single panel is open: asking for just that one should always show it.
const MIN_TERMINAL_W_SINGLE: f32 = 240.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidePanel {
    /// The windows with the hosts, or only the hosts while the windows are tabs in the title bar.
    Left,
    Sftp,
    Monitor,
}

/// The right edge of a list, which can be dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListEdge {
    Windows,
    Hosts,
    SshNav,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelLayout {
    pub left: bool,
    pub sftp: bool,
    pub monitor: bool,
}

impl PanelLayout {
    pub fn shows(self, panel: SidePanel) -> bool {
        match panel {
            SidePanel::Left => self.left,
            SidePanel::Sftp => self.sftp,
            SidePanel::Monitor => self.monitor,
        }
    }
}

/// Pick the wanted panels that fit next to the terminal: work surfaces first, glanceable info last.
fn fit_panels(window_w: f32, left_w: f32, sftp_w: f32, wanted: PanelLayout) -> PanelLayout {
    let wanted_count = [wanted.left, wanted.sftp, wanted.monitor]
        .into_iter()
        .filter(|&w| w)
        .count();
    let reserve = if wanted_count == 1 {
        MIN_TERMINAL_W_SINGLE
    } else {
        MIN_TERMINAL_W
    };
    let mut room = window_w - reserve;
    let mut take = |want: bool, width: f32| {
        let fits = want && width <= room;
        if fits {
            room -= width;
        }
        fits
    };
    let sftp = take(wanted.sftp, sftp_w);
    let left = take(wanted.left, left_w);
    let monitor = take(wanted.monitor, MONITOR_PANEL_W);
    PanelLayout {
        left,
        sftp,
        monitor,
    }
}

/// Below this width full-page views (hosts, settings, batch run) tighten up.
const NARROW_PAGE_W: f32 = 880.0;
/// Room that a page needs beside what is at the left edge.
const MIN_PAGE_W: f32 = 700.0;

impl WorkspaceView {
    /// The windows are to be listed at the left edge, whether there is room for that or not.
    pub fn lists_windows(&self) -> bool {
        self.settings.window_list == WindowListPlace::Side
    }

    /// The windows are listed at the left edge now. Otherwise they are tabs in the title bar.
    pub fn windows_at_side(&self) -> bool {
        if !self.lists_windows() {
            return false;
        }
        match self.page {
            WorkspacePage::Terminal | WorkspacePage::SpacesOverview => self.panel_layout().left,
            WorkspacePage::Welcome => false,
            _ => self.is_left_open() && self.window_w - self.windows_w() >= MIN_PAGE_W,
        }
    }

    pub fn windows_w(&self) -> f32 {
        let most = (self.window_w - 480.0).clamp(WINDOWS_PANEL_MIN_W, WINDOWS_PANEL_MAX_W);
        self.settings.windows_panel_w.min(most)
    }

    /// The window without the list of windows.
    pub(crate) fn area_w(&self) -> f32 {
        match self.windows_at_side() {
            true => self.window_w - self.windows_w(),
            false => self.window_w,
        }
    }

    /// Width of the list of hosts. Whatever is next to it keeps some room in a narrow window.
    pub fn hosts_w(&self) -> f32 {
        let most = (self.area_w() - 480.0).clamp(HOSTS_PANEL_MIN_W, HOSTS_PANEL_MAX_W);
        self.settings.hosts_panel_w.min(most)
    }

    /// Width of the left group navigation tree on the Host Manager page.
    pub fn ssh_nav_w(&self) -> f32 {
        let most = (self.area_w() - 480.0).clamp(SSH_NAV_MIN_W, SSH_NAV_MAX_W);
        self.settings.ssh_nav_w.clamp(SSH_NAV_MIN_W, most)
    }

    /// Width of what stands at the left edge beside the terminal, when it does.
    pub fn left_panel_w(&self) -> f32 {
        match self.lists_windows() {
            true => self.windows_w(),
            false => self.hosts_w(),
        }
    }

    /// How much of the window is left of the terminal now.
    pub fn left_w(&self) -> f32 {
        match self.panel_layout().left {
            true => self.left_panel_w(),
            false => 0.0,
        }
    }

    /// The pointer has dragged an edge to `x`.
    pub(crate) fn drag_edge(&mut self, edge: ListEdge, x: f32) {
        match edge {
            ListEdge::Windows => {
                self.settings.windows_panel_w = x.clamp(WINDOWS_PANEL_MIN_W, WINDOWS_PANEL_MAX_W);
            }
            ListEdge::Hosts => {
                let width = x - (self.window_w - self.area_w());
                self.settings.hosts_panel_w = width.clamp(HOSTS_PANEL_MIN_W, HOSTS_PANEL_MAX_W);
            }
            ListEdge::SshNav => {
                let width = x - (self.window_w - self.area_w());
                self.settings.ssh_nav_w = width.clamp(SSH_NAV_MIN_W, SSH_NAV_MAX_W);
            }
        }
    }

    /// The right edge of a list, which sits on it.
    pub(crate) fn render_list_edge(
        &self,
        edge: ListEdge,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let accent = self.theme.accent_warp;
        let is_dragging = self.dragging_edge == Some(edge);
        div()
            .id(("list-edge", edge as usize))
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(6.0))
            .cursor_col_resize()
            .when(is_dragging, |el| el.bg(accent.opacity(0.45)))
            .hover(move |s| s.bg(accent.opacity(0.32)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.dragging_edge = Some(edge);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dragging_edge = None;
                    cx.notify();
                }),
            )
    }

    fn is_left_open(&self) -> bool {
        match self.lists_windows() {
            true => !self.settings.window_list_folded,
            false => self.show_ssh_sidebar,
        }
    }

    fn set_left_open(&mut self, open: bool) {
        match self.lists_windows() {
            true => self.settings.window_list_folded = !open,
            false => self.show_ssh_sidebar = open,
        }
    }

    /// Width of the current page without what is next to it.
    pub(crate) fn page_w(&self) -> f32 {
        if self.page != WorkspacePage::Terminal && self.hosts_sidebar_shown() {
            self.area_w() - self.hosts_w()
        } else {
            self.area_w()
        }
    }

    pub(crate) fn is_narrow(&self) -> bool {
        self.page_w() < NARROW_PAGE_W
    }

    /// Width of a page's left column: `full`, shrinking along with a narrow window.
    pub(crate) fn page_rail_w(&self, full: f32) -> Pixels {
        px(full * (self.page_w() / NARROW_PAGE_W).clamp(0.7, 1.0))
    }

    /// Whether the list of hosts in their cards stands next to the current page. That of the hosts
    /// cannot do without it, and the batch page has one of its own. Everywhere else the hosts are
    /// below the windows when those are at the left edge.
    pub fn hosts_sidebar_shown(&self) -> bool {
        match self.page {
            WorkspacePage::Terminal => !self.lists_windows() && self.panel_layout().left,
            WorkspacePage::Settings => {
                !self.lists_windows() && self.show_ssh_sidebar && self.settings_have_room()
            }
            WorkspacePage::SshManager => true,
            _ => false,
        }
    }

    fn settings_have_room(&self) -> bool {
        self.window_w - self.hosts_w() >= MIN_PAGE_W
    }

    /// Whether typed text goes to the search box of the list of hosts.
    pub fn is_searching_hosts(&self) -> bool {
        self.ssh_manager.search_focused
            && !self.ssh_manager.new_group_open
            && !self.ssh_manager.group_filter_focused
            && self.hosts_sidebar_shown()
    }

    /// A click into the terminal takes the keyboard back from the inputs beside it.
    pub fn leave_side_inputs(&mut self, cx: &mut Context<Self>) {
        self.ssh_manager.search_focused = false;
        self.ssh_manager.group_filter_focused = false;
        self.ssh_manager.new_group_open = false;
        self.ssh_manager.tools_menu_open = false;
        if let Some(tab) = self.active_tab_mut() {
            tab.sftp_search_focused = false;
        }
        cx.notify();
    }

    /// The same button and shortcut on a page other than the terminal. Always says why when nothing
    /// can be shown.
    fn toggle_left_beside_page(&mut self, cx: &mut Context<Self>) {
        let has_room = match self.lists_windows() {
            true => self.window_w - self.windows_w() >= MIN_PAGE_W,
            false => self.settings_have_room(),
        };
        let is_free = self.lists_windows() || self.page == WorkspacePage::Settings;
        match self.page {
            WorkspacePage::Settings
            | WorkspacePage::SshManager
            | WorkspacePage::Tunnels
            | WorkspacePage::FleetRun
                if is_free && has_room =>
            {
                self.set_left_open(!self.is_left_open());
                self.settings.save();
                self.persist_space_state(None);
                cx.notify();
            }
            WorkspacePage::Settings
            | WorkspacePage::SshManager
            | WorkspacePage::Tunnels
            | WorkspacePage::FleetRun
                if is_free =>
            {
                self.show_toast("这个页面旁边放不下，把窗口拉宽一些再试", cx);
            }
            WorkspacePage::SshManager | WorkspacePage::FleetRun => {
                self.show_toast("这个页面离不开主机列表", cx);
            }
            _ => {}
        }
    }

    /// Panels on screen right now, given the user's choices, the session type and the window width.
    pub fn panel_layout(&self) -> PanelLayout {
        self.panel_layout_for(self.active_tab())
    }

    /// The same for the time when `tab` is the active one.
    pub fn panel_layout_for(&self, tab: Option<&TerminalTab>) -> PanelLayout {
        let has_host = tab.is_some_and(|t| t.has_remote_host());
        fit_panels(
            self.window_w,
            self.left_panel_w(),
            self.sftp_panel_w_for(tab),
            PanelLayout {
                left: self.is_left_open(),
                sftp: has_host && tab.is_some_and(|t| t.sftp_open),
                monitor: self.settings.monitor_docked && has_host,
            },
        )
    }

    pub fn sftp_panel_w(&self) -> f32 {
        self.sftp_panel_w_for(self.active_tab())
    }

    pub fn sftp_panel_w_for(&self, tab: Option<&TerminalTab>) -> f32 {
        let wide = tab.is_some_and(|t| t.sftp_wide);
        if wide && self.window_w - SFTP_PANEL_WIDE_W >= MIN_TERMINAL_W {
            SFTP_PANEL_WIDE_W
        } else {
            SFTP_PANEL_W
        }
    }

    fn set_side_panel(&mut self, panel: SidePanel, open: bool) {
        match panel {
            SidePanel::Left => self.set_left_open(open),
            SidePanel::Sftp => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.sftp_open = open;
                }
            }
            SidePanel::Monitor => self.settings.monitor_docked = open,
        }
    }

    /// Opens the file panel of the tab that a session is in.
    pub fn open_sftp_panel(&mut self, session_id: Uuid) {
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.pane_by_session_id(session_id).is_some());
        if let Some(tab) = tab {
            tab.sftp_open = true;
        }
    }

    /// Flip a panel. If it is switched on but would not fit, the other panels step aside for it, so
    /// the toggle always has a visible effect.
    pub fn toggle_side_panel(&mut self, panel: SidePanel, cx: &mut Context<Self>) {
        self.tools_menu_open = false;
        if panel == SidePanel::Left && self.page != WorkspacePage::Terminal {
            self.toggle_left_beside_page(cx);
            return;
        }
        let has_host = self.active_tab().is_some_and(|t| t.has_remote_host());
        let applies_here = match panel {
            SidePanel::Left => true,
            SidePanel::Sftp => has_host,
            SidePanel::Monitor => has_host,
        };
        let open = if applies_here {
            !self.panel_layout().shows(panel)
        } else {
            match panel {
                SidePanel::Left => !self.is_left_open(),
                SidePanel::Sftp => {
                    self.show_toast("连接 SSH 之后才能打开 SFTP", cx);
                    return;
                }
                // Nothing to show for this session, so remember it for the next SSH tab.
                SidePanel::Monitor => !self.settings.monitor_docked,
            }
        };
        self.set_side_panel(panel, open);

        if open && applies_here {
            for other in [SidePanel::Monitor, SidePanel::Left, SidePanel::Sftp] {
                if self.panel_layout().shows(panel) {
                    break;
                }
                if other != panel {
                    self.set_side_panel(other, false);
                }
            }
            match panel {
                SidePanel::Left => {}
                SidePanel::Monitor => self.trigger_telemetry_poll(),
                SidePanel::Sftp => {
                    if let Some(tab) = self.active_tab()
                        && tab.session.has_sftp()
                    {
                        let (id, cwd) = (tab.id, tab.sftp_cwd.clone());
                        self.refresh_sftp_dir(id, cwd, cx);
                    }
                }
            }
        }
        self.settings.save();
        self.persist_space_state(None);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: PanelLayout = PanelLayout {
        left: true,
        sftp: true,
        monitor: true,
    };

    fn terminal_w(window_w: f32, sftp_w: f32, l: PanelLayout) -> f32 {
        let mut w = window_w;
        if l.left {
            w -= HOSTS_PANEL_W;
        }
        if l.sftp {
            w -= sftp_w;
        }
        if l.monitor {
            w -= MONITOR_PANEL_W;
        }
        w
    }

    fn fit(window_w: f32, sftp_w: f32, wanted: PanelLayout) -> PanelLayout {
        fit_panels(window_w, HOSTS_PANEL_W, sftp_w, wanted)
    }

    #[test]
    fn default_window_keeps_every_panel() {
        assert_eq!(fit(1360.0, SFTP_PANEL_W, ALL), ALL);
        assert_eq!(fit(1460.0, SFTP_PANEL_WIDE_W, ALL), ALL);
    }

    #[test]
    fn narrow_windows_drop_panels_but_never_the_terminal() {
        let mid = fit(1100.0, SFTP_PANEL_W, ALL);
        assert!(mid.sftp && mid.left && !mid.monitor);

        let half_screen = fit(720.0, SFTP_PANEL_W, ALL);
        assert!(half_screen.sftp && !half_screen.left && !half_screen.monitor);

        let mut w = 640.0;
        while w <= 2000.0 {
            let l = fit(w, SFTP_PANEL_W, ALL);
            assert!(terminal_w(w, SFTP_PANEL_W, l) >= MIN_TERMINAL_W, "at {w}");
            w += 10.0;
        }
    }

    #[test]
    fn a_single_requested_panel_always_fits_the_smallest_window() {
        for wanted in [
            PanelLayout {
                left: true,
                ..Default::default()
            },
            PanelLayout {
                sftp: true,
                ..Default::default()
            },
            PanelLayout {
                monitor: true,
                ..Default::default()
            },
        ] {
            assert_eq!(fit(640.0, SFTP_PANEL_W, wanted), wanted);
        }
    }
}
