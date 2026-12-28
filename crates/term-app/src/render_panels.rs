use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, FontWeight, Hsla, IntoElement, MouseButton,
    SharedString, Stateful, Window, WindowControlArea, div, ease_out_quint, prelude::*, px, rgb,
};
use term_core::ViewportMode;

use crate::icons::{Icons, app_logo, icon, icon_md, make_tooltip};
use crate::modals::{PageTabKind, SettingsCategory, WorkspacePage};
use crate::settings::MonitorPlace;
use crate::shortcuts::ShortcutAction;
use crate::side_panels::SidePanel;
use crate::tab::SplitLayout;
use crate::text_field::Field;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

#[derive(Clone, Debug)]
pub(crate) struct DraggedTab {
    pub idx: usize,
    pub title: String,
}

/// The label that follows the pointer while something is dragged.
pub(crate) struct DragGhost {
    title: String,
    bg: gpui::Hsla,
    border: gpui::Hsla,
    fg: gpui::Hsla,
}

impl DragGhost {
    pub fn new(title: impl Into<String>, theme: Theme) -> Self {
        Self {
            title: title.into(),
            bg: theme.popup_bg,
            border: theme.accent_warp,
            fg: theme.text_command,
        }
    }
}

impl gpui::Render for DragGhost {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded(px(8.0))
            .bg(self.bg)
            .border_1()
            .border_color(self.border)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(self.fg)
            .opacity(0.9)
            .child(self.title.clone())
    }
}

/// Height of the bar with the tabs, which doubles as the title bar.
pub const TABBAR_H: f32 = 42.0;

impl WorkspaceView {
    /// The title bar: the tabs, and the buttons for panels and pages.
    pub fn render_tabbar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let active_space_id = self.active_space_id();
        let space_tabs = self.tab_indices_in_space(active_space_id);
        let space_page_tabs = self.page_tabs_in_space(active_space_id);
        let macos_traffic_lights = cfg!(target_os = "macos") && !window.is_fullscreen();

