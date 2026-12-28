//! The windows at the left edge, each with how it is doing, and below them the hosts that have none.
//! They stand in for the tabs in the title bar, and so does the line above the window in front.

use std::sync::Arc;

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, MouseButton, MouseDownEvent, SharedString,
    Stateful, Window, div, prelude::*, px,
};
use term_core::{BlockStatus, CommandSummary};
use term_ssh::{HostProtocol, SshHostGroup, SshHostProfile};

use crate::approvals::wish_in_short;
use crate::command_palette::PaletteCategory;
use crate::host_list::{group_dot, host_badge, hosts_connected_in, play_btn};
use crate::icons::{Icons, app_logo, icon, make_tooltip, running_ring};
use crate::modals::{PageTabKind, TabSlot, WorkspacePage};
use crate::render_panels::{
    DragGhost, DraggedTab, TABBAR_H, drag_region, titlebar_icon_btn, windows_caption_controls,
};
use crate::shortcuts::ShortcutAction;
use crate::side_panels::ListEdge;
use crate::tab::{SplitLayout, TerminalPane};
use crate::text_field::Field;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

const PADDING: f32 = 10.0;
const ROW_H: f32 = 52.0;
/// The row of a page, which has no more than a name.
const PAGE_ROW_H: f32 = 34.0;
const GROUP_H: f32 = 27.0;
const HOST_H: f32 = 28.0;

/// How a window is doing.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Doing {
    /// Nothing is going on. The time is that of the last command.
    Rests(Option<DateTime<Local>>),
    /// A command has come to its end while another window was in front.
    Finished {
        ms: u64,
    },
    Failed {
        exit_code: i32,
    },
    Runs {
        since: DateTime<Local>,
    },
    /// The connection is gone.
    Lost {
        is_retrying: bool,
    },
    /// Claude wants to do something here, and waits for the answer.
    Asks,
}

/// What it follows from.
struct Facts<'a> {
    in_front: bool,
    asks: bool,
    /// Since the connection is gone: whether it is about to be made again.
    lost: Option<bool>,
    has_news: bool,
    last: Option<&'a CommandSummary>,
}

impl Doing {
    fn of(facts: Facts) -> Self {
        let Facts { last, .. } = facts;
        if facts.asks {
            return Self::Asks;
        }
        if let Some(is_retrying) = facts.lost {
            return Self::Lost { is_retrying };
        }
        match last.map(|last| (last.started_at, &last.status)) {
            None => Self::Rests(None),
            Some((since, BlockStatus::Running)) => Self::Runs { since },
            // How it went is to be seen in the window itself.
            Some((at, _)) if facts.in_front => Self::Rests(Some(at)),
            Some((
                at,
                &BlockStatus::Completed {
                    exit_code,
                    duration_ms,
                },
            )) => match exit_code {
                0 if facts.has_news => Self::Finished { ms: duration_ms },
                0 => Self::Rests(Some(at)),
                _ => Self::Failed { exit_code },
            },
        }
    }

    /// Of the panes in one window, the one with the highest is shown.
    fn rank(&self) -> u8 {
        match self {
            Self::Rests(_) => 0,
            Self::Finished { .. } => 1,
            Self::Failed { .. } => 2,
            Self::Runs { .. } => 3,
            Self::Lost { .. } => 4,
            Self::Asks => 5,
        }
    }
}

/// A window as it is listed.
struct WindowRow {
    idx: usize,
    name: String,
    /// The name is a folder, of which the end matters most.
    is_folder: bool,
    is_remote: bool,
    is_production: bool,
    gets_input: bool,
    in_front: bool,
    /// What was run last, or where that would be.
    about: String,
    doing: Doing,
}

/// The hosts of a group that have no window.
struct GroupBelow {
    group: SshHostGroup,
    is_folded: bool,
    hosts: Vec<SshHostProfile>,
}

