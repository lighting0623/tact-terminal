use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AsyncApp, Context, WeakEntity};
use serde_json::json;
use term_core::{CommandRisk, classify_command, export_blocks_markdown};
use term_mcp::{McpApprovalRequest, McpSecurityPolicy, start_http_server};
use term_session::TerminalSession;
use term_ssh::{PortForwardRule, SshConnectOptions, SshHostGroup, SshHostProfile, SshHostStore};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::mcp_bridge::{McpUiCommand, SessionRegistryEntry};
use crate::modals::{
    ActiveModal, ConsentGate, DangerConfirmState, McpApprovalModalState, NewSpaceModalState,
    SnippetsModalState, TabSlot, WorkspacePage,
};
use crate::snippets::CommandSnippet;
use crate::spaces::{Space, SpaceKind, SwitcherModifierOutcome, SwitcherShortcutOutcome};
use crate::tab::{GIVEN_UP_AFTER, SplitLayout, TerminalPane, TerminalTab};
use crate::views::Access;
use crate::workspace::{UiEvent, WorkspaceView};

/// The input line is out of sight while something is running.
const IN_INPUT_FOR_LATER: &str = "这里还有命令在运行，先放进输入框了";

impl WorkspaceView {
    // -------------------------------------------------------------------------
    // ego-lite Style Workspaces (User Spaces + AI Agent Spaces)
    // -------------------------------------------------------------------------

    pub fn active_space(&self) -> Option<&Space> {
        self.spaces.get(self.active_space)
    }

    pub fn active_space_id(&self) -> Uuid {
        self.spaces
            .get(self.active_space)
            .map(|s| s.id)
            .unwrap_or_else(Uuid::nil)
    }