        // Tabs stop shrinking at their minimum width; from there on the strip scrolls, and the
        // active tab has to be brought back into view whenever it (or the room for it) changes.
        let active_child = if self.page == WorkspacePage::Terminal {
            space_tabs.iter().position(|&idx| idx == self.active_tab)
        } else {
            space_page_tabs
                .iter()
                .position(|kind| kind.workspace_page() == self.page)
                .map(|i| i + space_tabs.len())
        };
        if let Some(child) = active_child {
            let key = (
                child,
                space_tabs.len() + space_page_tabs.len(),
                self.window_w as u32,
            );
            if self.tab_scroll_key.replace(key) != key {
                self.tab_scroll_handle.scroll_to_item(child);
            }
        }

        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(TABBAR_H))
            .w_full()
            .pl(if macos_traffic_lights {
                px(84.0)
            } else {
                px(10.0)
            })
            .pr(if cfg!(target_os = "macos") {
                px(12.0)
            } else {
                px(0.0)
            })
            .gap_1p5()
            .bg(theme.tabbar_bg)
            .border_b_1()
            .border_color(theme.border_subtle)
            .when(!cfg!(target_os = "macos"), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .pr_1()
                        .child(app_logo(theme, px(19.0))),
                )
            })
            .child(self.render_left_panel_btn(cx))
            // Many tabs get narrower first and scroll then. They never reach below the buttons.
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("tab-strip")
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .min_w_0()
                            .flex_shrink(1.0)
                            .overflow_x_scroll()
                            .track_scroll(&self.tab_scroll_handle)
                            .children(space_tabs.into_iter().map(|idx| {
                                let tab = &self.tabs[idx];
                                let is_active =
                                    self.page == WorkspacePage::Terminal && idx == self.active_tab;
                                let is_prod = tab.is_production;
                                let is_ssh = tab.session.is_ssh();
                                let gets_input =
                                    tab.panes.iter().any(|p| self.is_in_send_group(p.id));
                                let label = tab.tab_title();
                                let rename_draft = self
                                    .renaming_tab
                                    .as_ref()
                                    .filter(|(ridx, _)| *ridx == idx)
                                    .map(|(_, s)| s.clone());
                                let is_renaming = rename_draft.is_some();
                                let drag_payload = DraggedTab {
                                    idx,
                                    title: label.clone(),
                                };
                                let tab_group: SharedString = format!("tab-grp-{idx}").into();

                                div()
                                    .id(("tab", idx))
                                    .group(tab_group.clone())
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .w(px(188.0))
                                    .min_w(px(92.0))
                                    .max_w(px(224.0))
                                    .flex_shrink(1.0)
                                    .h(px(28.0))
                                    .px_3()
                                    .overflow_hidden()
                                    .rounded(px(8.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if is_active {
                                        theme.border_subtle
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .bg(if is_active {
                                        theme.active_tab_bg
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .when(is_active, |el| el.shadow(theme.card_shadow()))
                                    .hover(move |s| {
                                        s.bg(if is_active {
                                            theme.active_tab_bg
                                        } else {
                                            theme.hover_bg
                                        })
                                    })
                                    .on_drag(drag_payload, move |drag, _pos, _window, cx| {
                                        cx.new(|_| DragGhost::new(&drag.title, theme))
                                    })
                                    .drag_over::<DraggedTab>(move |style, _, _, _| {
                                        style.border_l_2().border_color(theme.accent_warp)
                                    })
                                    .on_drop(cx.listener(move |this, drag: &DraggedTab, _, cx| {
                                        this.reorder_tab(drag.idx, idx, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                                this.press_window(idx, ev.click_count, cx);
                                            },
                                        ),
                                    )
                                    .when(is_prod, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .size(px(6.0))
                                                .rounded_full()
                                                .bg(theme.accent_red),
                                        )
                                    })
                                    .when(is_ssh, |el| {
                                        el.child(icon(Icons::SERVER, px(12.0), theme.chosen_text))
                                    })
                                    .when(gets_input, |el| {
                                        el.child(icon(Icons::RADIO, px(12.0), theme.accent_warp))
                                    })
                                    .child(match rename_draft {
                                        Some(draft) => self
                                            .render_field(Field::TabTitle, &draft, "名称", 13.0, cx)
                                            .text_size(px(12.0))
                                            .text_color(theme.text_command)
                                            .into_any_element(),
                                        None => div()
                                            .min_w_0()
                                            .text_size(px(12.0))
                                            .font_weight(if is_active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if is_active {
                                                theme.text_command
                                            } else {
                                                theme.text_secondary
                                            })
                                            .truncate()
                                            .child(label)
                                            .into_any_element(),
                                    })
                                    // Hover-only tab close icon. It would cover the end of a title that is
                                    // being typed.
                                    .when(!is_renaming, |el| {
                                        el.child(
                                            div()
                                                .id(("close-tab", idx))
                                                .absolute()
                                                .right(px(4.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(18.0))
                                                .rounded(px(5.0))
                                                .bg(if is_active {
                                                    theme.active_tab_bg
                                                } else {
                                                    theme.hover_bg
                                                })
                                                .opacity(0.0)
                                                .group_hover(tab_group, |s| s.opacity(1.0))
                                                .hover(move |s| s.bg(theme.surface_elevated))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.close_tab(idx, cx);
                                                    }),
                                                )
                                                .child(icon(
                                                    Icons::CLOSE,
                                                    px(10.5),
                                                    theme.text_secondary,
                                                )),
                                        )
                                    })
                            }))
                            .children(space_page_tabs.into_iter().map(|kind| {
                                let is_active = self.page == kind.workspace_page();
                                let svg = match kind {
                                    PageTabKind::Settings => Icons::SETTINGS,
                                    PageTabKind::SshManager => Icons::SERVER,
                                    PageTabKind::Tunnels => Icons::LINK,
                                    PageTabKind::FleetRun => Icons::LAYERS,
                                };
                                let pgrp: SharedString =
                                    format!("page-tab-grp-{}", kind as usize).into();
                                div()
                                    .id(("page-tab", kind as usize))
                                    .group(pgrp.clone())
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap_1p5()
                                    .w(px(156.0))
                                    // Any less, and the title runs into the button that closes it.
                                    .min_w(px(112.0))
                                    .max_w(px(196.0))
                                    .flex_shrink(1.0)
                                    .h(px(28.0))
                                    .px_3()
                                    .overflow_hidden()
                                    .rounded(px(8.0))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if is_active {
                                        theme.border_subtle
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .bg(if is_active {
                                        theme.active_tab_bg
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .when(is_active, |el| el.shadow(theme.card_shadow()))
                                    .hover(move |s| {
                                        s.bg(if is_active {
                                            theme.active_tab_bg
                                        } else {
                                            theme.hover_bg
                                        })
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.open_page_tab(kind, cx);
                                        }),
                                    )
                                    .child(icon(svg, px(12.5), theme.chosen_text))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(12.0))
                                            .font_weight(if is_active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if is_active {
                                                theme.text_command
                                            } else {
                                                theme.text_secondary
                                            })
                                            .truncate()
                                            .child(kind.title()),
                                    )
                                    .child(
                                        div()
                                            .id(("close-page-tab", kind as usize))
                                            .absolute()
                                            .right(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(18.0))
                                            .rounded(px(5.0))
                                            .bg(if is_active {
                                                theme.active_tab_bg
                                            } else {
                                                theme.hover_bg
                                            })
                                            .opacity(if is_active { 1.0 } else { 0.0 })
                                            .group_hover(pgrp, |s| s.opacity(1.0))
                                            .hover(move |s| s.bg(theme.surface_elevated))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.close_page_tab(kind, cx);
                                                }),
                                            )
                                            .child(icon(
                                                Icons::CLOSE,
                                                px(10.5),
                                                theme.text_secondary,
                                            )),
                                    )
                            })),
                    )
                    .child(div().flex_shrink_0().child(titlebar_icon_btn(
                        theme,
                        "new-local-tab",
                        Icons::PLUS,
                        format!(
                            "新建窗口{}",
                            self.settings
                                .shortcuts
                                .tooltip_suffix(ShortcutAction::NewTab)
                        ),
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.tools_menu_open = false;
                            this.page = WorkspacePage::Terminal;
                            this.open_local_tab(cx);
                        }),
                    )))
                    .child(drag_region().min_w(px(24.0))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(3.0))
                    .child(titlebar_icon_btn(
                        theme,
                        "ssh-manager-page-btn",
                        Icons::SERVER,
                        format!(
                            "主机管理{}",
                            self.settings
                                .shortcuts
                                .tooltip_suffix(ShortcutAction::OpenSshManager)
                        ),
                        self.page == WorkspacePage::SshManager,
                        cx.listener(|this, _, _, cx| {
                            this.open_ssh_manager_page(None, cx);
                        }),
                    ))
                    .children(self.render_host_btns(cx))
                    .child(self.render_more_btn(cx))
                    .child(self.render_settings_btn(cx))
                    .child(self.render_spaces_btn(cx)),
            )
            .when(!cfg!(target_os = "macos"), |el| {
                el.child(windows_caption_controls(theme, window.is_maximized()))
            })
    }

    /// A click on a window in the tab bar or in the list brings it to the front. After the second
    /// one its name can be changed.
    pub(crate) fn press_window(&mut self, idx: usize, clicks: usize, cx: &mut Context<Self>) {
        self.tools_menu_open = false;
        self.page = WorkspacePage::Terminal;
        self.renaming_tab = self
            .tabs
            .get(idx)
            .filter(|_| clicks >= 2)
            .map(|tab| (idx, tab.name()));
        self.select_tab(idx, cx);
    }

    /// Folds away what is at the left edge, or brings it back.
    pub(crate) fn render_left_panel_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let shortcuts = &self.settings.shortcuts;
        let keys = shortcuts.tooltip_suffix(ShortcutAction::ToggleSshSidebar);
        let (label, is_on) = match (self.lists_windows(), self.windows_at_side()) {
            (true, true) => ("收起", false),
            (true, false) => ("把窗口排在左边", false),
            (false, _) => ("主机侧边栏", self.hosts_sidebar_shown()),
        };
        titlebar_icon_btn(
            self.theme,
            "toggle-ssh-sidebar",
            Icons::SIDEBAR,
            format!("{label}{keys}"),
            is_on,
            cx.listener(|this, _, _, cx| this.toggle_side_panel(SidePanel::Left, cx)),
        )
    }

    /// For the files on the host in front and how it is doing.
    pub(crate) fn render_host_btns(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let has_host = self.active_tab().is_some_and(|t| t.has_remote_host());
        if !has_host || self.page != WorkspacePage::Terminal {
            return Vec::new();
        }
        let panels = self.panel_layout();
        let shortcuts = &self.settings.shortcuts;
        let files = titlebar_icon_btn(
            theme,
            "toggle-sftp-btn",
            Icons::FOLDER,
            format!(
                "文件{}",
                shortcuts.tooltip_suffix(ShortcutAction::ToggleSftpDrawer)
            ),
            panels.sftp,
            cx.listener(|this, _, _, cx| this.toggle_side_panel(SidePanel::Sftp, cx)),
        );
        let place = self.picture_place();
        // A picture opens the same as the button for it.
        let monitor = match place {
            Some(MonitorPlace::TabBar) => Some(self.monitor_picture.clone().into_any_element()),
            Some(_) if self.windows_at_side() => None,
            _ => Some(
                titlebar_icon_btn(
                    theme,
                    "toggle-monitor",
                    Icons::ACTIVITY,
                    "监控",
                    panels.monitor || self.monitor_open,
                    cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                        if this.dismissed_by_click.take() != Some(ev.position) {
                            this.toggle_monitor(cx);
                        }
                    }),
                )
                .into_any_element(),
            ),
        };
        [Some(files.into_any_element()), monitor]
            .into_iter()
            .flatten()
            .collect()
    }

    pub(crate) fn render_more_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let active_tunnels = self.shared.tunnel_daemon.active_rule_count();
        let reconnecting = self.shared.tunnel_daemon.reconnecting_host_count();
        let tip = if self.tools_menu_open {
            String::new()
        } else if active_tunnels > 0 {
            format!("更多（已常驻 {active_tunnels} 条 SSH 隧道）")
        } else {
            "更多".to_string()
        };
        titlebar_icon_btn(
            self.theme,
            "tools-menu-btn",
            Icons::MORE,
            // Not on top of the menu.
            tip,
            self.tools_menu_open,
            cx.listener(|this, _, _, cx| {
                this.space_popover_open = false;
                this.tools_menu_open = !this.tools_menu_open;
                if this.tools_menu_open {
                    this.tools_menu_seq = this.tools_menu_seq.wrapping_add(1);
                }
                cx.notify();
            }),
        )
        .relative()
        .when(active_tunnels > 0 && !self.tools_menu_open, |el| {
            el.child(corner_dot(if reconnecting > 0 {
                self.theme.accent_yellow
            } else {
                self.theme.accent_green
            }))
        })
    }

    pub(crate) fn render_settings_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let shortcuts = &self.settings.shortcuts;
        let keys = shortcuts.tooltip_suffix(ShortcutAction::OpenSettings);
        titlebar_icon_btn(
            self.theme,
            "open-settings-btn",
            Icons::SETTINGS,
            format!("偏好设置{keys}"),
            self.page == WorkspacePage::Settings,
            cx.listener(|this, _, _, cx| this.open_settings_tab(None, cx)),
        )
        .relative()
        .when(
            self.pending_approval_count() > 0 || self.update_state.has_new_version(),
            |el| {
                el.child(corner_dot(if self.pending_approval_count() > 0 {
                    self.theme.accent_red
                } else {
                    self.theme.accent_green
                }))
            },
        )
    }

    /// To the other workspaces: a list of them under the pointer, and all of them after a click.
    pub(crate) fn render_spaces_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = self.theme;
        let badge_count = self.completed_agent_space_count() + self.pending_approval_count();
        let has_busy_agent = self.spaces.iter().any(|s| s.kind.is_busy_agent());
        let is_open = self.space_popover_open;
        // Next to the tabs it is set apart from the others.
        let is_plain = self.windows_at_side();
        let color = match (is_open, is_plain) {
            (true, _) => theme.accent_warp,
            (false, true) => theme.text_secondary,
            (false, false) => theme.text_primary,
        };
        div()
            .id("spaces-switcher-btn")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .cursor_pointer()
            .map(|el| match is_plain {
                true => el
                    .rounded(ui::CONTROL_RADIUS)
                    .when(is_open, |el| el.bg(theme.active_tab_bg)),
                false => el
                    .rounded_full()
                    .bg(theme.surface_elevated)
                    .border_1()
                    .border_color(match is_open {
                        true => theme.accent_warp,
                        false => theme.border_subtle,
                    }),
            })
            .hover(move |s| s.bg(theme.hover_bg))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered {
                    this.tools_menu_open = false;
                }
                this.set_space_trigger_hover(*hovered, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.tools_menu_open = false;
                    this.toggle_spaces_overview(cx);
                }),
            )
            .child(icon(Icons::SPACES_GRID, px(13.0), color))
            // An AI is at work in one of them, or has finished.
            .when(badge_count > 0 || has_busy_agent, |el| {
                el.child(corner_dot(match badge_count {
                    0 => theme.text_muted,
                    _ => theme.accent_fill,
                }))
            })
    }

    /// The menu behind the button with the three dots in the title bar.
    pub fn render_tools_menu_popover(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        type OnClick = Box<dyn Fn(&mut WorkspaceView, &mut Context<WorkspaceView>)>;
        let theme = self.theme;
        let is_classic = self
            .active_tab()
            .is_some_and(|t| t.session.viewport_mode() == ViewportMode::Classic);
        let is_mcp_on = self.mcp_server.is_some()
            || self
                .shared
                .mcp_started
                .load(std::sync::atomic::Ordering::Relaxed);
        let (mcp_note, mcp_color) = match is_mcp_on {
            true => (self.settings.mcp.port.to_string(), theme.accent_green),
            false => ("未开启".to_string(), theme.text_muted),
        };
        let key = |action| {
            let chord = self.settings.shortcuts.get(action);
            chord.map(|c| c.compact_label()).unwrap_or_default()
        };
        let row = |svg, label: &'static str, note: String, is_on: bool, on_click: OnClick| {
            // The one entry that tells of something that runs.
            let is_mcp = label == "MCP 服务";
            let color = match (is_mcp, is_on) {
                (true, _) => mcp_color,
                (false, true) => theme.accent_warp,
                (false, false) => theme.text_secondary,
            };
            ui::choice_row(theme, label, false)
                .h(px(30.0))
                .px(px(10.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.tools_menu_open = false;
                        on_click(this, cx);
                    }),
                )
                .child(icon(svg, px(13.5), color))
                .child(
                    div()
                        .flex_1()
                        .when(is_on, |el| el.text_color(theme.accent_warp))
                        .child(label),
                )
                .when(is_on, |el| el.child(ui::check_mark(theme)))
                .when(is_mcp, |el| el.child(ui::dot(6.0, mcp_color)))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(note),
                )
                .into_any_element()
        };
        let mut rows = vec![
            row(
                Icons::SPLIT_H,
                "左右分屏",
                key(ShortcutAction::SplitHorizontal),
                false,
                Box::new(|this, cx| this.split_active_tab(SplitLayout::Horizontal, cx)),
            ),
            row(
                Icons::SPLIT_V,
                "上下分屏",
                key(ShortcutAction::SplitVertical),
                false,
                Box::new(|this, cx| this.split_active_tab(SplitLayout::Vertical, cx)),
            ),
        ];
        if self.can_send_to_several() {
            rows.push(row(
                Icons::RADIO,
                "同时发送",
                key(ShortcutAction::ToggleBroadcast),
                self.sends_to_group(),
                Box::new(|this, cx| this.toggle_send_group(cx)),
            ));
        }
        let line = || ui::menu_divider(theme).into_any_element();
        let active_tunnels = self.shared.tunnel_daemon.active_rule_count();
        let tunnel_note = if active_tunnels > 0 {
            format!("{active_tunnels} 常驻")
        } else {
            String::new()
        };
        rows.extend([
            line(),
            row(
                Icons::LINK,
                "SSH 隧道",
                tunnel_note,
                self.page == WorkspacePage::Tunnels || active_tunnels > 0,
                Box::new(|this, cx| this.open_tunnels_page(None, cx)),
            ),
            row(
                Icons::LAYERS,
                "运维巡检",
                String::new(),
                false,
                Box::new(|this, cx| this.open_fleet_run_page(cx)),
            ),
            row(
                Icons::BOX,
                "容器管理",
                String::new(),
                false,
                Box::new(|this, cx| this.open_containers_modal(cx)),
            ),
            row(
                Icons::SNIPPET,
                "命令模板",
                key(ShortcutAction::OpenSnippets),
                false,
                Box::new(|this, cx| this.open_snippets_modal(cx)),
            ),
            row(
                Icons::SEARCH,
                "命令面板",
                key(ShortcutAction::QuickConnect),
                false,
                Box::new(|this, cx| {
                    this.open_command_palette(crate::command_palette::PaletteCategory::All, cx);
                }),
            ),
            line(),
            row(
                Icons::LAYERS,
                "经典模式",
                key(ShortcutAction::ToggleClassicMode),
                is_classic,
                Box::new(|this, cx| {
                    if let Some(tab) = this.active_tab_mut() {
                        let is_classic = tab.session.viewport_mode() == ViewportMode::Classic;
                        tab.session.set_force_classic(!is_classic);
                        tab.scroll_handle.scroll_to_bottom();
                    }
                    cx.notify();
                }),
            ),
            row(
                Icons::TERMINAL,
                "Vim 模式",
                key(ShortcutAction::ToggleVimMode),
                self.vim_mode_global,
                Box::new(|this, cx| this.toggle_vim_mode(cx)),
            ),
            row(
                if theme.is_light() {
                    Icons::MOON
                } else {
                    Icons::SUN
                },
                if theme.is_light() {
                    "深色外观"
                } else {
                    "浅色外观"
                },
                key(ShortcutAction::ToggleTheme),
                false,
                Box::new(|this, cx| this.toggle_theme(cx)),
            ),
            line(),
            row(
                Icons::PLUG,
                "MCP 服务",
                mcp_note,
                false,
                Box::new(|this, cx| this.open_settings_tab(Some(SettingsCategory::Mcp), cx)),
            ),
            row(
                Icons::DOWNLOAD,
                "检查更新",
                if let Some(avail) = &self.update_state.available {
                    format!("v{}", avail.version)
                } else {
                    format!("v{}", crate::updater::APP_VERSION)
                },
                self.update_state.has_new_version(),
                Box::new(|this, cx| {
                    if this.update_state.has_new_version() {
                        this.modal_anim_seq = this.modal_anim_seq.wrapping_add(1);
                        this.modal = crate::modals::ActiveModal::UpdatePrompt;
                        cx.notify();
                    } else {
                        this.open_settings_tab(Some(SettingsCategory::Updates), cx);
                        this.check_for_updates(true, cx);
                    }
                }),
            ),
        ]);

        div()
            .id("tools-menu-backdrop")
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.tools_menu_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("tools-menu-card")
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .absolute()
                    .top(px(44.0))
                    .right(px(if self.windows_at_side() { 12.0 } else { 54.0 }))
                    .w(px(236.0))
                    .flex()
                    .flex_col()
                    .p_1p5()
                    .rounded(px(11.0))
                    .bg(theme.popup_bg)
                    .border_1()
                    .border_color(theme.border_strong)
                    .shadow(theme.popover_shadows())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .children(rows)
                    .with_animation(
                        ("tools-menu-enter", self.tools_menu_seq),
                        Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                        |el, delta| el.mt(px((1.0 - delta) * -8.0)).opacity(0.15 + 0.85 * delta),
                    ),
            )
    }
}