impl WorkspaceView {
    pub(crate) fn render_windows_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let slots = self.visible_tab_slots(self.active_space_id());
        let in_front = self.active_tab_slot();
        let child = slots.iter().position(|slot| Some(*slot) == in_front);
        if let Some(child) = child {
            let key = (child, slots.len(), self.window_h as u32);
            if self.window_scroll_key.replace(key) != key {
                self.window_scroll_handle.scroll_to_item(child);
            }
        }
        let count = slots.len();
        let rows = slots
            .into_iter()
            .map(|slot| match slot {
                TabSlot::Terminal(idx) => self
                    .render_window_row(self.window_row(idx), cx)
                    .into_any_element(),
                TabSlot::Page(kind) => self.render_page_row(kind, cx).into_any_element(),
            })
            .collect::<Vec<_>>();
        let on_terminal = self.page == WorkspacePage::Terminal;
        let picture = self.picture_in_sidebar().filter(|_| on_terminal);
        let active_tunnels = self.shared.tunnel_daemon.active_rule_count();
        let reconnecting_tunnels = self.shared.tunnel_daemon.reconnecting_host_count();
        let tunnels_bar = (active_tunnels > 0).then(|| {
            let dot_color = if reconnecting_tunnels > 0 {
                theme.accent_yellow
            } else {
                theme.accent_green
            };
            let status_label = if reconnecting_tunnels > 0 {
                format!("{active_tunnels} 条 · 重连中")
            } else {
                format!("{active_tunnels} 条保活中")
            };
            let is_open = self.page == WorkspacePage::Tunnels;
            div()
                .flex_shrink_0()
                .px(px(PADDING))
                .py(px(7.0))
                .border_t_1()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .id("sidebar-active-tunnels-btn")
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(if is_open {
                            theme.chosen_bg
                        } else {
                            theme.surface_elevated
                        })
                        .border_1()
                        .border_color(if is_open {
                            theme.accent_warp.opacity(0.65)
                        } else {
                            theme.border_subtle
                        })
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.hover_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_tunnels_page(None, cx);
                            }),
                        )
                        .child(ui::dot(6.5, dot_color))
                        .child(icon(Icons::LINK, px(12.5), theme.text_secondary))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_primary)
                                .child("SSH 常驻隧道"),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.0))
                                .text_color(dot_color)
                                .child(status_label),
                        ),
                )
        });

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(self.windows_w()))
            .h_full()
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border_subtle)
            .child(self.render_windows_top(window, cx))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(PADDING))
                    .pt(px(3.0))
                    .child(self.render_find_anything(cx))
                    .child(self.render_windows_caption(count, cx)),
            )
            .child(
                div()
                    .id("window-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.window_scroll_handle)
                    .px(px(PADDING))
                    .pb(px(PADDING))
                    .gap(px(5.0))
                    .children(rows)
                    // The page for hosts has its own list of them next to this one.
                    .when(self.page != WorkspacePage::SshManager, |el| {
                        el.child(self.render_hosts_below(cx))
                    }),
            )
            .children(tunnels_bar)
            .children(picture.map(|picture| {
                div()
                    .flex_shrink_0()
                    .p(px(PADDING))
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(picture)
            }))
            .when(on_terminal, |el| el.children(self.render_monitor_sheet(cx)))
            .child(self.render_list_edge(ListEdge::Windows, cx))
    }

    /// The part of the title bar that is above the list.
    fn render_windows_top(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let is_mac = cfg!(target_os = "macos");
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(TABBAR_H))
            .pl(px(match is_mac && !window.is_fullscreen() {
                true => 84.0,
                false => 12.0,
            }))
            .pr(px(PADDING - 4.0))
            .gap(px(2.0))
            .when(!is_mac, |el| el.child(app_logo(self.theme, px(19.0))))
            .child(drag_region())
            .child(self.render_left_panel_btn(cx))
            .child(self.render_settings_btn(cx))
    }

    /// Looks for windows, hosts and everything else that has a name.
    fn render_find_anything(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let keys = self
            .settings
            .shortcuts
            .get(ShortcutAction::QuickConnect)
            .map(|keys| keys.compact_label());
        ui::input_box(theme, false)
            .id("find-anything")
            .cursor_pointer()
            .hover(move |s| s.border_color(theme.accent_warp))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_command_palette(PaletteCategory::All, cx);
                }),
            )
            .child(icon(Icons::SEARCH, px(13.0), theme.text_muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.text_muted)
                    .child("找窗口、主机，或者直接连接"),
            )
            .children(keys.map(|keys| {
                div()
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(keys)
            }))
    }

    fn render_windows_caption(&self, count: usize, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let shortcuts = &self.settings.shortcuts;
        let keys = shortcuts.tooltip_suffix(ShortcutAction::NewTab);
        caption_line(theme, "打开的窗口")
            .h(px(38.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(count.to_string()),
            )
            .child(div().flex_1())
            .child(ui::icon_btn(
                theme,
                "new-window-at-side",
                Icons::PLUS,
                format!("新建窗口{keys}"),
                false,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.page = WorkspacePage::Terminal;
                    this.open_local_tab(cx);
                }),
            ))
    }

    // ---------------------------------------------------------------------------------------------
    // Windows
    // ---------------------------------------------------------------------------------------------

    /// How the sessions of a window are doing, taken together.
    fn window_row(&self, idx: usize) -> WindowRow {
        let tab = &self.tabs[idx];
        let in_front = self.page == WorkspacePage::Terminal && idx == self.active_tab;
        let panes = tab.panes.iter().enumerate().map(|(i, pane)| {
            let last = pane.session.last_command();
            let doing = Doing::of(Facts {
                in_front,
                asks: self.question_for(pane.id).is_some(),
                lost: pane
                    .disconnected_msg
                    .as_ref()
                    .map(|_| pane.reconnect.is_going_on()),
                has_news: pane.has_news,
                last: last.as_ref(),
            });
            (pane, last, doing, i == tab.active_pane)
        });
        let telling = panes.max_by_key(|(_, _, doing, is_active)| (doing.rank(), *is_active));
        let (about, doing) = match telling {
            Some((pane, last, doing, _)) => (self.window_about(pane, last), doing),
            None => (String::new(), Doing::Rests(None)),
        };
        let is_remote = tab.session.is_ssh();
        WindowRow {
            idx,
            name: tab.tab_title(),
            is_folder: tab.custom_title.is_none() && !is_remote,
            is_remote,
            is_production: tab.panes.iter().any(|pane| pane.is_production),
            gets_input: tab.panes.iter().any(|pane| self.is_in_send_group(pane.id)),
            in_front,
            about,
            doing,
        }
    }

    /// The name of a window, and what it is busy with.
    pub(crate) fn window_in_words(&self, idx: usize) -> (String, String) {
        let row = self.window_row(idx);
        (row.name, row.about)
    }

    fn window_about(&self, pane: &TerminalPane, last: Option<CommandSummary>) -> String {
        if let Some(request) = self.question_for(pane.id) {
            return wish_in_short(request);
        }
        match last {
            Some(last) => first_line(&last.command).to_string(),
            None => match pane.session.shell_name() {
                Some(shell) if !pane.session.is_ssh() => shell.to_string(),
                _ => address_of(pane),
            },
        }
    }

    fn render_window_row(
        &self,
        row: WindowRow,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let idx = row.idx;
        let hover: SharedString = format!("window-{idx}").into();
        let draft = self.renaming_tab.as_ref().filter(|(i, _)| *i == idx);
        let is_renaming = draft.is_some();
        let dragged = DraggedTab {
            idx,
            title: row.name.clone(),
        };
        let name = match draft {
            Some((_, draft)) => self
                .render_field(Field::TabTitle, draft, "名称", 14.0, cx)
                .h(px(17.0))
                .into_any_element(),
            None if row.is_folder => ui::tail_text(row.name.clone()).into_any_element(),
            None => div()
                .min_w_0()
                .truncate()
                .child(row.name.clone())
                .into_any_element(),
        };
        let (symbol, symbol_color) = match row.is_remote {
            true => (Icons::SERVER, theme.chosen_text),
            false => (Icons::TERMINAL, theme.text_muted),
        };

        list_row(theme, row.in_front)
            .id(("window", idx))
            .group(hover.clone())
            .h(px(ROW_H))
            .on_drag(dragged, move |dragged, _, _, cx| {
                cx.new(|_| DragGhost::new(&dragged.title, theme))
            })
            .drag_over::<DraggedTab>(move |style, _, _, _| {
                style.border_color(theme.accent_warp).bg(theme.chosen_bg)
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                this.reorder_tab(dragged.idx, idx, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    this.press_window(idx, ev.click_count, cx);
                }),
            )
            .child(icon(symbol, px(14.0), symbol_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(name)
                            .when(row.is_production, |el| {
                                el.child(ui::dot(6.0, theme.accent_red))
                            })
                            .when(row.gets_input, |el| {
                                el.child(icon(Icons::RADIO, px(12.0), theme.accent_warp))
                            }),
                    )
                    .child(
                        div()
                            .pt(px(1.0))
                            .truncate()
                            .font_family(self.settings.font_family.clone())
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child(row.about),
                    ),
            )
            .when(!is_renaming, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .group_hover(hover.clone(), |s| s.opacity(0.0))
                        .child(render_doing(theme, &row.doing)),
                )
                .child(close_btn(
                    theme,
                    ("close-window", idx),
                    hover,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_tab(idx, cx);
                    }),
                ))
            })
    }

    fn render_page_row(
        &self,
        kind: PageTabKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let hover: SharedString = format!("page-{}", kind as usize).into();
        list_row(theme, self.page == kind.workspace_page())
            .id(("page-row", kind as usize))
            .group(hover.clone())
            .h(px(PAGE_ROW_H))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| this.open_page_tab(kind, cx)),
            )
            .child(icon(page_icon(kind), px(14.0), theme.chosen_text))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_command)
                    .child(kind.title()),
            )
            .child(close_btn(
                theme,
                ("close-page", kind as usize),
                hover,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close_page_tab(kind, cx);
                }),
            ))
    }

    /// The seconds that the list and the blocks count for what is running, taken together. The
    /// window is drawn again when that has changed.
    pub(crate) fn seconds_counted(&self) -> i64 {
        let now = Local::now();
        let space = self.active_space_id();
        let tabs = self.tabs.iter().enumerate().filter(|(i, tab)| {
            tab.space_id == space && (self.windows_at_side() || *i == self.active_tab)
        });
        tabs.flat_map(|(_, tab)| &tab.panes)
            .filter_map(|pane| pane.session.last_command())
            .filter(|last| last.status.is_running())
            .map(|last| (now - last.started_at).num_seconds().max(0) + 1)
            .sum()
    }

    // ---------------------------------------------------------------------------------------------
    // Hosts
    // ---------------------------------------------------------------------------------------------

    fn groups_below(&self) -> Vec<GroupBelow> {
        let store = self.host_store.read();
        // The windows of another workspace are not listed above, so their hosts are here.
        let space = self.active_space_id();
        let windows = self.tabs.iter().filter(|tab| tab.space_id == space);
        let above = hosts_connected_in(windows);
        let mut hosts = store.all_hosts();
        hosts.retain(|host| !above.contains(host.id.as_str()));
        store
            .tree_groups()
            .into_iter()
            .filter_map(|group| {
                let hosts = hosts.iter().filter(|host| host.group == group.name);
                let hosts = hosts.cloned().collect::<Vec<_>>();
                (!hosts.is_empty()).then(|| GroupBelow {
                    is_folded: self.ssh_manager.is_group_folded_unfiltered(&group.name),
                    group,
                    hosts,
                })
            })
            .collect()
    }

    fn render_hosts_below(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let has_any = !self.host_store.read().all_hosts().is_empty();
        let groups = self.groups_below();
        let title = match groups.is_empty() {
            true => "主机",
            false => "没连接的主机",
        };
        let action = match has_any {
            true => ui::row_action(
                theme,
                "manage-hosts",
                "管理",
                cx.listener(|this, _, _, cx| this.open_ssh_manager_page(None, cx)),
            ),
            false => ui::row_action(
                theme,
                "first-host-at-side",
                "+ 新建主机",
                cx.listener(|this, _, _, cx| {
                    this.new_host_in_group(crate::host_list::DEFAULT_GROUP, cx)
                }),
            ),
        };
        let groups = groups
            .into_iter()
            .enumerate()
            .map(|(i, group)| self.render_group_below(i, group, cx).into_any_element())
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .pt(px(5.0))
            .child(
                caption_line(theme, title)
                    .h(px(32.0))
                    .child(div().flex_1())
                    .child(action),
            )
            .children(groups)
    }

    fn render_group_below(
        &self,
        i: usize,
        below: GroupBelow,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let GroupBelow {
            group,
            is_folded,
            hosts,
        } = below;
        let hover: SharedString = format!("group-below-{i}").into();
        let count = hosts.len();
        let (folded, new_in) = (group.name.clone(), group.name.clone());
        let clicked = group.clone();
        let wanted = Arc::new(hosts.clone());
        let above = group.name.rsplit_once('/').map(|(above, _)| {
            div()
                .flex_shrink(4.0)
                .min_w_0()
                .truncate()
                .text_color(theme.text_muted)
                .child(format!("{} /", above.replace('/', " / ")))
        });
        let tools = div()
            .absolute()
            .right(px(3.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .pl(px(6.0))
            .bg(theme.sidebar_bg)
            .opacity(0.0)
            .group_hover(hover.clone(), |s| s.opacity(1.0))
            .child(
                ui::row_action(
                    theme,
                    format!("group-below-open-{i}"),
                    "全连",
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        for host in wanted.iter() {
                            this.start_ssh_connect(host.clone(), None, cx);
                        }
                    }),
                )
                .h(px(20.0))
                .text_color(theme.accent_warp)
                .tooltip(make_tooltip(format!("连接这 {count} 台主机"), theme)),
            )
            .child(
                ui::boxed_icon_btn(
                    theme,
                    format!("group-below-new-{i}"),
                    Icons::PLUS,
                    format!("在「{}」里新建主机", group.leaf_name()),
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.new_host_in_group(&new_in, cx);
                    }),
                )
                .size(px(20.0)),
            );
        let header = div()
            .id(("group-below", i))
            .group(hover)
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(7.0))
            .h(px(GROUP_H))
            .px(px(5.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.ssh_manager.toggle_group_unfiltered(&folded);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev, _, cx| this.open_group_menu(&clicked, ev, cx)),
            )
            .child(icon(
                match is_folded {
                    true => Icons::CHEVRON_RIGHT,
                    false => Icons::CHEVRON_DOWN,
                },
                px(11.0),
                theme.text_muted,
            ))
            .child(group_dot(&group))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(12.0))
                    .children(above)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(group.leaf_name().to_string()),
                    )
                    .when(group.is_production, |el| {
                        el.child(ui::production_tag(theme).ml(px(2.0)))
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(count.to_string()),
            )
            .child(tools);
        let hosts = hosts
            .into_iter()
            .filter(|_| !is_folded)
            .enumerate()
            .map(|(j, host)| {
                self.render_host_below(i * 1000 + j, host, cx)
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        div().flex().flex_col().child(header).children(hosts)
    }

    fn render_host_below(
        &self,
        i: usize,
        host: SshHostProfile,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let hover: SharedString = format!("host-below-{i}").into();
        let is_rdp = host.protocol == HostProtocol::Rdp;
        let usual_port = if is_rdp { 3389 } else { 22 };
        let address = match host.port == usual_port {
            true => host.host.clone(),
            false => format!("{}:{}", host.host, host.port),
        };
        // A host without a name of its own is called by its address.
        let address = (address != host.name).then_some(address);
        let (pressed, played, edited) = (host.clone(), host.clone(), host.clone());
        let (clicked, has_menu) = (host.clone(), self.has_host_menu(&host.id));
        div()
            .id(("host-below", i))
            .group(hover.clone())
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.0))
            .h(px(HOST_H))
            .pl(px(22.0))
            .pr(px(5.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg))
            .when(has_menu, |el| el.bg(theme.hover_bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.start_ssh_connect(pressed.clone(), None, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev, _, cx| this.open_host_menu(&clicked, ev, cx)),
            )
            .child(icon(
                match is_rdp {
                    true => Icons::MONITOR,
                    false => Icons::SERVER,
                },
                px(13.0),
                theme.chosen_text,
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(56.0))
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(theme.text_primary)
                    .child(div().min_w_0().truncate().child(host.name.clone()))
                    .children(host_badge(theme, &host)),
            )
            .children(address.map(|address| {
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(self.settings.font_family.clone())
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .group_hover(hover.clone(), |s| s.opacity(0.0))
                    .child(address)
            }))
            .child(
                div()
                    .absolute()
                    .right(px(3.0))
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .opacity(0.0)
                    .group_hover(hover, |s| s.opacity(1.0))
                    .child(ui::icon_btn(
                        theme,
                        format!("host-below-edit-{i}"),
                        Icons::EDIT,
                        "编辑主机",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_ssh_manager_page(Some(edited.clone()), cx);
                        }),
                    ))
                    .child(
                        play_btn(
                            theme,
                            i,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.start_ssh_connect(played.clone(), None, cx);
                            }),
                        )
                        .size(px(22.0)),
                    ),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // The line above the window in front
    // ---------------------------------------------------------------------------------------------

    /// Which window or page is in front, and what can be opened next to it.
    pub(crate) fn render_window_head(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let on_terminal = self.page == WorkspacePage::Terminal
            || PageTabKind::from_workspace_page(self.page).is_none();
        let title = match PageTabKind::from_workspace_page(self.page) {
            Some(kind) => head_name(theme, kind.title().to_string()).into_any_element(),
            None => self.render_window_title().into_any_element(),
        };
        let shortcuts = &self.settings.shortcuts;
        let keys = shortcuts.tooltip_suffix(ShortcutAction::SplitHorizontal);
        let split = on_terminal.then(|| {
            titlebar_icon_btn(
                theme,
                "split-window",
                Icons::SPLIT_H,
                format!("左右分屏{keys}"),
                false,
                cx.listener(|this, _, _, cx| this.split_active_tab(SplitLayout::Horizontal, cx)),
            )
        });
        let is_mac = cfg!(target_os = "macos");
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(TABBAR_H))
            .w_full()
            .pl(px(16.0))
            .pr(px(if is_mac { 12.0 } else { 0.0 }))
            .gap(px(3.0))
            .bg(theme.tabbar_bg)
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                drag_region()
                    .flex()
                    .items_center()
                    .min_w(px(24.0))
                    .overflow_hidden()
                    .child(title),
            )
            .children(self.render_host_btns(cx))
            .children(split)
            .child(self.render_spaces_btn(cx))
            .child(self.render_more_btn(cx))
            .when(!is_mac, |el| {
                el.child(windows_caption_controls(theme, window.is_maximized()))
            })
    }

    fn render_window_title(&self) -> Div {
        let theme = self.theme;
        let Some(tab) = self.active_tab() else {
            return div();
        };
        let name = tab.tab_title();
        let is_remote = tab.session.is_ssh();
        let place = match is_remote {
            true => Some(address_of(tab)).filter(|address| *address != name),
            false => Some("本机".to_string()),
        };
        let since = is_remote.then(|| format!("{} 连上", clock(tab.open_since, Local::now())));
        let small = |text: String, gives_way: f32| {
            div()
                .flex_shrink(gives_way)
                .min_w_0()
                .truncate()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(text)
        };
        let is_production = tab.panes.iter().any(|pane| pane.is_production);
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(9.0))
            .child(head_name(theme, name))
            .when(is_production, |el| el.child(ui::production_tag(theme)))
            .children(place.map(|place| {
                let place = small(place, 4.0);
                match is_remote {
                    true => place.font_family(self.settings.font_family.clone()),
                    false => place,
                }
            }))
            .children(since.map(|since| small(since, 40.0)))
    }
}