    /// Global indices in `self.tabs` belonging to `space_id`.
    pub fn tab_indices_in_space(&self, space_id: Uuid) -> Vec<usize> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.space_id == space_id)
            .map(|(i, _)| i)
            .collect()
    }

    /// Check whether the modifier key associated with `ToggleSpacesOverview` (default `⌥`)
    /// is currently held down.
    pub fn overview_hold_modifier_down(&self, mods: &gpui::Modifiers) -> bool {
        if let Some(combo) = self
            .settings
            .shortcuts
            .get(crate::shortcuts::ShortcutAction::ToggleSpacesOverview)
        {
            if combo.alt {
                return mods.alt;
            }
            if combo.cmd {
                return mods.platform;
            }
            if combo.ctrl {
                return mods.control;
            }
            return false;
        }
        mods.alt
    }

    /// Switch to another ego-lite Space, preserving each Space's last active tab.
    /// - From Spaces Overview: the chosen card grows until it fills the window.
    /// - From Terminal (`⌘⌥←/→`, popover, command palette): plays directional slide + HUD pill.
    pub fn select_space(&mut self, space_id: Uuid, cx: &mut Context<Self>) {
        let Some(next_idx) = self.spaces.iter().position(|s| s.id == space_id) else {
            return;
        };
        let was_overview = self.page == WorkspacePage::SpacesOverview;
        let old_idx = self.active_space;
        let changed = next_idx != old_idx || was_overview;

        self.remember_front_window();
        self.active_space = next_idx;
        self.page = if was_overview && next_idx == old_idx {
            // Back to where one came from.
            self.overview_from
        } else {
            WorkspacePage::Terminal
        };
        self.space_popover_open = false;
        self.space_hover_trigger = false;
        self.space_hover_popover = false;
        self.space_switcher.reset();
        self.space_switcher.selected = next_idx;

        if was_overview {
            self.chosen_card = Some((space_id, self.build_space_preview(&self.spaces[next_idx])));
            self.space_zooms.grow(space_id, Instant::now());
            self.space_hud = None;
        } else if changed {
            self.space_zooms.clear();
            let dir = if next_idx > old_idx { 1.0 } else { -1.0 };
            self.space_slide = Some((dir, Instant::now()));
            self.trigger_space_hud(next_idx);
        }

        self.bring_up_last_window(cx);
        self.persist_space_state(None);
        cx.notify();
    }

    fn remember_front_window(&mut self) {
        if let Some(window) = self.tabs.get(self.active_tab).map(|tab| tab.tab_id)
            && let Some(space) = self.spaces.get_mut(self.active_space)
        {
            space.last_active_tab = Some(window);
        }
    }

    /// Puts the window in front that was there the last time in the workspace that is open now.
    /// A workspace of the user always has one.
    fn bring_up_last_window(&mut self, cx: &mut Context<Self>) {
        let Some(space) = self.spaces.get(self.active_space) else {
            return;
        };
        let (space_id, last, is_agent) = (space.id, space.last_active_tab, space.kind.is_agent());
        let windows = self.tab_indices_in_space(space_id);
        let last = windows
            .iter()
            .find(|&&at| Some(self.tabs[at].tab_id) == last);
        match last.or(windows.first()) {
            Some(&at) => self.active_tab = at,
            None if is_agent => {}
            None => self.open_local_tab_in_space(space_id, true, cx),
        }
    }

    pub fn open_new_space_modal(&mut self, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.space_popover_open = false;
        self.tools_menu_open = false;
        self.space_switcher.reset();
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::NewSpace(NewSpaceModalState::new());
        cx.notify();
    }

    pub fn switch_space_relative(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.spaces.len();
        if len <= 1 {
            return;
        }
        let next = (self.active_space as isize + delta).rem_euclid(len as isize) as usize;
        if let Some(sp) = self.spaces.get(next) {
            let sid = sp.id;
            self.select_space(sid, cx);
        }
    }

    fn trigger_space_hud(&mut self, idx: usize) {
        let Some(sp) = self.spaces.get(idx) else {
            return;
        };
        self.space_hud_seq = self.space_hud_seq.wrapping_add(1);
        let seq = self.space_hud_seq;
        self.space_hud = Some((
            seq,
            sp.name.clone(),
            sp.color_hex.clone(),
            idx,
            self.spaces.len(),
        ));
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(980)).await;
            let _ = ui_tx.send(UiEvent::SpaceHudExpire(seq));
        });
    }

    pub fn set_space_trigger_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.space_hover_trigger = hovered;
        self.space_hover_gen = self.space_hover_gen.wrapping_add(1);
        if hovered {
            if self.page != WorkspacePage::SpacesOverview && !self.space_popover_open {
                self.space_popover_open = true;
                self.space_popover_seq = self.space_popover_seq.wrapping_add(1);
                cx.notify();
            }
        } else if !self.space_hover_popover && self.space_popover_open {
            let gen_id = self.space_hover_gen;
            let ui_tx = self.ui_tx.clone();
            self.rt.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(160)).await;
                let _ = ui_tx.send(UiEvent::SpaceHoverLeaveCheck(gen_id));
            });
        }
    }

    pub fn set_space_popover_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.space_hover_popover = hovered;
        self.space_hover_gen = self.space_hover_gen.wrapping_add(1);
        if !hovered && !self.space_hover_trigger && self.space_popover_open {
            let gen_id = self.space_hover_gen;
            let ui_tx = self.ui_tx.clone();
            self.rt.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(160)).await;
                let _ = ui_tx.send(UiEvent::SpaceHoverLeaveCheck(gen_id));
            });
            cx.notify();
        }
    }

    /// The active space shrinks to its card.
    fn leave_for_overview(&mut self) {
        self.overview_from = self.page;
        self.page = WorkspacePage::SpacesOverview;
        self.space_zooms
            .shrink(self.active_space_id(), Instant::now());
    }

    pub fn toggle_spaces_overview(&mut self, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.space_popover_open = false;
        self.space_hover_trigger = false;
        self.space_hover_popover = false;
        let active_idx = self.active_space.min(self.spaces.len().saturating_sub(1));
        let active_id = self.active_space_id();
        if self.page == WorkspacePage::SpacesOverview {
            self.page = self.overview_from;
            self.space_switcher.reset();
            self.space_hud = None;
            self.space_zooms.grow(active_id, Instant::now());
        } else {
            self.space_switcher
                .enter_from_button(active_idx, self.spaces.len());
            self.leave_for_overview();
        }
        cx.notify();
    }

    /// ego-lite `⌥S` hold-cycle-release shortcut handler:
    /// - From Terminal: Zooms out to Overview (`⌥` held tracks continuation).
    ///   - Release `⌥` immediately without tapping `S` again -> stay in Overview.
    ///   - Keep holding `⌥` + tap `S` again -> arms quick-switch (blue ring + `⌥ S` badge)
    ///     and cycles selection; releasing `⌥` immediately Zooms-In to the chosen card!
    /// - Already resting in Overview:
    ///   - 1st `⌥S` arms focused card (blue ring + `⌥ S` badge; release `⌥` zooms right in).
    ///   - Additional `S` taps while still holding `⌥` cycle through subsequent cards!
    pub fn handle_spaces_overview_shortcut(
        &mut self,
        ks: &gpui::Keystroke,
        reverse_override: bool,
        cx: &mut Context<Self>,
    ) {
        self.ime_marked_text = None;
        self.space_popover_open = false;
        self.space_hover_trigger = false;
        self.space_hover_popover = false;

        let in_overview = self.page == WorkspacePage::SpacesOverview;
        let total = self.spaces.len();
        let active_idx = self.active_space.min(total.saturating_sub(1));
        let mod_down = self.overview_hold_modifier_down(&ks.modifiers);
        let base_has_shift = self
            .settings
            .shortcuts
            .get(crate::shortcuts::ShortcutAction::ToggleSpacesOverview)
            .is_some_and(|c| c.shift);
        let reverse = reverse_override || (ks.modifiers.shift && !base_has_shift);

        match self.space_switcher.on_shortcut_press(
            in_overview,
            active_idx,
            total,
            mod_down,
            reverse,
        ) {
            SwitcherShortcutOutcome::OpenedOverview => self.leave_for_overview(),
            SwitcherShortcutOutcome::UpdatedOverview => {}
        }
        cx.notify();
    }

    /// Handles macOS `NSEventType::FlagsChanged` (`ModifiersChangedEvent`) on the workspace root:
    /// - Holding `⌥` alone in Overview reveals the dark `⌥ S` hint pill on the focused card.
    /// - Releasing `⌥` after arming/cycling immediately confirms and Hero Zooms-In to that Space!
    pub fn handle_modifiers_changed(
        &mut self,
        ev: &gpui::ModifiersChangedEvent,
        _window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.modal, ActiveModal::None) {
            return;
        }
        let in_overview = self.page == WorkspacePage::SpacesOverview;
        let mod_down = self.overview_hold_modifier_down(&ev.modifiers);
        match self
            .space_switcher
            .on_modifier_change(in_overview, mod_down, self.spaces.len())
        {
            SwitcherModifierOutcome::NoChange => {}
            SwitcherModifierOutcome::RepaintOnly => {
                cx.notify();
            }
            SwitcherModifierOutcome::CommitSelection(idx) => {
                if let Some(sp) = self.spaces.get(idx) {
                    let sid = sp.id;
                    self.select_space(sid, cx);
                } else {
                    self.toggle_spaces_overview(cx);
                }
            }
        }
    }

    pub fn step_overview_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.space_switcher.on_nav_step(delta, self.spaces.len());
        cx.notify();
    }

    pub fn confirm_overview_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(sp) = self.spaces.get(self.space_switcher.selected) {
            let sid = sp.id;
            self.select_space(sid, cx);
        } else {
            self.toggle_spaces_overview(cx);
        }
    }

    pub fn completed_agent_space_count(&self) -> usize {
        self.spaces
            .iter()
            .filter(|s| s.kind.is_completed_agent())
            .count()
    }

    pub fn cleanup_completed_agent_spaces(&mut self, cx: &mut Context<Self>) {
        let completed_ids: Vec<Uuid> = self
            .spaces
            .iter()
            .filter(|s| s.kind.is_completed_agent())
            .map(|s| s.id)
            .collect();
        for sid in completed_ids {
            self.close_space(sid, cx);
        }
        cx.notify();
    }

    pub fn create_user_space(
        &mut self,
        name: String,
        color_hex: String,
        bound_group: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let trimmed = name.trim();
        let final_name = if trimmed.is_empty() {
            format!("工作区 {}", self.spaces.len() + 1)
        } else {
            trimmed.to_string()
        };
        let space = Space::new_user(final_name, color_hex, bound_group);
        let id = space.id;
        self.spaces.push(space);
        self.persist_space_state(None);
        self.select_space(id, cx);
    }

    /// Find or create an isolated ego-lite AI Agent Space (e.g., `Claude Space`) without stealing focus!
    pub fn ensure_agent_space(&mut self, client_name: &str) -> Uuid {
        let key = client_name.trim();
        let norm = if key.is_empty() { "AI Agent" } else { key };
        if let Some(existing) = self.spaces.iter().find(|s| match &s.kind {
            SpaceKind::Agent { client_name: c, .. } => c.eq_ignore_ascii_case(norm),
            SpaceKind::User => false,
        }) {
            return existing.id;
        }
        let space = Space::new_agent(norm);
        let id = space.id;
        self.spaces.push(space);
        id
    }

    pub fn toggle_takeover_agent_space(&mut self, space_id: Uuid, cx: &mut Context<Self>) {
        if let Some(space) = self.spaces.iter_mut().find(|s| s.id == space_id)
            && let SpaceKind::Agent { taken_over, .. } = &mut space.kind
        {
            *taken_over = !*taken_over;
        }
        cx.notify();
    }

    pub fn abort_agent_space_tasks(&mut self, space_id: Uuid, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if tab.space_id == space_id {
                for pane in &tab.panes {
                    let _ = pane.session.send_interrupt();
                }
            }
        }
        if let Some(space) = self.spaces.iter_mut().find(|s| s.id == space_id)
            && let SpaceKind::Agent {
                busy, active_task, ..
            } = &mut space.kind
        {
            *busy = false;
            *active_task = None;
        }
        cx.notify();
    }

    pub fn close_space(&mut self, space_id: Uuid, cx: &mut Context<Self>) {
        if self.spaces.len() <= 1 {
            return;
        }
        self.remember_front_window();
        let in_front = self.active_space_id();
        // Close all sessions in this space
        let (closed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.tabs)
            .into_iter()
            .partition(|tab| tab.space_id == space_id);
        self.tabs = kept;
        for pane in closed.into_iter().flat_map(|tab| tab.panes) {
            pane.session.close();
        }
        self.spaces.retain(|s| s.id != space_id);
        // Closing another workspace leaves the one that is open where it is.
        self.active_space = self
            .spaces
            .iter()
            .position(|space| space.id == in_front)
            .unwrap_or(self.active_space.min(self.spaces.len() - 1));
        self.space_switcher.selected = self
            .space_switcher
            .selected
            .min(self.spaces.len().saturating_sub(1));
        self.space_zooms.clear();
        self.overview_from = WorkspacePage::Terminal;
        self.active_tab = self.active_tab.min(self.tabs.len().saturating_sub(1));
        self.bring_up_last_window(cx);
        self.sync_session_registry();
        self.persist_space_state(None);
        cx.notify();
    }

    /// A workspace that was made for an AI goes again if nothing could be opened in it.
    pub(crate) fn discard_unused_agent_space(&mut self, space_id: Uuid, cx: &mut Context<Self>) {
        let is_in_use =
            self.active_space_id() == space_id || !self.tab_indices_in_space(space_id).is_empty();
        let is_of_agent = |space: &Space| space.id == space_id && space.kind.is_agent();
        if !is_in_use && self.spaces.iter().any(is_of_agent) {
            self.close_space(space_id, cx);
        }
    }

    /// Open every host in an SSH group into the current workspace!
    pub fn open_host_group_in_space(&mut self, group_name: &str, cx: &mut Context<Self>) {
        let hosts = self.host_store.read().hosts_in_group(group_name);
        if hosts.is_empty() {
            return;
        }
        self.page = WorkspacePage::Terminal;
        for host in hosts {
            self.start_ssh_connect(host, None, cx);
        }
    }

    // -------------------------------------------------------------------------
    // Split Panes (`⌘D` / `⌘⇧D`) & Broadcast Input (`⌘⇧I`)
    // -------------------------------------------------------------------------

    pub fn split_active_tab(&mut self, layout: SplitLayout, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        if tab.panes.len() >= 4 {
            self.show_toast("一个窗口最多分 4 屏", cx);
            return;
        }
        let tab_id = tab.tab_id;
        let maybe_ssh = tab.ssh_profile.clone();

        if let Some(profile) = maybe_ssh {
            // Spawn a parallel SSH pane for the same host (or user can switch later)
            let endpoint = format!("{}@{}:{}", profile.user, profile.host, profile.port);
            let connect_id = self.begin_connecting(
                profile.name.clone(),
                endpoint,
                "正在分屏建立 SSH 连接…".into(),
                cx,
            );
            let store_arc = Arc::clone(&self.host_store);
            let store_snapshot = store_arc.read().clone();
            let ui_tx = self.ui_tx.clone();
            let rt_handle = self.rt.clone();
            let profile_clone = profile.clone();
            let agent_socket = self.effective_agent_socket_opt();
            let forward_agent = profile.forward_agent || self.settings.ssh_forward_agent_default;
            let asker = self.login_asker().for_passwords_too();
            let task = self.rt.spawn(async move {
                let opts = SshConnectOptions {
                    profile: profile_clone.clone(),
                    password: None,
                    totp_secret: None,
                    passphrase: None,
                    cols: 80,
                    rows: 28,
                    trust_on_first_use: true,
                    agent_socket,
                    forward_agent,
                    asker: Some(asker),
                    start_in: None,
                };
                let store_for_hosts = Arc::clone(&store_arc);
                match TerminalSession::connect_ssh(
                    opts,
                    &store_snapshot,
                    move || store_for_hosts.read().completion_pairs(),
                    &rt_handle,
                )
                .await
                {
                    Ok(session) => {
                        let _ = ui_tx.send(UiEvent::SplitPaneConnected {
                            connect_id,
                            tab_id,
                            layout,
                            profile: profile_clone,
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
        } else {
            let store = Arc::clone(&self.host_store);
            let cwd = tab.session.cwd();
            let preferred_shell = (!self.settings.default_shell.trim().is_empty())
                .then(|| self.settings.default_shell.clone());
            if let Ok(session) = TerminalSession::spawn_local_with_shell(
                80,
                28,
                Some(PathBuf::from(cwd)),
                preferred_shell,
                move || store.read().completion_pairs(),
                &self.rt,
            ) {
                self.attach_pane_to_tab(tab_id, layout, session, None, false, cx);
            }
        }
    }

    pub fn attach_pane_to_tab(
        &mut self,
        tab_id: Uuid,
        layout: SplitLayout,
        session: Arc<TerminalSession>,
        ssh_profile: Option<SshHostProfile>,
        is_production: bool,
        cx: &mut Context<Self>,
    ) {
        self.subscribe_session_notices(&session);
        if self.settings.default_classic_mode {
            session.set_force_classic(true);
        }
        let mut pane = TerminalPane::new(
            Arc::clone(&session),
            self.vim_mode_global,
            ssh_profile,
            is_production,
        );
        pane.sftp_follow_cwd = self.settings.sftp_follow_cwd;
        pane.history_items = self.history.recent_commands(Some(&session.host_key()), 200);

        if let Some(tab) = self.tabs.iter_mut().find(|t| t.tab_id == tab_id) {
            tab.split_layout = layout;
            tab.panes.push(pane);
            tab.active_pane = tab.panes.len() - 1;
            tab.split_ratios = vec![1.0 / tab.panes.len() as f32; tab.panes.len()];
        }
        self.sync_session_registry();
        cx.notify();
    }

    pub fn focus_pane(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut()
            && pane_idx < tab.panes.len()
        {
            tab.active_pane = pane_idx;
            cx.notify();
        }
    }

    pub fn cycle_pane(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut()
            && tab.panes.len() > 1
        {
            let n = tab.panes.len();
            tab.active_pane = if forward {
                (tab.active_pane + 1) % n
            } else {
                (tab.active_pane + n - 1) % n
            };
            cx.notify();
        }
    }

    pub fn close_pane(&mut self, pane_idx: usize, cx: &mut Context<Self>) {
        let should_close_tab = self
            .tabs
            .get(self.active_tab)
            .is_some_and(|t| t.panes.len() <= 1);
        if should_close_tab {
            self.close_tab(self.active_tab, cx);
            return;
        }
        if let Some(tab) = self.active_tab_mut()
            && pane_idx < tab.panes.len()
        {
            let removed = tab.panes.remove(pane_idx);
            removed.session.close();
            if tab.active_pane >= tab.panes.len() {
                tab.active_pane = tab.panes.len() - 1;
            }
            if tab.panes.len() == 1 {
                tab.split_layout = SplitLayout::Single;
            }
            tab.split_ratios = vec![1.0 / tab.panes.len() as f32; tab.panes.len()];
        }
        self.sync_session_registry();
        cx.notify();
    }

    // -------------------------------------------------------------------------
    // Production Safety Guard & Command Execution
    // -------------------------------------------------------------------------

    pub fn submit_active_editor_guarded(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let cmd = tab.editor.text().trim().to_string();
        tab.completion.close();
        tab.history_idx = None;
        tab.history_draft.clear();

        if cmd.is_empty() {
            return;
        }

        let host = tab.session.title_label();
        let host_group = tab.ssh_profile.as_ref().map(|p| p.group.clone());

        let sessions = self.input_targets();
        let production = self.names_of(&sessions, |pane| pane.is_production);
        if self.settings.prod_safety_guard && !production.is_empty() {
            let assessment = classify_command(&cmd);
            // Several hosts at once leave no room for noticing a mistake on the first one.
            let needs_consent = assessment.risk == CommandRisk::HighRisk
                || (sessions.len() > 1 && assessment.risk != CommandRisk::SafeReadOnly);
            if needs_consent {
                self.ime_marked_text = None;
                self.modal = ActiveModal::DangerConfirm(Box::new(DangerConfirmState {
                    gate: ConsentGate::expected(),
                    hosts: match (sessions.len(), host_group) {
                        (1, Some(group)) => format!("{host} · {group}"),
                        _ => production.join("、"),
                    },
                    sessions,
                    command: cmd,
                    assessment,
                }));
                cx.notify();
                return;
            }
        }

        self.execute_submitted_command(&cmd, &sessions, cx);
    }

    /// Runs what the dialog was about on the host that it named, and shows it there.
    pub fn run_confirmed_command(&mut self, dc: &DangerConfirmState, cx: &mut Context<Self>) {
        self.modal = ActiveModal::None;
        let is_target = |t: &TerminalTab| t.panes.iter().any(|p| dc.sessions.contains(&p.id));
        let is_in_front =
            self.page == WorkspacePage::Terminal && self.active_tab().is_some_and(is_target);
        if !is_in_front && let Some(tab) = self.tabs.iter().position(is_target) {
            self.select_tab_slot(TabSlot::Terminal(tab), cx);
        }
        self.execute_submitted_command(&dc.command, &dc.sessions, cx);
    }

    /// Runs something in the active session that was not typed there. A program that is running there
    /// would take it for its own input.
    pub fn run_here(&mut self, command: &str, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.active_tab_mut() else {
            return false;
        };
        if let Some(reason) = tab.why_not() {
            self.show_toast(reason, cx);
            return false;
        }
        let is_free = !tab.is_occupied();
        if is_free {
            tab.run(command);
            let id = tab.id;
            self.settle_after(GIVEN_UP_AFTER, id, cx);
        } else {
            self.show_toast("这里还有命令在运行，等它结束再试", cx);
        }
        is_free
    }

    /// Puts a command into the input line of the active session, for one to look at it.
    pub fn put_into_input(&mut self, command: String, cx: &mut Context<Self>) {
        self.leave_side_inputs(cx);
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        tab.editor.set_text(command);
        if tab.is_occupied() {
            self.show_toast(IN_INPUT_FOR_LATER, cx);
        }
        cx.notify();
    }

    fn execute_submitted_command(&mut self, cmd: &str, sessions: &[Uuid], cx: &mut Context<Self>) {
        let is_group = sessions.len() > 1;
        let only = sessions.first().and_then(|id| self.pane_by_session_id(*id));
        if !is_group && only.is_some_and(TerminalPane::is_occupied) {
            // It was sent by a button. The input has it, and is back when the program is done.
            self.show_toast(IN_INPUT_FOR_LATER, cx);
            return;
        }
        let only = only.filter(|_| !is_group && cmd != "clear");
        if let Some(reason) = only.and_then(TerminalPane::why_not) {
            // It stays in the input.
            self.show_toast(reason, cx);
            return;
        }
        // Intercept standalone `ssh user@host` typed in a local terminal and open it natively
        // through Tact's multiplexed SSH engine — one login powers Shell + Blocks + SFTP + remote
        // path completion + telemetry HUD with zero second SFTP password prompt!
        if !is_group
            && let Some(pane) = only
            && !pane.session.is_ssh()
            && let Some(parsed) = term_core::parse_native_ssh_command(cmd)
        {
            let target_id = pane.id;
            let cwd = pane.session.cwd();
            let profile = self.profile_at(&parsed);
            if let Some(pane) = self.pane_by_session_id_mut(target_id) {
                pane.editor.clear();
                let trimmed = cmd.trim().to_string();
                pane.history_items.retain(|h| h != &trimmed);
                pane.history_items.insert(0, trimmed);
                if pane.history_items.len() > 200 {
                    pane.history_items.truncate(200);
                }
            }
            let hist = Arc::clone(&self.history);
            let cmd_bg = cmd.to_string();
            self.rt.spawn_blocking(move || {
                let _ = hist.record(&cmd_bg, &cwd, "local", 0);
            });
            // If this local tab was a blank start tab, seamlessly replace it on connect.
            self.start_window = self
                .tabs
                .iter()
                .find(|tab| tab.panes.len() == 1 && tab.panes[0].id == target_id)
                .filter(|tab| self.has_start_page(tab))
                .map(|tab| (profile.id.clone(), tab.tab_id));
            self.files_wanted_for = None;
            self.start_ssh_connect(profile, None, cx);
            return;
        }
        let left_out = match is_group {
            true => self.names_of(sessions, |pane| !pane.takes_commands()),
            false => Vec::new(),
        };
        let mut gone = false;
        let mut is_sent = false;
        for id in sessions {
            let Some(pane) = self.pane_by_session_id_mut(*id) else {
                gone = true;
                continue;
            };
            if is_group && !pane.takes_commands() {
                continue;
            }
            is_sent = true;
            if cmd == "clear" {
                pane.session.clear_blocks();
            } else {
                pane.run(cmd);
                self.settle_after(GIVEN_UP_AFTER, *id, cx);
            }
        }
        for id in sessions.iter().filter(|_| is_sent) {
            // The other sessions can have a command of their own waiting that is not finished.
            if let Some(pane) = self.pane_by_session_id_mut(*id)
                && (!is_group || pane.editor.text().trim() == cmd)
            {
                pane.editor.clear();
            }
        }
        if is_group && is_sent {
            self.sent_to_group(cmd);
        }
        if gone {
            self.show_toast("原来的窗口已经关闭，命令没有执行", cx);
        } else if !left_out.is_empty() {
            let left_out = left_out.join("、");
            self.show_toast(format!("{left_out} 没有就绪，命令没有发过去"), cx);
        }
        cx.notify();
    }

    // -------------------------------------------------------------------------
    // SSH Telemetry Polling, Auto-Reconnect, Markdown Export & Port Forwarding
    // -------------------------------------------------------------------------

    pub fn trigger_telemetry_poll(&mut self) {
        let Some(details) = self.samples_wanted() else {
            return;
        };
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        for pane in &tab.panes {
            let may_measure = pane.has_remote_host() && pane.access() == Access::Free;
            if !may_measure || pane.disconnected_msg.is_some() {
                continue;
            }
            let session_id = pane.id;
            let session = Arc::clone(&pane.session);
            let mut delta = pane.cpu_delta;
            let ui_tx = self.ui_tx.clone();
            self.rt.spawn(async move {
                let measured = session.sample_remote_metrics(&mut delta, details).await;
                if let Some(metrics) = measured {
                    let _ = ui_tx.send(UiEvent::TelemetryUpdated {
                        session_id,
                        metrics,
                        cpu_delta: delta,
                        has_details: details,
                    });
                }
            });
        }
    }

    pub fn run_remote_top_command(&mut self, cx: &mut Context<Self>) {
        if self.run_here("command -v htop >/dev/null 2>&1 && htop || top", cx) {
            self.monitor_open = false;
        }
        cx.notify();
    }

    /// Looks again at the branch and the like. Where every command is recorded, that has to wait until
    /// the user wants to see it. The shell itself tells the branch there.
    pub fn poll_prompt_context_of(&self, session_id: Uuid) {
        let pane = self.pane_by_session_id(session_id);
        if pane.is_some_and(|pane| !pane.session.is_recorded()) {
            self.look_up_prompt_context(session_id);
        }
    }

    pub fn look_up_prompt_context(&self, session_id: Uuid) {
        let Some(pane) = self.pane_by_session_id(session_id) else {
            return;
        };
        if pane.disconnected_msg.is_some() {
            return;
        }
        let session = Arc::clone(&pane.session);
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            if let Some(context) = session.probe_prompt_context().await {
                let _ = ui_tx.send(UiEvent::PromptContextUpdated {
                    session_id,
                    context,
                });
            }
        });
    }

    // -------------------------------------------------------------------------
    // RDP Remote Desktop Connections (Direct / JumpServer .rdp / SSH Bastion Tunnel)
    // -------------------------------------------------------------------------

    pub fn start_rdp_connect(
        &mut self,
        profile: SshHostProfile,
        jump_password: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let endpoint = format!("{}:{}", profile.host, profile.port);
        let detail = if profile.proxy_jump.is_some() {
            "正在经由跳板机建立 RDP 隧道…".to_string()
        } else {
            "正在打开 RDP 远程桌面…".to_string()
        };
        let connect_id = self.begin_connecting(profile.name.clone(), endpoint, detail, cx);
        self.modal = ActiveModal::None;
        cx.notify();

        let store_snapshot = self.host_store.read().clone();
        let ui_tx = self.ui_tx.clone();
        let profile_clone = profile.clone();
        let asker = self.login_asker();
        let task = self.rt.spawn(async move {
            match term_ssh::ActiveRdpSession::launch(
                profile_clone.clone(),
                &store_snapshot,
                jump_password,
                Some(asker),
            )
            .await
            {
                Ok(session) => {
                    let _ = ui_tx.send(UiEvent::RdpConnected {
                        connect_id,
                        session,
                    });
                }
                Err(error) => {
                    let _ = ui_tx.send(UiEvent::RdpConnectFailed {
                        connect_id,
                        profile: profile_clone,
                        error,
                    });
                }
            }
        });
        self.attach_connecting_abort(connect_id, task.abort_handle());
    }

    pub fn reopen_rdp_session(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let outcome = self
            .rdp_sessions
            .iter()
            .find(|s| s.id == id)
            .map(|sess| (sess.profile.name.clone(), sess.reopen_window()));
        if let Some((name, res)) = outcome {
            match res {
                Ok(()) => self.show_toast(format!("已重新打开 {name}"), cx),
                Err(err) => {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.status_banner = Some((format!("重新打开失败：{err}"), true));
                    }
                }
            }
            cx.notify();
        }
    }

    pub fn copy_rdp_password(&mut self, profile_id: &str, cx: &mut Context<Self>) {
        if term_ssh::vault_status() == term_ssh::VaultStatus::Locked {
            self.open_vault_modal(
                crate::modals::VaultModalKind::Unlock {
                    pending_connect: None,
                    hint: Some("解锁以后才能复制保存过的密码。".into()),
                },
                cx,
            );
            return;
        }
        if let Some(pw) = term_ssh::load_secret(profile_id) {
            self.copy_text(pw, "已复制密码", cx);
        } else if let Some(tab) = self.active_tab_mut() {
            tab.status_banner = Some(("这台主机没有保存密码".into(), false));
            cx.notify();
        }
    }

    pub fn close_rdp_session(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(pos) = self.rdp_sessions.iter().position(|s| s.id == id) {
            let mut removed = self.rdp_sessions.remove(pos);
            let name = removed.profile.name.clone();
            removed.close();
            self.show_toast(format!("已断开 {name}"), cx);
        }
    }

    pub fn export_active_blocks_markdown(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let blocks = tab.session.blocks_snapshot();
        if blocks.is_empty() {
            self.show_toast("还没有可以导出的命令", cx);
            return;
        }
        let title = tab.session.title_label();
        let host = tab.session.host_key();
        let markdown = export_blocks_markdown(&title, &host, &blocks);
        let safe_name = title
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>();
        let suggested = format!(
            "report_{}_{}.md",
            safe_name,
            chrono::Local::now().format("%Y%m%d_%H%M")
        );
        let default_dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(dest))) = rx.await {
                let res = std::fs::write(&dest, markdown);
                let _ = this.update(cx, |view, cx| {
                    if let Some(t) = view.active_tab_mut() {
                        match res {
                            Ok(()) => {
                                t.status_banner =
                                    Some((format!("已导出到 {}", dest.display()), false));
                            }
                            Err(err) => {
                                t.status_banner = Some((format!("导出失败：{err}"), true));
                            }
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn toggle_tunnel_rule(
        &mut self,
        session_id: Uuid,
        rule: PortForwardRule,
        currently_running: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_by_session_id(session_id) else {
            return;
        };
        let Some(tunnels) = pane.session.tunnels() else {
            return;
        };
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            if currently_running {
                tunnels.stop_rule(&rule.id).await;
                let _ = ui_tx.send(UiEvent::SftpMessage {
                    tab_id: session_id,
                    msg: format!("已停止端口转发：{}", rule.name),
                    is_error: false,
                });
            } else {
                match tunnels.start_rule(rule.clone()).await {
                    Ok(()) => {
                        let _ = ui_tx.send(UiEvent::SftpMessage {
                            tab_id: session_id,
                            msg: format!("已启动端口转发：{} ({})", rule.name, rule.summary()),
                            is_error: false,
                        });
                    }
                    Err(err) => {
                        let _ = ui_tx.send(UiEvent::SftpMessage {
                            tab_id: session_id,
                            msg: format!("端口转发失败：{err}"),
                            is_error: true,
                        });
                    }
                }
            }
        });
        cx.notify();
    }

    pub fn add_and_start_draft_tunnel(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let session_id = tab.id;
        let draft = tab.tunnel_draft.clone();
        let Ok(bind_port) = draft.bind_port.trim().parse::<u16>() else {
            tab.status_banner = Some(("端口要在 1 到 65535 之间".into(), true));
            cx.notify();
            return;
        };
        let target_port = if draft.kind == term_ssh::ForwardKind::DynamicSocks5 {
            0
        } else {
            match draft.target_port.trim().parse::<u16>() {
                Ok(p) => p,
                Err(_) => {
                    tab.status_banner = Some(("目标端口要在 1 到 65535 之间".into(), true));
                    cx.notify();
                    return;
                }
            }
        };
        let target_host = if draft.target_host.trim().is_empty() {
            "127.0.0.1".to_string()
        } else {
            draft.target_host.trim().to_string()
        };
        let name = if draft.name.trim().is_empty() {
            format!("{} :{}", draft.kind.flag(), bind_port)
        } else {
            draft.name.trim().to_string()
        };
        let rule = PortForwardRule {
            id: Uuid::new_v4().to_string(),
            name,
            kind: draft.kind,
            bind_host: "127.0.0.1".into(),
            bind_port,
            target_host,
            target_port,
            auto_start: false,
            keep_alive: false,
        };
        tab.tunnel_draft.open = false;
        self.toggle_tunnel_rule(session_id, rule, false, cx);
    }

    pub fn remove_tunnel_rule(
        &mut self,
        session_id: Uuid,
        rule_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_by_session_id(session_id) else {
            return;
        };
        let Some(tunnels) = pane.session.tunnels() else {
            return;
        };
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            tunnels.remove_rule(&rule_id).await;
            let _ = ui_tx.send(UiEvent::McpCommand(McpUiCommand::NotifyRefresh));
        });
        cx.notify();
    }

    // -------------------------------------------------------------------------
    // SSH Group Management
    // -------------------------------------------------------------------------

    pub fn ssh_manager_create_group(&mut self, cx: &mut Context<Self>) {
        let leaf = self.ssh_manager.new_group_name.trim().to_string();
        if leaf.is_empty() {
            self.show_toast("请输入分组名称", cx);
            return;
        }
        let full_name = if let Some(parent) = self
            .ssh_manager
            .new_group_parent
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            term_ssh::normalize_group_path(&format!("{parent}/{leaf}"))
        } else {
            term_ssh::normalize_group_path(&leaf)
        };
        let group = SshHostGroup::new(
            full_name.clone(),
            self.ssh_manager.new_group_color.clone(),
            self.ssh_manager.new_group_is_prod,
        );
        let saved = self.host_store.write().upsert_group(group);
        match saved {
            Ok(()) => {
                // Expand ancestors so the newly created subgroup is immediately visible.
                self.ssh_manager.unfold_ancestors(&full_name);
                if self.page == crate::modals::WorkspacePage::SshManager {
                    self.ssh_manager.scope = crate::modals::HostScope::Group(full_name.clone());
                }
                self.ssh_manager.new_group_open = false;
                self.ssh_manager.new_group_parent = None;
                self.ssh_manager.new_group_name.clear();
                self.ssh_manager.new_group_is_prod = false;
                let path = full_name.replace('/', " / ");
                self.show_toast(format!("已创建分组「{path}」"), cx);
            }
            Err(err) => self.show_toast(format!("创建分组失败：{err}"), cx),
        }
        cx.notify();
    }

    /// Opens the form for a new group in another one.
    pub(crate) fn new_group_below(&mut self, name: &str, cx: &mut Context<Self>) {
        let parent = self.host_store.read().group_by_name(name).cloned();
        let Some(parent) = parent else {
            return;
        };
        let state = &mut self.ssh_manager;
        state.new_group_open = true;
        state.new_group_parent = Some(parent.name);
        state.new_group_color = parent.color_hex;
        state.new_group_is_prod = parent.is_production;
        state.new_group_name.clear();
        state.search_focused = false;
        state.group_filter_focused = false;
        state.tools_menu_open = false;
        cx.notify();
    }

    /// Ask the shell in the active pane to switch to blocks, and explain it if it does not.
    pub fn request_blocks(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let session = Arc::clone(&tab.session);
        if session.is_in_menu() {
            // It would look for a host of that name.
            self.show_toast("先在菜单里选好资产", cx);
            return;
        }
        let is_remote = session.is_ssh();
        let was_running = session.running_block_id();
        if session.send_warpify_hook().is_err() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            // Entering a nested shell ends the block it was started from.
            let entered = session.is_hooked()
                && (was_running.is_none() || session.running_block_id() != was_running);
            if !entered {
                let msg = if cfg!(windows) && !is_remote {
                    "当前 shell 分不了命令块，本机请用 PowerShell 或 Git Bash"
                } else {
                    "这个 shell 分不了命令块，要用 bash 或 zsh"
                };
                let _ = this.update(cx, |view, cx| {
                    view.show_toast(msg, cx);
                });
            }
        })
        .detach();
    }

    // -------------------------------------------------------------------------
    // Ops Workflows / Snippets (`⌘⇧P`)
    // -------------------------------------------------------------------------

    pub fn open_snippets_modal(&mut self, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.tools_menu_open = false;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::Snippets(Box::new(SnippetsModalState::new()));
        cx.notify();
    }

    pub fn apply_selected_snippet(&mut self, execute: bool, cx: &mut Context<Self>) {
        let rendered = if let ActiveModal::Snippets(st) = &self.modal {
            let list = self.snippet_store.read().search(&st.query);
            list.get(st.selected).map(|s| s.render(&st.param_values))
        } else {
            None
        };
        let Some(cmd) = rendered else {
            return;
        };
        self.modal = ActiveModal::None;
        self.ime_marked_text = None;
        if execute {
            if let Some(tab) = self.active_tab_mut() {
                tab.editor.set_text(cmd);
            }
            self.submit_active_editor_guarded(cx);
        } else {
            self.put_into_input(cmd, cx);
            self.update_autosuggestion_and_completions(cx);
        }
    }

    pub fn save_new_snippet_from_modal(&mut self, cx: &mut Context<Self>) {
        let maybe_snip = if let ActiveModal::Snippets(st) = &mut self.modal {
            if st.new_name.trim().is_empty() || st.new_command.trim().is_empty() {
                return;
            }
            let snip = CommandSnippet {
                id: Uuid::new_v4().to_string(),
                name: st.new_name.trim().to_string(),
                category: if st.new_category.trim().is_empty() {
                    "自定义".into()
                } else {
                    st.new_category.trim().to_string()
                },
                command: st.new_command.trim().to_string(),
                description: st.new_desc.trim().to_string(),
                tags: Vec::new(),
            };
            st.creating = false;
            st.new_name.clear();
            st.new_command.clear();
            st.new_desc.clear();
            st.selected = 0;
            Some(snip)
        } else {
            None
        };
        if let Some(snip) = maybe_snip {
            self.snippet_store.write().add_or_update(snip);
            cx.notify();
        }
    }

    // -------------------------------------------------------------------------
    // Embedded Built-in MCP Server & Live AI Space Orchestration
    // -------------------------------------------------------------------------

    pub fn set_mcp_policy(&mut self, policy: McpSecurityPolicy, cx: &mut Context<Self>) {
        self.update_settings(|s| s.mcp.policy = policy, cx);
        *self.mcp_config.write() = self.settings.mcp.clone();
    }

    pub fn sync_mcp_server(&mut self, cx: &mut Context<Self>) {
        *self.mcp_config.write() = self.settings.mcp.clone();
        let prev_handle = self.mcp_server.take();
        self.mcp_server_error = None;
        if !self.settings.mcp.enabled {
            if let Some(mut handle) = prev_handle {
                handle.stop();
            }
            cx.notify();
            return;
        }
        let cfg = Arc::clone(&self.mcp_config);
        let bridge = Arc::clone(&self.mcp_bridge);
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            // Wait for the previous TcpListener to drop before re-binding the same port (zero EADDRINUSE race!)
            if let Some(handle) = prev_handle {
                handle.stop_and_wait().await;
            }
            match start_http_server(cfg, bridge).await {
                Ok(handle) => {
                    let _ = ui_tx.send(UiEvent::McpServerReady(Ok(handle)));
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::McpServerReady(Err(err.to_string())));
                }
            }
        });
        cx.notify();
    }

    pub fn sync_session_registry(&self) {
        let mut list = Vec::new();
        for tab in &self.tabs {
            let space = self.spaces.iter().find(|s| s.id == tab.space_id);
            let space_name = space
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "默认工作区".into());
            let is_agent = space.is_some_and(|s| s.kind.is_agent());
            for pane in &tab.panes {
                let (host_name, group_name) = if let Some(prof) = &pane.ssh_profile {
                    (prof.name.clone(), prof.group.clone())
                } else {
                    (pane.session.host_key(), "本地终端".into())
                };
                list.push(SessionRegistryEntry {
                    session_id: pane.id,
                    space_name: space_name.clone(),
                    agent_space: is_agent.then_some(tab.space_id),
                    host_name,
                    group_name,
                    is_production: pane.is_production,
                    session: Arc::clone(&pane.session),
                });
            }
        }
        *self.mcp_bridge.sessions.write() = list;
    }

    pub fn handle_mcp_command(&mut self, cmd: McpUiCommand, cx: &mut Context<Self>) {
        match cmd {
            McpUiCommand::ListWorkspaces { reply } => {
                let items: Vec<_> = self
                    .spaces
                    .iter()
                    .map(|sp| {
                        let tab_count = self.tab_indices_in_space(sp.id).len();
                        let (kind, busy, taken_over, active_task) = match &sp.kind {
                            SpaceKind::User => ("user", false, false, None),
                            SpaceKind::Agent {
                                busy,
                                taken_over,
                                active_task,
                                ..
                            } => ("agent", *busy, *taken_over, active_task.clone()),
                        };
                        json!({
                            "id": sp.id.to_string(),
                            "name": sp.name,
                            "kind": kind,
                            "bound_group": sp.bound_group,
                            "tab_count": tab_count,
                            "busy": busy,
                            "taken_over": taken_over,
                            "active_task": active_task,
                        })
                    })
                    .collect();
                let _ = reply.send(json!({ "workspaces": items }));
            }
            McpUiCommand::ConnectHost {
                host_ref,
                agent_name,
                reply,
            } => {
                let profile_opt = self.host_store.read().find_by_name_or_id(&host_ref);
                let Some(profile) = profile_opt else {
                    let _ = reply.send(Err(anyhow::anyhow!(
                        "未找到 SSH 主机「{host_ref}」（请先调用 list_hosts 查看可用名称）"
                    )));
                    return;
                };
                if profile.protocol == term_ssh::HostProtocol::Rdp {
                    let _ = reply.send(Err(anyhow::anyhow!(
                        "主机「{}」为 RDP 远程桌面协议，暂不支持通过 SSH MCP 会话连接",
                        profile.name
                    )));
                    return;
                }
                if profile.auth == term_ssh::SshAuthMethod::Password
                    && term_ssh::vault_status() == term_ssh::VaultStatus::Locked
                {
                    let _ = reply.send(Err(anyhow::anyhow!(
                        "本地加密保险库已锁定，无法读取「{}」的登录密码；请先在 Tact 中解锁保险库后重试",
                        profile.name
                    )));
                    return;
                }
                let space_id = self.ensure_agent_space(&agent_name);
                if let Some(sp) = self.spaces.iter_mut().find(|s| s.id == space_id)
                    && let SpaceKind::Agent {
                        busy, active_task, ..
                    } = &mut sp.kind
                {
                    *busy = true;
                    *active_task = Some(format!("正在连接 {}…", profile.name));
                }
                cx.notify();

                let store_arc = Arc::clone(&self.host_store);
                let store_snapshot = self.host_store.read().clone();
                let ui_tx = self.ui_tx.clone();
                let rt_handle = self.rt.clone();
                let profile_clone = profile.clone();
                let agent_clone = agent_name.clone();
                let agent_socket = self.effective_agent_socket_opt();
                let forward_agent =
                    profile.forward_agent || self.settings.ssh_forward_agent_default;
                self.rt.spawn(async move {
                    let opts = SshConnectOptions {
                        profile: profile_clone.clone(),
                        password: None,
                        totp_secret: None,
                        passphrase: None,
                        cols: 120,
                        rows: 34,
                        trust_on_first_use: true,
                        agent_socket,
                        forward_agent,
                        asker: None,
                        start_in: None,
                    };
                    let store_for_hosts = Arc::clone(&store_arc);
                    let res = TerminalSession::connect_ssh(
                        opts,
                        &store_snapshot,
                        move || store_for_hosts.read().completion_pairs(),
                        &rt_handle,
                    )
                    .await;
                    let _ = ui_tx.send(UiEvent::McpSshConnected {
                        space_id,
                        agent_name: agent_clone,
                        profile: profile_clone,
                        result: res,
                        reply,
                    });
                });
            }
            McpUiCommand::CloseSession { session_id, reply } => {
                let mut closed = false;
                let mut tab_to_close = None;
                for (ti, tab) in self.tabs.iter_mut().enumerate() {
                    if let Some(pi) = tab.panes.iter().position(|p| p.id == session_id) {
                        if tab.panes.len() == 1 {
                            tab_to_close = Some(ti);
                        } else {
                            let p = tab.panes.remove(pi);
                            p.session.close();
                            if tab.active_pane >= tab.panes.len() {
                                tab.active_pane = tab.panes.len() - 1;
                            }
                        }
                        closed = true;
                        break;
                    }
                }
                if let Some(ti) = tab_to_close {
                    self.close_tab(ti, cx);
                } else {
                    self.sync_session_registry();
                    cx.notify();
                }
                let _ = reply.send(Ok(
                    json!({ "closed": closed, "session_id": session_id.to_string() }),
                ));
            }
            McpUiCommand::SetAgentActivity { space_id, task } => {
                if let Some(space) = self.spaces.iter_mut().find(|s| s.id == space_id)
                    && let SpaceKind::Agent {
                        busy,
                        completed,
                        active_task,
                        ..
                    } = &mut space.kind
                {
                    let is_running = task.is_some();
                    *completed = !is_running && (*busy || *completed);
                    *busy = is_running;
                    *active_task = task;
                }
                cx.notify();
            }
            McpUiCommand::RequestApproval { request, reply } => {
                self.pending_mcp_approvals.push_back((request, reply));
                self.show_next_dialog();
                cx.notify();
            }
            McpUiCommand::AuditRecorded | McpUiCommand::NotifyRefresh => {
                cx.notify();
            }
        }
    }

    pub fn resolve_mcp_approval(&mut self, approved: bool, cx: &mut Context<Self>) {
        if let ActiveModal::McpApproval(mut st) =
            std::mem::replace(&mut self.modal, ActiveModal::None)
            && let Some(tx) = st.reply.take()
        {
            let _ = tx.send(approved);
        }
        self.show_next_dialog();
        cx.notify();
    }

    /// Brings up a question that had to wait for another dialog to be closed. Returns whether
    /// anything has changed.
    pub fn show_next_dialog(&mut self) -> bool {
        // Nobody waits for the answer any more, so there is no point in giving one.
        let expired = |reply: &Option<oneshot::Sender<bool>>| {
            reply.as_ref().is_some_and(oneshot::Sender::is_closed)
        };
        let before = self.pending_mcp_approvals.len();
        self.pending_mcp_approvals
            .retain(|(_, reply)| !reply.is_closed());
        let mut changed = self.pending_mcp_approvals.len() != before;
        // The user has just asked for these.
        changed |= self.show_login_dialog();
        if let ActiveModal::McpApproval(st) = &self.modal
            && expired(&st.reply)
        {
            self.modal = ActiveModal::None;
            changed = true;
        }
        if !matches!(self.modal, ActiveModal::None) {
            return changed;
        }
        let next = self.next_for_dialog();
        if let Some((request, reply)) = next.and_then(|at| self.pending_mcp_approvals.remove(at)) {
            self.modal = ActiveModal::McpApproval(Box::new(McpApprovalModalState {
                request,
                reply: Some(reply),
                gate: ConsentGate::uninvited(),
            }));
        }
        if matches!(self.modal, ActiveModal::None)
            && let Some(mut upload) = self.pending_uploads.pop_front()
        {
            upload.gate = ConsentGate::uninvited();
            self.modal = ActiveModal::UploadConfirm(upload);
        }
        let shown = !matches!(self.modal, ActiveModal::None);
        if shown {
            self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
            self.ime_marked_text = None;
        }
        changed || shown
    }

    pub fn pane_by_session_id(&self, session_id: Uuid) -> Option<&TerminalPane> {
        self.tabs
            .iter()
            .find_map(|t| t.pane_by_session_id(session_id))
    }

    pub fn pane_by_session_id_mut(&mut self, session_id: Uuid) -> Option<&mut TerminalPane> {
        self.tabs
            .iter_mut()
            .find_map(|t| t.pane_by_session_id_mut(session_id))
    }

    // -------------------------------------------------------------------------
    // Interactive Prompt Folder Switcher (Local + Remote SSH)
    // -------------------------------------------------------------------------

    pub fn prompt_pick_local_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择目标目录".into()),
        });
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                if let Ok(Ok(Some(paths))) = rx.await
                    && let Some(picked) = paths.into_iter().next()
                {
                    let path_str = picked.display().to_string();
                    let _ = this.update(cx, |view, cx| {
                        view.switch_active_tab_dir(path_str, cx);
                    });
                }
            },
        )
        .detach();
    }

    // -------------------------------------------------------------------------
    // SSH Agent & Key Management
    // -------------------------------------------------------------------------

    pub fn effective_agent_socket_opt(&self) -> Option<String> {
        let s = self.settings.ssh_agent_socket.trim();
        (!s.is_empty()).then(|| s.to_string())
    }

    pub fn rescan_managed_ssh_keys(&mut self) {
        let extra_paths: Vec<String> = self
            .host_store
            .read()
            .all_hosts()
            .into_iter()
            .filter_map(|h| h.identity_file)
            .collect();
        let agent_fps: std::collections::HashSet<String> = self
            .ssh_agent_snapshot
            .keys
            .iter()
            .map(|k| k.fingerprint.clone())
            .collect();
        self.managed_ssh_keys = term_ssh::scan_ssh_keys(&extra_paths, &agent_fps);
    }

    pub fn refresh_ssh_agent_and_keys(&mut self, cx: &mut Context<Self>) {
        self.ssh_agent_loading = true;
        self.known_agent_sockets = term_ssh::detect_known_agent_sockets();
        self.rescan_managed_ssh_keys();
        let custom_sock = self.effective_agent_socket_opt();
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let snap = term_ssh::inspect_agent(custom_sock.as_deref()).await;
            let _ = ui_tx.send(UiEvent::SshAgentRefreshed(snap));
        });
        cx.notify();
    }

    pub fn apply_ssh_agent_socket(&mut self, sock: String, cx: &mut Context<Self>) {
        let cleaned = sock.trim().to_string();
        self.ssh_agent_socket_draft = cleaned.clone();
        self.update_settings(|s| s.ssh_agent_socket = cleaned, cx);
        self.keys_notice = Some(("已换用这个 Agent".into(), false));
        self.refresh_ssh_agent_and_keys(cx);
    }

    pub fn agent_load_key(
        &mut self,
        key_name: String,
        private_path: std::path::PathBuf,
        encrypted: bool,
        has_saved_passphrase: bool,
        cx: &mut Context<Self>,
    ) {
        if encrypted && !has_saved_passphrase {
            self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
            self.modal =
                ActiveModal::KeyAgentUnlock(Box::new(crate::modals::KeyAgentUnlockModalState {
                    key_name,
                    private_path,
                    passphrase: String::new(),
                    save_to_vault: true,
                    error: None,
                }));
            cx.notify();
            return;
        }
        self.spawn_agent_add_key(key_name, private_path, None);
        cx.notify();
    }

    pub fn submit_key_agent_unlock_modal(&mut self, cx: &mut Context<Self>) {
        let ActiveModal::KeyAgentUnlock(st) = &mut self.modal else {
            return;
        };
        if st.passphrase.is_empty() {
            st.error = Some("请输入私钥口令".into());
            cx.notify();
            return;
        }
        let key_name = st.key_name.clone();
        let private_path = st.private_path.clone();
        let passphrase = st.passphrase.clone();
        let save_to_vault = st.save_to_vault;
        if save_to_vault {
            let _ = term_ssh::store_key_passphrase(&private_path, &passphrase);
        }
        self.modal = ActiveModal::None;
        self.ime_marked_text = None;
        self.spawn_agent_add_key(key_name, private_path, Some(passphrase));
        cx.notify();
    }

    fn spawn_agent_add_key(
        &self,
        key_name: String,
        private_path: std::path::PathBuf,
        passphrase: Option<String>,
    ) {
        let custom_sock = self.effective_agent_socket_opt();
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let res = term_ssh::agent_add_key_path(
                custom_sock.as_deref(),
                &private_path,
                passphrase.as_deref(),
            )
            .await
            .map(|()| format!("已加载「{key_name}」"))
            .map_err(|e| e.to_string());
            let _ = ui_tx.send(UiEvent::SshAgentOpDone(res));
        });
    }

    pub fn agent_unload_key(&mut self, public_key_openssh: String, cx: &mut Context<Self>) {
        let custom_sock = self.effective_agent_socket_opt();
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let res =
                term_ssh::agent_remove_key_openssh(custom_sock.as_deref(), &public_key_openssh)
                    .await
                    .map(|()| "已从 SSH Agent 移除该密钥".to_string())
                    .map_err(|e| e.to_string());
            let _ = ui_tx.send(UiEvent::SshAgentOpDone(res));
        });
        cx.notify();
    }

    pub fn agent_clear_all_keys(&mut self, cx: &mut Context<Self>) {
        let custom_sock = self.effective_agent_socket_opt();
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let res = term_ssh::agent_remove_all(custom_sock.as_deref())
                .await
                .map(|()| "已清空 SSH Agent 中的全部密钥".to_string())
                .map_err(|e| e.to_string());
            let _ = ui_tx.send(UiEvent::SshAgentOpDone(res));
        });
        cx.notify();
    }

    pub fn open_generate_key_modal(&mut self, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal =
            ActiveModal::KeyCreate(Box::new(crate::modals::KeyCreateModalState::new_generate()));
        cx.notify();
    }

    pub fn open_import_key_pem_modal(&mut self, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::KeyCreate(Box::new(
            crate::modals::KeyCreateModalState::new_import_pem(),
        ));
        cx.notify();
    }

    pub fn prompt_import_key_file(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择要导入的 SSH 私钥文件".into()),
        });
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                if let Ok(Ok(Some(paths))) = rx.await
                    && let Some(src_path) = paths.into_iter().next()
                {
                    let _ = this.update(cx, |view, cx| {
                        let target_name = src_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(ToOwned::to_owned);
                        match term_ssh::import_ssh_key_from_file(
                            &src_path,
                            &term_ssh::ssh_keys_dir(),
                            target_name.as_deref(),
                            None,
                            true,
                        ) {
                            Ok(key) => {
                                view.keys_notice = Some((
                                    format!("已导入密钥「{}」({})", key.name, key.algorithm),
                                    false,
                                ));
                                view.refresh_ssh_agent_and_keys(cx);
                            }
                            Err(err) => {
                                if let Ok(raw) = std::fs::read_to_string(&src_path) {
                                    let mut st =
                                        crate::modals::KeyCreateModalState::new_import_pem();
                                    if let Some(n) = target_name {
                                        st.name = format!("{n}_imported");
                                    }
                                    st.pem_text = raw;
                                    st.focused = 2;
                                    st.error = Some(err.to_string());
                                    view.modal_anim_seq = view.modal_anim_seq.wrapping_add(1);
                                    view.modal = ActiveModal::KeyCreate(Box::new(st));
                                } else {
                                    view.keys_notice = Some((err.to_string(), true));
                                }
                                cx.notify();
                            }
                        }
                    });
                }
            },
        )
        .detach();
    }

    pub fn submit_key_create_modal(&mut self, cx: &mut Context<Self>) {
        let ActiveModal::KeyCreate(st) = &mut self.modal else {
            return;
        };
        let mode = st.mode;
        let name = st.name.trim().to_string();
        let algo = st.algorithm;
        let comment = st.comment.trim().to_string();
        let pem_text = st.pem_text.clone();
        let pass_opt = (!st.passphrase.is_empty()).then(|| st.passphrase.clone());
        let save_pp = st.save_passphrase;
        let load_agent = st.load_into_agent;

        let res = match mode {
            crate::modals::KeyModalMode::Generate => term_ssh::generate_ssh_key(
                &term_ssh::ssh_keys_dir(),
                &name,
                algo,
                &comment,
                pass_opt.as_deref(),
                save_pp,
            ),
            crate::modals::KeyModalMode::ImportPem => term_ssh::import_ssh_key_from_pem(
                &term_ssh::ssh_keys_dir(),
                &name,
                &pem_text,
                pass_opt.as_deref(),
                save_pp,
            ),
        };

        match res {
            Ok(key) => {
                self.modal = ActiveModal::None;
                self.ime_marked_text = None;
                let action_lbl = match mode {
                    crate::modals::KeyModalMode::Generate => "生成",
                    crate::modals::KeyModalMode::ImportPem => "导入",
                };
                self.keys_notice = Some((
                    format!("已{action_lbl}密钥「{}」({})", key.name, key.algorithm),
                    false,
                ));
                if load_agent {
                    self.spawn_agent_add_key(key.name.clone(), key.private_path.clone(), pass_opt);
                }
                self.refresh_ssh_agent_and_keys(cx);
            }
            Err(err) => {
                if let ActiveModal::KeyCreate(st) = &mut self.modal {
                    st.error = Some(err.to_string());
                }
                cx.notify();
            }
        }
    }

    pub fn delete_managed_ssh_key(
        &mut self,
        name: String,
        private_path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        match term_ssh::delete_ssh_key(&private_path, true) {
            Ok(()) => {
                self.keys_notice = Some((format!("已删除密钥「{name}」及其公钥文件"), false));
                self.refresh_ssh_agent_and_keys(cx);
            }
            Err(err) => {
                self.keys_notice = Some((err.to_string(), true));
                cx.notify();
            }
        }
    }

    pub fn open_deploy_key_modal(&mut self, key: &term_ssh::ManagedSshKey, cx: &mut Context<Self>) {
        if key.public_key_openssh.trim().is_empty() {
            self.keys_notice = Some(("这把私钥没有对应的公钥，装不了".into(), true));
            cx.notify();
            return;
        }
        self.ime_marked_text = None;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::KeyDeploy(Box::new(crate::modals::KeyDeployModalState {
            key_name: key.name.clone(),
            public_key_openssh: key.public_key_openssh.clone(),
            busy_host: None,
            error: None,
        }));
        cx.notify();
    }

    pub fn deploy_key_to_host(&mut self, profile: SshHostProfile, cx: &mut Context<Self>) {
        let public_key_openssh = match &mut self.modal {
            ActiveModal::KeyDeploy(st) => {
                st.busy_host = Some(profile.name.clone());
                st.error = None;
                st.public_key_openssh.clone()
            }
            _ => return,
        };
        let host_name = profile.name.clone();
        let agent_socket = self.effective_agent_socket_opt();
        let ui_tx = self.ui_tx.clone();
        let asker = self.login_asker().for_passwords_too();
        self.rt.spawn(async move {
            let opts = SshConnectOptions {
                profile,
                password: None,
                totp_secret: None,
                passphrase: None,
                cols: 80,
                rows: 24,
                trust_on_first_use: true,
                agent_socket,
                forward_agent: false,
                asker: Some(asker),
                start_in: None,
            };
            let store_snapshot = SshHostStore::load_default();
            let res =
                term_ssh::deploy_public_key_to_host(opts, &store_snapshot, &public_key_openssh)
                    .await
                    .map_err(|e| format!("{e:#}"));
            let _ = ui_tx.send(UiEvent::KeyDeployDone {
                host_name,
                result: res,
            });
        });
        cx.notify();
    }

    #[allow(dead_code)]
    fn _unused_approval_type(_: (&McpApprovalRequest, &oneshot::Sender<bool>)) {}
}