/// The free part of a title bar, by which the window is moved.
pub(crate) fn drag_region() -> Stateful<Div> {
    div()
        .id("titlebar-drag-spacer")
        .flex_1()
        .h_full()
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |ev, window, _| {
            if ev.click_count == 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
}

/// At the corner of a button behind which something waits.
fn corner_dot(color: Hsla) -> Div {
    ui::dot(6.0, color).absolute().top(px(4.0)).right(px(4.0))
}

pub(crate) fn titlebar_icon_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    svg_data: &'static [u8],
    tooltip: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let (color, bg) = match active {
        true => (theme.accent_warp, theme.active_tab_bg),
        false => (theme.text_secondary, gpui::transparent_black()),
    };
    let tooltip: SharedString = tooltip.into();
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded(ui::CONTROL_RADIUS)
        .cursor_pointer()
        .bg(bg)
        .hover(move |s| s.bg(theme.hover_bg))
        .when(!tooltip.is_empty(), |el| {
            el.tooltip(make_tooltip(tooltip, theme))
        })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon_md(svg_data, color))
}

/// Windows 11 Fluent caption buttons (Minimize / Maximize-Restore / Close) anchored to the top-right
/// of custom transparent titlebars on non-macOS builds.
///
/// On Windows, GPUI translates `WindowControlArea::{Min, Max, Close}` into native `HTMINBUTTON`,
/// `HTMAXBUTTON`, and `HTCLOSE` hit-tests (`WM_NCLBUTTONDOWN` / `WM_NCLBUTTONUP`), enabling Windows 11
/// Snap Layouts, Minimize, Maximize <-> Restore toggle (`SW_MAXIMIZE` / `SW_NORMAL`), and `WM_CLOSE`
/// (preserving `on_window_should_close` confirmation). Intercepting `on_mouse_down` on Windows would
/// short-circuit `handle_nc_mouse_down_msg` and break Restore and Close confirmation.
pub(crate) fn windows_caption_controls(theme: Theme, is_maximized: bool) -> impl IntoElement {
    let close_red = rgb(0xe81123);
    let close_fg = rgb(0xffffff);
    let max_icon = if is_maximized {
        Icons::WIN_RESTORE
    } else {
        Icons::WIN_MAX
    };
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h_full()
        .ml_1()
        .child(
            div()
                .id("win-ctrl-min")
                .flex()
                .items_center()
                .justify_center()
                .w(px(44.0))
                .h_full()
                .window_control_area(WindowControlArea::Min)
                .hover(move |s| s.bg(theme.hover_bg))
                .when(!cfg!(windows), |el| {
                    el.on_mouse_down(MouseButton::Left, |_, window, cx| {
                        cx.stop_propagation();
                        window.minimize_window();
                    })
                })
                .child(icon(Icons::WIN_MIN, px(12.0), theme.text_secondary)),
        )
        .child(
            div()
                .id("win-ctrl-max")
                .flex()
                .items_center()
                .justify_center()
                .w(px(44.0))
                .h_full()
                .window_control_area(WindowControlArea::Max)
                .hover(move |s| s.bg(theme.hover_bg))
                .when(!cfg!(windows), |el| {
                    el.on_mouse_down(MouseButton::Left, |_, window, cx| {
                        cx.stop_propagation();
                        window.zoom_window();
                    })
                })
                .child(icon(max_icon, px(11.0), theme.text_secondary)),
        )
        .child(
            div()
                .id("win-ctrl-close")
                .group("win-close-btn")
                .flex()
                .items_center()
                .justify_center()
                .w(px(46.0))
                .h_full()
                .window_control_area(WindowControlArea::Close)
                .hover(move |s| s.bg(close_red))
                .when(!cfg!(windows), |el| {
                    el.on_mouse_down(MouseButton::Left, |_, window, cx| {
                        cx.stop_propagation();
                        window.remove_window();
                    })
                })
                .child(
                    gpui::svg()
                        .data(Icons::WIN_CLOSE)
                        .size(px(12.0))
                        .flex_shrink_0()
                        .text_color(theme.text_secondary)
                        .group_hover("win-close-btn", move |s| s.text_color(close_fg)),
                ),
        )
}