fn head_name(theme: Theme, name: String) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.text_command)
        .child(name)
}

/// What the rows of windows and pages have in common.
fn list_row(theme: Theme, in_front: bool) -> Div {
    div()
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(10.0))
        .px(px(11.0))
        .rounded(ui::CONTROL_RADIUS)
        .cursor_pointer()
        .border_1()
        .map(|el| match in_front {
            true => el.bg(theme.active_tab_bg).border_color(theme.accent_warp),
            false => el
                .bg(theme.app_bg)
                .border_color(theme.border_subtle)
                .hover(move |s| s.bg(theme.hover_bg)),
        })
}

/// Shown under the pointer, in the place of how the window is doing.
fn close_btn(
    theme: Theme,
    id: (&'static str, usize),
    hover: SharedString,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .right(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .size(px(22.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .opacity(0.0)
        .group_hover(hover, |s| s.opacity(1.0))
        .hover(move |s| s.bg(theme.surface_elevated))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon(Icons::CLOSE, px(12.0), theme.text_secondary))
}

/// The line above a part of the list.
fn caption_line(theme: Theme, title: &'static str) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(6.0))
        .pl(px(4.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(title),
        )
}

fn render_doing(theme: Theme, doing: &Doing) -> AnyElement {
    let now = Local::now();
    let line = |color| {
        div()
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(px(11.0))
            .whitespace_nowrap()
            .text_color(color)
    };
    match *doing {
        Doing::Rests(None) => div().into_any_element(),
        Doing::Rests(Some(at)) => line(theme.text_muted)
            .child(clock(at, now))
            .into_any_element(),
        Doing::Finished { ms } => line(theme.accent_green)
            .child(icon(Icons::CHECK, px(12.0), theme.accent_green))
            .child(took(ms))
            .into_any_element(),
        Doing::Failed { exit_code } => line(theme.accent_red)
            .child(format!("退出码 {exit_code}"))
            .into_any_element(),
        Doing::Runs { since } => {
            let secs = (now - since).num_seconds();
            line(theme.accent_warp)
                .child(running_ring(px(12.0), theme.accent_warp, secs))
                .child(elapsed(secs))
                .into_any_element()
        }
        Doing::Lost { is_retrying: true } => line(theme.accent_yellow)
            .child("正在重连")
            .into_any_element(),
        Doing::Lost { is_retrying: false } => {
            line(theme.accent_red).child("已断开").into_any_element()
        }
        Doing::Asks => line(theme.accent_yellow)
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .bg(theme.accent_yellow.opacity(0.18))
            .font_weight(FontWeight::MEDIUM)
            .child("等你批准")
            .into_any_element(),
    }
}

pub(crate) fn page_icon(kind: PageTabKind) -> &'static [u8] {
    match kind {
        PageTabKind::Settings => Icons::SETTINGS,
        PageTabKind::SshManager => Icons::SERVER,
        PageTabKind::Tunnels => Icons::LINK,
        PageTabKind::FleetRun => Icons::LAYERS,
    }
}

/// Where a session on a host is logged in.
fn address_of(pane: &TerminalPane) -> String {
    if let Some(profile) = &pane.ssh_profile {
        return profile.display_address();
    }
    let (user, host) = (pane.session.user(), pane.session.host());
    match user.is_empty() {
        true => host,
        false => format!("{user}@{host}"),
    }
}

fn first_line(command: &str) -> &str {
    let mut lines = command.lines().map(str::trim);
    lines.find(|line| !line.is_empty()).unwrap_or_default()
}

/// How long something has been going on, as a clock counts it.
pub(crate) fn elapsed(secs: i64) -> String {
    let secs = secs.max(0);
    let (hours, minutes, seconds) = (secs / 3600, secs / 60 % 60, secs % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

/// How long something took, in no more detail than anybody wants to know.
pub(crate) fn took(ms: u64) -> String {
    let secs = ms / 1000;
    match secs {
        0 => format!("{:.2}s", ms as f64 / 1000.0),
        1..10 => format!("{:.1}s", ms as f64 / 1000.0),
        10..60 => format!("{secs}s"),
        60..3600 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3600, secs / 60 % 60),
    }
}

/// When something was. The day is only said when that was not today.
pub(crate) fn clock(at: DateTime<Local>, now: DateTime<Local>) -> String {
    let form = match at.date_naive() == now.date_naive() {
        true => "%H:%M",
        false => "%m-%d %H:%M",
    };
    at.format(form).to_string()
}

#[cfg(test)]
mod tests {
    use chrono::{TimeDelta, TimeZone};

    use super::*;

    fn at(hour: u32, minute: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(2026, 12, 22, hour, minute, 0)
            .unwrap()
    }

    fn ran(status: BlockStatus) -> CommandSummary {
        CommandSummary {
            command: "make".into(),
            started_at: at(8, 30),
            status,
        }
    }

    fn doing(last: &CommandSummary, change: impl FnOnce(&mut Facts)) -> Doing {
        let mut facts = Facts {
            in_front: false,
            asks: false,
            lost: None,
            has_news: false,
            last: Some(last),
        };
        change(&mut facts);
        Doing::of(facts)
    }

    #[test]
    fn a_window_tells_what_matters_most_about_it() {
        let running = ran(BlockStatus::Running);
        let since = at(8, 30);
        assert_eq!(doing(&running, |_| {}), Doing::Runs { since });
        // In front as well: the time goes on being counted there.
        assert_eq!(
            doing(&running, |f| f.in_front = true),
            Doing::Runs { since }
        );
        let lost = doing(&running, |f| f.lost = Some(true));
        assert_eq!(lost, Doing::Lost { is_retrying: true });
        let asks = doing(&running, |f| {
            f.lost = Some(false);
            f.asks = true;
        });
        assert_eq!(asks, Doing::Asks);
        assert_eq!(doing(&running, |f| f.last = None), Doing::Rests(None));
    }

    #[test]
    fn what_has_finished_is_said_until_it_was_looked_at() {
        let done = ran(BlockStatus::Completed {
            exit_code: 0,
            duration_ms: 200_000,
        });
        let rests = Doing::Rests(Some(at(8, 30)));
        assert_eq!(
            doing(&done, |f| f.has_news = true),
            Doing::Finished { ms: 200_000 }
        );
        assert_eq!(doing(&done, |_| {}), rests);
        // What has gone wrong stays, except where it can be seen anyway.
        let failed = ran(BlockStatus::Completed {
            exit_code: 2,
            duration_ms: 70,
        });
        assert_eq!(doing(&failed, |_| {}), Doing::Failed { exit_code: 2 });
        assert_eq!(doing(&failed, |f| f.in_front = true), rests);
    }

    #[test]
    fn a_split_window_speaks_for_the_pane_that_needs_somebody() {
        let since = at(8, 30);
        let ranks = [
            Doing::Rests(Some(since)),
            Doing::Finished { ms: 1 },
            Doing::Failed { exit_code: 1 },
            Doing::Runs { since },
            Doing::Lost { is_retrying: false },
            Doing::Asks,
        ]
        .map(|doing| doing.rank());
        assert!(ranks.is_sorted_by(|a, b| a < b));
    }

    #[test]
    fn times_are_as_short_as_they_can_be() {
        assert_eq!(elapsed(-3), "0:00");
        assert_eq!(elapsed(42), "0:42");
        assert_eq!(elapsed(3723), "1:02:03");
        let of = [50, 3_240, 42_900, 200_000, 3_725_000].map(took);
        assert_eq!(of, ["0.05s", "3.2s", "42s", "3m20s", "1h02m"]);
        let now = at(8, 29);
        assert_eq!(clock(at(0, 5), now), "00:05");
        assert_eq!(clock(now - TimeDelta::days(1), now), "12-21 08:29");
    }

    #[test]
    fn only_the_first_line_of_a_command_is_listed() {
        assert_eq!(first_line("\n  cd /srv\n./deploy.sh"), "cd /srv");
        assert_eq!(first_line(" \n"), "");
    }
}
