//! The dedicated Host Manager page (Variant A):
//! - Left fixed navigation sidebar with smart views (全部主机 / 当前在线 / 常用收藏 / 最近连接 / ssh config)
//!   and a searchable hierarchical group tree.
//! - Right focused workspace with wide global search, protocol filter pills, Card Grid (default)
//!   and Compact Table switcher, collapsed "管理" tools dropdown, and "+ 新建主机".
//! - Right slide-over detail & edit drawer opened on host click or creation.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;

use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, MouseButton, MouseDownEvent, SharedString,
    Stateful, deferred, div, prelude::*, px, rgb, svg,
};
use term_ssh::{
    BastionMode, ForwardKind, HostProtocol, MacRdpClient, RdpSettings, SSH_CONFIG_GROUP,
    SshAuthMethod, SshHostGroup, SshHostProfile, VaultStatus, generate_totp_now,
    group_matches_tree, load_totp_secret, vault_status,
};

use crate::host_list::{DEFAULT_GROUP, host_badge};
use crate::host_picks::can_be_picked;
use crate::icons::{Icons, icon, make_tooltip};
use crate::modals::{
    ConfirmState, FormPart, HostFormField, HostFormState, HostPane, HostProtoFilter, HostScope,
    HostSort, HostViewMode, SettingsCategory, SshManagerState, VaultModalKind,
};
use crate::side_panels::ListEdge;
use crate::spaces::parse_hex_rgb;
use crate::text_field::Field;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

/// Widest that a host detail or form grows inside the drawer.
const CONTENT_W: f32 = 1076.0;
const INFO_DRAWER_W: f32 = 392.0;
const FORM_DRAWER_W: f32 = 500.0;
const TOOLBAR_H: f32 = 54.0;
const GRID_CARD_MIN_W: f32 = 256.0;
const GRID_CARD_GAP: f32 = 10.0;

struct HostPageSnapshot {
    all_hosts: Vec<SshHostProfile>,
    groups: Vec<SshHostGroup>,
    visible_hosts: Vec<SshHostProfile>,
    live_ids: HashSet<String>,
    tunnels_by_host: HashMap<String, usize>,
    group_colors: HashMap<String, String>,
    prod_groups: HashSet<String>,
    now_ts: i64,
}

impl WorkspaceView {
    /// Visible hosts on the Host Manager page (used by both rendering and Shift+Click batch picking).
    pub(crate) fn ssh_page_visible_hosts(&self) -> Vec<SshHostProfile> {
        let all = self.host_store.read().all_hosts();
        let live: HashSet<String> = self
            .live_host_ids()
            .into_iter()
            .map(str::to_string)
            .collect();
        ssh_page_visible_hosts_from(&all, &self.ssh_manager, &live)
    }

    pub fn render_ssh_manager_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let snap = self.host_page_snapshot();

        let nav_w = self.ssh_nav_w();
        let drawer_w = match state.pane {
            HostPane::Closed => 0.0,
            HostPane::Info => INFO_DRAWER_W.min(self.area_w() * 0.44),
            HostPane::Form => FORM_DRAWER_W.min(self.area_w() * 0.54),
        };
        let canvas_w = (self.area_w() - nav_w - drawer_w - 44.0).max(240.0);

        let new_group_popover = state.new_group_open.then(|| {
            deferred(
                div()
                    .id("host-new-group-backdrop")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.ssh_manager.new_group_open = false;
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(164.0))
                            .left(px(16.0))
                            .w(px(320.0))
                            .occlude()
                            .shadow(theme.modal_shadows())
                            .child(self.render_group_form(cx)),
                    ),
            )
        });

        let tools_popover = state.tools_menu_open.then(|| {
            deferred(
                div()
                    .id("host-tools-backdrop")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.ssh_manager.tools_menu_open = false;
                            cx.notify();
                        }),
                    )
                    .child(self.render_tools_dropdown(cx)),
            )
        });

        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(theme.app_bg)
            .child(self.render_nav_sidebar(nav_w, &snap, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .child(self.render_variant_a_toolbar(cx))
                    .children(self.render_host_notice(cx))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(self.render_main_host_workspace(canvas_w, &snap, cx))
                            .when(drawer_w > 0.0, |el| {
                                el.child(self.render_host_drawer(drawer_w, cx))
                            }),
                    ),
            )
            .children(new_group_popover)
            .children(tools_popover)
    }

    fn host_page_snapshot(&self) -> HostPageSnapshot {
        let (all_hosts, groups) = {
            let store = self.host_store.read();
            (store.all_hosts(), store.groups().to_vec())
        };
        let live_ids: HashSet<String> = self
            .live_host_ids()
            .into_iter()
            .map(str::to_string)
            .collect();
        let visible_hosts = ssh_page_visible_hosts_from(&all_hosts, &self.ssh_manager, &live_ids);
        let mut tunnels_by_host: HashMap<String, usize> = HashMap::new();
        for snap in self.shared.tunnel_daemon.snapshots() {
            *tunnels_by_host.entry(snap.host_id).or_default() += 1;
        }
        let mut group_colors = HashMap::with_capacity(groups.len() + 1);
        let mut prod_groups = HashSet::new();
        for g in &groups {
            group_colors.insert(g.name.clone(), g.color_hex.clone());
            if g.is_production {
                prod_groups.insert(g.name.clone());
            }
        }
        group_colors.insert(SSH_CONFIG_GROUP.into(), "#2aa198".into());
        let now_ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        HostPageSnapshot {
            all_hosts,
            groups,
            visible_hosts,
            live_ids,
            tunnels_by_host,
            group_colors,
            prod_groups,
            now_ts,
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Left Resizable Navigation Sidebar (2x2 Smart Tiles + Spacious Hierarchical Group Tree)
    // ---------------------------------------------------------------------------------------------

    fn render_nav_sidebar(
        &self,
        width: f32,
        snap: &HostPageSnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let searching = !state.search.trim().is_empty();
        let mono = self.settings.font_family.clone();

        let total_count = snap.all_hosts.len();
        let online_count = snap
            .all_hosts
            .iter()
            .filter(|h| snap.live_ids.contains(&h.id))
            .count();
        let fav_count = snap.all_hosts.iter().filter(|h| h.favorite).count();
        let recent_count = snap
            .all_hosts
            .iter()
            .filter(|h| state.last_visit_of(h).is_some())
            .count();
        let config_count = snap.all_hosts.iter().filter(|h| h.from_ssh_config).count();

        let smart_tile = |id: &'static str,
                          scope: HostScope,
                          leading: AnyElement,
                          label: &'static str,
                          count: usize,
                          highlight_green: bool,
                          cx: &mut Context<Self>| {
            let active = !searching && state.scope == scope;
            let num_font = mono.clone();
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .h(px(36.0))
                .px(px(10.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .border_1()
                .text_size(px(12.0))
                .map(|el| match active {
                    true => el
                        .bg(theme.chosen_bg)
                        .border_color(theme.accent_warp)
                        .text_color(theme.chosen_text)
                        .font_weight(FontWeight::SEMIBOLD),
                    false => el
                        .bg(theme.card_bg)
                        .border_color(theme.border_subtle)
                        .text_color(theme.text_primary)
                        .font_weight(FontWeight::MEDIUM)
                        .hover(move |s| s.bg(theme.hover_bg).border_color(theme.border_strong)),
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.ssh_manager.scope = scope.clone();
                        this.ssh_manager.search.clear();
                        this.ssh_manager.search_focused = false;
                        this.ssh_manager.group_filter_focused = false;
                        this.ssh_manager.tools_menu_open = false;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .min_w_0()
                        .child(leading)
                        .child(div().min_w_0().truncate().child(label)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(num_font)
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .map(|el| {
                            if highlight_green && count > 0 && !active {
                                el.text_color(theme.accent_green)
                            } else if active {
                                el.text_color(theme.chosen_text)
                            } else {
                                el.text_color(theme.text_muted)
                            }
                        })
                        .child(count.to_string()),
                )
        };

        let all_tile = smart_tile(
            "nav-scope-all",
            HostScope::All,
            icon(
                Icons::SERVER,
                px(13.0),
                if !searching && state.scope == HostScope::All {
                    theme.chosen_text
                } else {
                    theme.accent_warp
                },
            )
            .into_any_element(),
            "全部主机",
            total_count,
            false,
            cx,
        );
        let fav_tile = smart_tile(
            "nav-scope-fav",
            HostScope::Favorites,
            icon(
                if fav_count > 0 {
                    Icons::STAR_FILLED
                } else {
                    Icons::STAR
                },
                px(13.0),
                if fav_count > 0 {
                    star_gold(theme)
                } else {
                    theme.text_muted
                },
            )
            .into_any_element(),
            "常用收藏",
            fav_count,
            false,
            cx,
        );
        let online_tile = smart_tile(
            "nav-scope-online",
            HostScope::Online,
            div()
                .w(px(13.0))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::dot(
                    7.5,
                    if online_count > 0 {
                        theme.accent_green
                    } else {
                        theme.border_strong
                    },
                ))
                .into_any_element(),
            "当前在线",
            online_count,
            true,
            cx,
        );
        let recent_tile = smart_tile(
            "nav-scope-recent",
            HostScope::Recent,
            icon(
                Icons::CLOCK,
                px(13.0),
                if !searching && state.scope == HostScope::Recent {
                    theme.chosen_text
                } else {
                    theme.text_secondary
                },
            )
            .into_any_element(),
            "最近连接",
            recent_count,
            false,
            cx,
        );
        let show_config = config_count > 0 || state.scope == HostScope::SshConfig;
        let config_row = show_config.then(|| {
            smart_tile(
                "nav-scope-config",
                HostScope::SshConfig,
                icon(
                    Icons::FILE_TEXT,
                    px(13.0),
                    if !searching && state.scope == HostScope::SshConfig {
                        theme.chosen_text
                    } else {
                        theme.accent_cyan
                    },
                )
                .into_any_element(),
                "~/.ssh/config",
                config_count,
                false,
                cx,
            )
            .h(px(31.0))
        });

        // Visible stored groups (exclude unused default group unless selected).
        let stored_groups: Vec<SshHostGroup> = snap
            .groups
            .iter()
            .filter(|g| {
                g.name != DEFAULT_GROUP
                    || state.scope == HostScope::Group(DEFAULT_GROUP.into())
                    || snap
                        .all_hosts
                        .iter()
                        .any(|h| group_matches_tree(&h.group, &g.name))
            })
            .cloned()
            .collect();
        let total_groups = stored_groups.len();
        let nav_groups = visible_nav_groups(
            &stored_groups,
            &state.group_filter,
            &state.nav_folded_groups,
        );

        let any_has_children = nav_groups.iter().any(|(_, has_children)| *has_children);
        let group_rows: Vec<AnyElement> = nav_groups
            .into_iter()
            .enumerate()
            .map(|(i, (group, has_children))| {
                let count = snap
                    .all_hosts
                    .iter()
                    .filter(|h| group_matches_tree(&h.group, &group.name))
                    .count();
                let depth = group.depth();
                let is_sub = depth > 0;
                let active = !searching && state.scope == HostScope::Group(group.name.clone());
                let is_folded = state.nav_folded_groups.contains(&group.name);
                let hover: SharedString = format!("nav-group-row-{i}").into();
                let select_name = group.name.clone();
                let toggle_name = group.name.clone();
                let add_name = group.name.clone();
                let menu_group = group.clone();
                let count_font = mono.clone();
                let dot_color = rgb(parse_hex_rgb(&group.color_hex, 0x268bd2));

                let row = div()
                    .id(("nav-group", i))
                    .group(hover.clone())
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .h(px(if is_sub { 31.0 } else { 34.0 }))
                    .px(px(9.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .text_size(px(if is_sub { 12.5 } else { 13.0 }))
                    .map(|el| match active {
                        true => el
                            .bg(theme.chosen_bg)
                            .text_color(theme.chosen_text)
                            .font_weight(FontWeight::SEMIBOLD),
                        false => el
                            .text_color(if is_sub {
                                theme.text_secondary
                            } else {
                                theme.text_primary
                            })
                            .when(!is_sub, |s| s.font_weight(FontWeight::MEDIUM))
                            .hover(move |s| s.bg(theme.hover_bg).text_color(theme.text_command)),
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.ssh_manager.scope = HostScope::Group(select_name.clone());
                            this.ssh_manager.search.clear();
                            this.ssh_manager.search_focused = false;
                            this.ssh_manager.group_filter_focused = false;
                            this.ssh_manager.tools_menu_open = false;
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev, _, cx| {
                            this.open_group_menu(&menu_group, ev, cx);
                        }),
                    )
                    .children(match (is_sub, has_children, any_has_children) {
                        (_, true, _) => Some(
                            div()
                                .id(("nav-group-fold", i))
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .size(px(if is_sub { 14.0 } else { 16.0 }))
                                .rounded(px(4.0))
                                .hover(move |s| s.bg(theme.border_subtle))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.ssh_manager.toggle_nav_group(&toggle_name);
                                        cx.notify();
                                    }),
                                )
                                .child(icon(
                                    if is_folded {
                                        Icons::CHEVRON_RIGHT
                                    } else {
                                        Icons::CHEVRON_DOWN
                                    },
                                    px(if is_sub { 11.0 } else { 11.5 }),
                                    theme.text_muted,
                                ))
                                .into_any_element(),
                        ),
                        (false, false, true) => {
                            Some(div().w(px(16.0)).flex_shrink_0().into_any_element())
                        }
                        _ => None,
                    })
                    .child(ui::dot(if is_sub { 7.0 } else { 8.5 }, dot_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(group.leaf_name().to_string()),
                    )
                    .when(group.is_production && !is_sub, |el| {
                        el.child(ui::production_tag(theme))
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(5.0))
                            .font_family(count_font)
                            .text_size(px(11.0))
                            .map(|el| match active {
                                true => el
                                    .bg(theme.accent_warp.opacity(0.14))
                                    .text_color(theme.chosen_text),
                                false if !is_sub => {
                                    el.bg(theme.surface_elevated).text_color(theme.text_muted)
                                }
                                false => el.text_color(theme.text_muted),
                            })
                            .group_hover(hover.clone(), |s| s.opacity(0.0))
                            .child(count.to_string()),
                    )
                    .child(
                        div()
                            .id(("nav-group-add", i))
                            .absolute()
                            .right(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(22.0))
                            .rounded(px(5.0))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .opacity(0.0)
                            .group_hover(hover, |s| s.opacity(1.0))
                            .hover(move |s| s.bg(theme.chosen_bg).border_color(theme.accent_warp))
                            .tooltip(make_tooltip(
                                format!("在「{}」新建主机", group.leaf_name()),
                                theme,
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.ssh_manager.scope = HostScope::Group(add_name.clone());
                                    this.new_host_in_group(&add_name, cx);
                                }),
                            )
                            .child(icon(Icons::PLUS, px(11.5), theme.accent_warp)),
                    );

                if is_sub {
                    div()
                        .ml(px(17.0 + ((depth - 1) as f32) * 14.0))
                        .pl(px(9.0))
                        .border_l_1()
                        .border_color(theme.border_strong.opacity(0.55))
                        .child(row)
                        .into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect();

        let group_filter_active = self.focused_field() == Some(Field::HostGroupFilter);
        let has_group_filter = !state.group_filter.trim().is_empty();

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border_subtle)
            // Top 2x2 Smart Overview Tiles
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .p(px(12.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .grid()
                            .grid_cols(2)
                            .gap(px(6.0))
                            .child(all_tile)
                            .child(fav_tile)
                            .child(online_tile)
                            .child(recent_tile),
                    )
                    .children(config_row),
            )
            // Group tree section header + quick filter
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .pt(px(11.0))
                    .pb(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_secondary)
                                            .child("资产分组"),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono)
                                            .text_size(px(11.0))
                                            .text_color(theme.text_muted)
                                            .child(format!("({total_groups})")),
                                    ),
                            )
                            .child(
                                ui::row_action(
                                    theme,
                                    "nav-new-group",
                                    "+ 新建分组",
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        let st = &mut this.ssh_manager;
                                        st.new_group_open = !st.new_group_open;
                                        st.new_group_parent = None;
                                        st.search_focused = false;
                                        st.group_filter_focused = false;
                                        st.tools_menu_open = false;
                                        cx.notify();
                                    }),
                                )
                                .h(px(23.0))
                                .px(px(8.0)),
                            ),
                    )
                    .child(
                        ui::input_box(theme, group_filter_active)
                            .id("host-group-filter")
                            .h(px(31.0))
                            .px(px(9.0))
                            .gap(px(6.0))
                            .bg(theme.card_bg)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.leave_side_inputs(cx);
                                    this.ssh_manager.group_filter_focused = true;
                                    cx.notify();
                                }),
                            )
                            .child(icon(Icons::SEARCH, px(12.0), theme.text_muted))
                            .child(self.render_field(
                                Field::HostGroupFilter,
                                &state.group_filter,
                                "快速筛选分组…",
                                13.0,
                                cx,
                            ))
                            .when(has_group_filter, |el| {
                                el.child(
                                    div()
                                        .id("clear-group-filter")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(16.0))
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(theme.hover_bg))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.ssh_manager.group_filter.clear();
                                                cx.notify();
                                            }),
                                        )
                                        .child(icon(Icons::CLOSE, px(10.0), theme.text_muted)),
                                )
                            }),
                    ),
            )
            // Scrollable spacious group tree
            .child(
                div()
                    .id("host-nav-groups")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(10.0))
                    .pb(px(14.0))
                    .gap(px(2.0))
                    .children(group_rows)
                    .when(has_group_filter && total_groups > 0, |el| {
                        let any_match = !visible_nav_groups(
                            &stored_groups,
                            &state.group_filter,
                            &state.nav_folded_groups,
                        )
                        .is_empty();
                        el.when(!any_match, |el| {
                            el.child(
                                div()
                                    .px_3()
                                    .py_4()
                                    .text_center()
                                    .text_size(px(12.0))
                                    .text_color(theme.text_muted)
                                    .child("没有匹配的分组"),
                            )
                        })
                    }),
            )
            .child(self.render_list_edge(ListEdge::SshNav, cx))
    }

    // ---------------------------------------------------------------------------------------------
    // Top Toolbar (Search + Protocol + View Toggle + 管理 Dropdown + 新建主机)
    // ---------------------------------------------------------------------------------------------

    fn render_variant_a_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let has_search = !state.search.trim().is_empty();
        let is_tight = self.area_w() < 1080.0;

        let search_box = ui::input_box(theme, self.is_searching_hosts())
            .id("host-global-search")
            .flex_1()
            .min_w(px(150.0))
            .max_w(px(420.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.leave_side_inputs(cx);
                    this.mcp_port_focused = false;
                    this.ssh_agent_socket_focused = false;
                    this.audit_search_focused = false;
                    this.ssh_manager.search_focused = true;
                    cx.notify();
                }),
            )
            .child(icon(Icons::SEARCH, px(13.0), theme.text_muted))
            .child(self.render_field(
                Field::HostQuery,
                &state.search,
                "全局搜索主机名、IP、分组、备注…",
                14.0,
                cx,
            ))
            .when(has_search, |el| {
                el.child(
                    div()
                        .id("clear-host-search")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(18.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(theme.hover_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.ssh_manager.search.clear();
                                cx.notify();
                            }),
                        )
                        .child(icon(Icons::CLOSE, px(10.5), theme.text_muted)),
                )
            });

        let proto_pills = ui::segmented(theme)
            .h(px(32.0))
            .children(HostProtoFilter::ALL.map(|proto| {
                ui::segment(
                    theme,
                    ("host-proto", proto as usize),
                    proto.label(),
                    state.proto_filter == proto,
                    cx.listener(move |this, _, _, cx| {
                        this.ssh_manager.proto_filter = proto;
                        cx.notify();
                    }),
                )
                .px(px(if is_tight { 8.0 } else { 10.0 }))
            }));

        let view_switcher = ui::segmented(theme)
            .h(px(32.0))
            .child(view_mode_btn(
                theme,
                "host-view-cards",
                Icons::GRID,
                "卡片视图",
                state.view_mode == HostViewMode::Cards,
                cx.listener(|this, _, _, cx| {
                    this.ssh_manager.view_mode = HostViewMode::Cards;
                    cx.notify();
                }),
            ))
            .child(view_mode_btn(
                theme,
                "host-view-table",
                Icons::LIST,
                "列表视图",
                state.view_mode == HostViewMode::Table,
                cx.listener(|this, _, _, cx| {
                    this.ssh_manager.view_mode = HostViewMode::Table;
                    cx.notify();
                }),
            ));

        let manage_btn = ui::secondary_icon_btn(
            theme,
            "hosts-tools-menu",
            Icons::MORE,
            "管理",
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.ssh_manager.new_group_open = false;
                this.ssh_manager.tools_menu_open = !this.ssh_manager.tools_menu_open;
                cx.notify();
            }),
        )
        .when(state.tools_menu_open, |el| {
            el.bg(theme.chosen_bg)
                .border_color(theme.accent_warp)
                .text_color(theme.chosen_text)
        })
        .child(icon(Icons::CHEVRON_DOWN, px(11.0), theme.text_muted));

        let new_host_btn = ui::primary_icon_btn(
            theme,
            "hosts-new",
            Icons::PLUS,
            "新建主机",
            cx.listener(|this, _, _, cx| {
                this.ssh_manager.tools_menu_open = false;
                this.ssh_manager_new_host(cx);
            }),
        );

        toolbar(theme)
            .px(px(20.0))
            .gap(px(10.0))
            .child(search_box)
            .child(proto_pills)
            .child(div().flex_1())
            .child(view_switcher)
            .child(manage_btn)
            .child(new_host_btn)
    }

    fn render_tools_dropdown(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        type OnClick = fn(&mut WorkspaceView, &mut Context<WorkspaceView>);
        let theme = self.theme;
        let (vault_label, on_vault): (&'static str, OnClick) = match vault_status() {
            VaultStatus::Unprotected => ("设置保险库主密码", |this, cx| {
                this.open_vault_modal(VaultModalKind::SetMasterPassword, cx);
            }),
            VaultStatus::Unlocked => ("修改保险库主密码", |this, cx| {
                this.open_vault_modal(VaultModalKind::ChangeMasterPassword, cx);
            }),
            VaultStatus::Locked => ("解锁保险库", |this, cx| {
                this.open_vault_modal(
                    VaultModalKind::Unlock {
                        pending_connect: None,
                        hint: None,
                    },
                    cx,
                );
            }),
        };

        let item = |id: &'static str,
                    svg_data: &'static [u8],
                    label: &'static str,
                    action: OnClick,
                    cx: &mut Context<Self>| {
            ui::choice_row(theme, id, false)
                .h(px(30.0))
                .px(px(9.0))
                .gap(px(8.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ssh_manager.tools_menu_open = false;
                        action(this, cx);
                    }),
                )
                .child(icon(svg_data, px(13.0), theme.text_secondary))
                .child(label)
        };

        div()
            .absolute()
            .top(px(TOOLBAR_H - 4.0))
            .right(px(124.0))
            .w(px(214.0))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                ui::menu(theme)
                    .child(item(
                        "tool-keys",
                        Icons::KEY,
                        "密钥与 SSH Agent",
                        |this, cx| this.open_settings_tab(Some(SettingsCategory::Keys), cx),
                        cx,
                    ))
                    .child(item("tool-vault", Icons::LOCK, vault_label, on_vault, cx))
                    .child(ui::menu_divider(theme))
                    .child(item(
                        "tool-import",
                        Icons::DOWNLOAD,
                        "导入主机",
                        |this, cx| this.prompt_import_ssh_hosts(cx),
                        cx,
                    ))
                    .child(item(
                        "tool-backup",
                        Icons::UPLOAD,
                        "导出加密备份",
                        |this, cx| this.prompt_export_encrypted_backup(cx),
                        cx,
                    ))
                    .child(item(
                        "tool-export",
                        Icons::FILE,
                        "导出 SSH Config",
                        |this, cx| this.prompt_export_ssh_hosts(false, cx),
                        cx,
                    ))
                    .child(ui::menu_divider(theme))
                    .child(item(
                        "tool-reload-cfg",
                        Icons::REFRESH,
                        "重新读取 ~/.ssh/config",
                        |this, cx| {
                            this.host_store.write().reload_ssh_config();
                            this.show_toast("已重新读取 ~/.ssh/config", cx);
                            cx.notify();
                        },
                        cx,
                    )),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // Right Main Workspace (Subheader + Card Grid / Compact Table + Batch Picks Bar)
    // ---------------------------------------------------------------------------------------------

    fn render_main_host_workspace(
        &self,
        canvas_w: f32,
        snap: &HostPageSnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let is_empty = snap.visible_hosts.is_empty();

        let body: AnyElement = if is_empty {
            self.render_workspace_empty(cx).into_any_element()
        } else {
            match state.view_mode {
                HostViewMode::Cards => self
                    .render_host_card_grid(canvas_w, snap, cx)
                    .into_any_element(),
                HostViewMode::Table => self
                    .render_host_table(canvas_w, snap, cx)
                    .into_any_element(),
            }
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .child(self.render_scope_subheader(snap, cx))
            .child(
                div()
                    .id("host-main-canvas")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .px(px(20.0))
                    .pb(px(24.0))
                    .child(body),
            )
            .children(self.render_picks_bar(true, cx).map(|bar| {
                div()
                    .flex_shrink_0()
                    .px(px(20.0))
                    .py(px(10.0))
                    .bg(theme.sidebar_bg)
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(bar)
            }))
    }

    fn render_scope_subheader(
        &self,
        snap: &HostPageSnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let query = state.search.trim();
        let count = snap.visible_hosts.len();

        let (leading, title, is_prod_group): (Option<AnyElement>, String, bool) = if !query
            .is_empty()
        {
            (
                Some(icon(Icons::SEARCH, px(14.0), theme.accent_warp).into_any_element()),
                format!("搜索「{query}」"),
                false,
            )
        } else {
            match &state.scope {
                HostScope::All => (None, "全部主机".into(), false),
                HostScope::Online => (
                    Some(ui::dot(8.0, theme.accent_green).into_any_element()),
                    "当前在线".into(),
                    false,
                ),
                HostScope::Favorites => (
                    Some(icon(Icons::STAR_FILLED, px(14.0), star_gold(theme)).into_any_element()),
                    "常用收藏".into(),
                    false,
                ),
                HostScope::Recent => (
                    Some(icon(Icons::CLOCK, px(14.0), theme.text_secondary).into_any_element()),
                    "最近连接".into(),
                    false,
                ),
                HostScope::SshConfig => (
                    Some(icon(Icons::FILE_TEXT, px(14.0), theme.accent_cyan).into_any_element()),
                    "~/.ssh/config".into(),
                    false,
                ),
                HostScope::Group(name) => {
                    let hex = snap
                        .group_colors
                        .get(name)
                        .map(String::as_str)
                        .unwrap_or("#268bd2");
                    let dot = ui::dot(8.0, rgb(parse_hex_rgb(hex, 0x268bd2))).into_any_element();
                    let is_prod = snap
                        .prod_groups
                        .iter()
                        .any(|pg| group_matches_tree(name, pg));
                    (Some(dot), name.replace('/', " / "), is_prod)
                }
            }
        };

        let group_connect_btn = match &state.scope {
            HostScope::Group(name) if query.is_empty() && count > 0 => {
                let opened = name.clone();
                Some(
                    ui::row_action(
                        theme,
                        "scope-connect-all",
                        "全部连接",
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_host_group_in_space(&opened, cx);
                        }),
                    )
                    .text_color(theme.accent_warp)
                    .tooltip(make_tooltip(
                        format!("批量连接该分组的 {count} 台主机"),
                        theme,
                    )),
                )
            }
            _ => None,
        };

        let reload_cfg_btn = (query.is_empty() && state.scope == HostScope::SshConfig).then(|| {
            ui::row_action(
                theme,
                "scope-reload-ssh-config",
                "重新读取",
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.host_store.write().reload_ssh_config();
                    this.show_toast("已重新读取 ~/.ssh/config", cx);
                    cx.notify();
                }),
            )
        });

        let sort_bar = ui::segmented(theme)
            .h(px(26.0))
            .children(HostSort::ALL.map(|sort| {
                ui::segment(
                    theme,
                    ("host-sort", sort as usize),
                    sort.label(),
                    state.sort == sort,
                    cx.listener(move |this, _, _, cx| {
                        this.ssh_manager.sort = sort;
                        cx.notify();
                    }),
                )
                .px(px(8.0))
                .text_size(px(11.0))
            }));

        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .px(px(20.0))
            .pt(px(14.0))
            .pb(px(11.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .flex_1()
                    .children(leading)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(title),
                    )
                    .when(is_prod_group, |el| el.child(ui::production_tag(theme)))
                    .child(ui::tag(
                        format!("{count} 台"),
                        theme.surface_elevated,
                        theme.text_secondary,
                    ))
                    .when(!query.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child("跨全部分组"),
                        )
                        .child(ui::row_action(
                            theme,
                            "subheader-clear-search",
                            "清除搜索",
                            cx.listener(|this, _, _, cx| {
                                this.ssh_manager.search.clear();
                                cx.notify();
                            }),
                        ))
                    })
                    .children(group_connect_btn)
                    .children(reload_cfg_btn),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(8.0))
                    .child(sort_bar),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // Compact Two-Line Card Grid View (Default — 68px high, 4+ cols, hover quick actions)
    // ---------------------------------------------------------------------------------------------

    fn render_host_card_grid(
        &self,
        canvas_w: f32,
        snap: &HostPageSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let cols = ((canvas_w + GRID_CARD_GAP) / (GRID_CARD_MIN_W + GRID_CARD_GAP))
            .floor()
            .clamp(1.0, 6.0) as u16;
        let cards: Vec<AnyElement> = snap
            .visible_hosts
            .iter()
            .enumerate()
            .map(|(i, host)| {
                self.render_variant_a_card(i, host, snap, cx)
                    .into_any_element()
            })
            .collect();

        div()
            .grid()
            .grid_cols(cols)
            .gap(px(GRID_CARD_GAP))
            .children(cards)
    }

    fn render_variant_a_card(
        &self,
        i: usize,
        host: &SshHostProfile,
        snap: &HostPageSnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let is_live = snap.live_ids.contains(&host.id);
        let is_rdp = host.protocol == HostProtocol::Rdp;
        let is_bastion = !is_rdp && host.bastion_mode != BastionMode::Direct;
        let is_own = can_be_picked(host);
        let is_picking = self.is_picking();
        let is_ticked = is_picking && state.picks.has(&host.id);
        let is_chosen = !is_picking
            && state.pane != HostPane::Closed
            && state.selected_id.as_deref() == Some(host.id.as_str());
        let has_menu = self.has_host_menu(&host.id);
        let is_prod = is_profile_production(host, &snap.prod_groups);
        let tunnel_count = snap.tunnels_by_host.get(&host.id).copied().unwrap_or(0);
        let recent_label = state
            .last_visit_of(host)
            .map(|ts| format_relative_visit(ts, snap.now_ts));

        let hover: SharedString = format!("va-card-{i}").into();
        let group_hex = snap
            .group_colors
            .get(&host.group)
            .map(String::as_str)
            .unwrap_or("#268bd2");
        let group_leaf = display_group_leaf(&host.group);

        // 34x34 Protocol Color Tile + Live Green Corner Dot
        let (tile_bg, tile_fg, tile_svg) = if is_rdp {
            (
                theme.accent_purple.opacity(0.15),
                theme.accent_purple,
                Icons::MONITOR,
            )
        } else if is_bastion {
            (
                theme.accent_cyan.opacity(0.16),
                theme.accent_cyan,
                Icons::SHIELD,
            )
        } else {
            (theme.chosen_bg, theme.chosen_text, Icons::TERMINAL)
        };
        let proto_tile = div()
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(34.0))
            .rounded(px(8.5))
            .bg(tile_bg)
            .child(icon(tile_svg, px(15.0), tile_fg))
            .when(is_live, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(-2.5))
                        .right(px(-2.5))
                        .size(px(9.5))
                        .rounded_full()
                        .bg(theme.accent_green)
                        .border_2()
                        .border_color(theme.card_bg),
                )
            });

        let leading: AnyElement = if is_own {
            let pick_host = host.clone();
            self.tickable(
                ("va-card-tick", i),
                hover.clone(),
                proto_tile,
                ui::checkbox(theme, is_ticked),
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.leave_side_inputs(cx);
                    match ev.modifiers.shift {
                        true => {
                            this.pick_with_click(&pick_host, &ev.modifiers, cx);
                        }
                        false => this.toggle_pick(&pick_host, cx),
                    }
                }),
            )
            .into_any_element()
        } else {
            proto_tile.into_any_element()
        };

        let is_fav = host.favorite;
        let fav_id = host.id.clone();
        let star_btn = div()
            .id(("va-card-fav", i))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(22.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg))
            .tooltip(make_tooltip(
                if is_fav {
                    "取消收藏"
                } else {
                    "加入常用收藏"
                },
                theme,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_host_favorite(&fav_id, cx);
                }),
            )
            .child(
                div()
                    .when(!is_fav, |el| {
                        el.opacity(0.35)
                            .group_hover(hover.clone(), |s| s.opacity(0.95))
                    })
                    .child(icon(
                        if is_fav {
                            Icons::STAR_FILLED
                        } else {
                            Icons::STAR
                        },
                        px(13.0),
                        if is_fav {
                            star_gold(theme)
                        } else {
                            theme.text_muted
                        },
                    )),
            );

        let pressed = host.clone();
        let menu_host = host.clone();
        let copy_addr = host.host.clone();
        let files_host = host.clone();
        let connect_host = host.clone();

        div()
            .id(("va-card", i))
            .group(hover.clone())
            .relative()
            .flex()
            .items_start()
            .gap(px(10.0))
            .min_w_0()
            .h(px(76.0))
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(11.0))
            .cursor_pointer()
            .bg(theme.card_bg)
            .border_1()
            .shadow(theme.card_shadow())
            .map(|el| {
                if is_ticked {
                    el.bg(theme.chosen_bg).border_color(theme.accent_warp)
                } else if is_chosen {
                    el.border_color(theme.accent_warp)
                } else if has_menu {
                    el.border_color(theme.border_strong)
                } else {
                    el.border_color(theme.border_subtle)
                        .hover(move |s| s.border_color(theme.border_strong))
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.leave_side_inputs(cx);
                    if this.pick_with_click(&pressed, &ev.modifiers, cx) {
                        return;
                    }
                    if ev.click_count == 2 {
                        this.connect_from_page(pressed.clone(), cx);
                    } else {
                        this.ssh_manager.picks.go_on_from(&pressed.id);
                        this.ssh_manager_select_host(pressed.clone(), cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev, _, cx| this.open_host_menu(&menu_host, ev, cx)),
            )
            .child(div().pt(px(2.0)).child(leading))
            // Full-width content stack: Title+Star, Monospace Address, Subtle Group Meta
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    // Row 1: Host Name (gets full width!) + Badges + Star
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .min_w_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_command)
                                    .child(host.name.clone()),
                            )
                            .when(is_prod, |el| el.child(ui::production_tag(theme)))
                            .children(host_badge(theme, host))
                            .child(star_btn),
                    )
                    // Row 2: Unobstructed Monospace Address
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(self.settings.font_family.clone())
                            .text_size(px(11.5))
                            .text_color(theme.text_secondary)
                            .child(host.display_address()),
                    )
                    // Row 3: Subtle Group Dot + Group Name + Tunnel/Recent (replaced by actions on hover)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .min_w_0()
                            .when(!is_picking, |el| {
                                el.group_hover(hover.clone(), |s| s.opacity(0.18))
                            })
                            .child(ui::dot(5.5, rgb(parse_hex_rgb(group_hex, 0x268bd2))))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(theme.text_muted)
                                    .child(group_leaf),
                            )
                            .when(tunnel_count > 0, |el| {
                                el.child(
                                    div()
                                        .id(("va-card-tunnel", i))
                                        .flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(px(2.5))
                                        .px(px(4.5))
                                        .rounded(px(3.5))
                                        .bg(theme.accent_green.opacity(0.14))
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.accent_green)
                                        .tooltip(make_tooltip(
                                            format!("{tunnel_count} 条常驻隧道运行中"),
                                            theme,
                                        ))
                                        .child(icon(Icons::LINK, px(9.5), theme.accent_green))
                                        .child(tunnel_count.to_string()),
                                )
                            })
                            .when(tunnel_count == 0, |el| {
                                el.when_some(recent_label, |el, rel| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(10.5))
                                            .text_color(theme.text_muted)
                                            .child(format!("· {rel}")),
                                    )
                                })
                            }),
                    ),
            )
            // Bottom-Right Hover Quick Actions (never hides Host Name, Star, or IP!)
            .when(!is_picking, |el| {
                el.child(
                    div()
                        .absolute()
                        .right(px(8.0))
                        .bottom(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(2.5))
                        .pl(px(6.0))
                        .rounded(px(6.0))
                        .bg(theme.card_bg)
                        .opacity(0.0)
                        .group_hover(hover, |s| s.opacity(1.0))
                        .child(ui::icon_btn(
                            theme,
                            format!("va-card-copy-{i}"),
                            Icons::COPY,
                            "复制地址",
                            false,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.copy_text(copy_addr.clone(), "已复制地址", cx);
                            }),
                        ))
                        .when(!is_rdp, |el| {
                            el.child(ui::icon_btn(
                                theme,
                                format!("va-card-sftp-{i}"),
                                Icons::FOLDER,
                                "打开 SFTP 文件",
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.open_files_of(files_host.clone(), cx);
                                }),
                            ))
                        })
                        .child(
                            div()
                                .id(("va-card-connect", i))
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .h(px(22.0))
                                .px(px(9.0))
                                .rounded(px(5.5))
                                .cursor_pointer()
                                .bg(theme.accent_fill)
                                .hover(|s| s.opacity(0.9))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.connect_from_page(connect_host.clone(), cx);
                                    }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.accent_fg)
                                        .child("连接"),
                                ),
                        ),
                )
            })
    }

    // ---------------------------------------------------------------------------------------------
    // Compact Table View (1-click toggle)
    // ---------------------------------------------------------------------------------------------

    fn render_host_table(
        &self,
        canvas_w: f32,
        snap: &HostPageSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let show_recent = canvas_w >= 760.0;
        let show_group = canvas_w >= 610.0;
        let show_proto = canvas_w >= 500.0;

        let header = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(33.0))
            .px(px(12.0))
            .bg(theme.sidebar_bg)
            .border_b_1()
            .border_color(theme.border_subtle)
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.text_muted)
            .child(div().w(px(24.0)).flex_shrink_0())
            .child(div().flex_1().min_w(px(130.0)).child("主机名称"))
            .child(div().w(px(210.0)).flex_shrink_0().child("地址"))
            .when(show_proto, |el| {
                el.child(div().w(px(74.0)).flex_shrink_0().child("协议"))
            })
            .when(show_group, |el| {
                el.child(div().w(px(130.0)).flex_shrink_0().child("分组"))
            })
            .when(show_recent, |el| {
                el.child(div().w(px(76.0)).flex_shrink_0().child("最近使用"))
            })
            .child(
                div()
                    .w(px(116.0))
                    .flex_shrink_0()
                    .text_right()
                    .child("操作"),
            );

        let total = snap.visible_hosts.len();
        let rows: Vec<AnyElement> = snap
            .visible_hosts
            .iter()
            .enumerate()
            .map(|(i, host)| {
                self.render_table_row(
                    i,
                    i + 1 == total,
                    host,
                    snap,
                    show_proto,
                    show_group,
                    show_recent,
                    cx,
                )
                .into_any_element()
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(10.0))
            .bg(theme.card_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .shadow(theme.card_shadow())
            .overflow_hidden()
            .child(header)
            .children(rows)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_table_row(
        &self,
        i: usize,
        is_last: bool,
        host: &SshHostProfile,
        snap: &HostPageSnapshot,
        show_proto: bool,
        show_group: bool,
        show_recent: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let is_live = snap.live_ids.contains(&host.id);
        let is_rdp = host.protocol == HostProtocol::Rdp;
        let is_own = can_be_picked(host);
        let is_picking = self.is_picking();
        let is_ticked = is_picking && state.picks.has(&host.id);
        let is_chosen = !is_picking
            && state.pane != HostPane::Closed
            && state.selected_id.as_deref() == Some(host.id.as_str());
        let has_menu = self.has_host_menu(&host.id);
        let is_prod = is_profile_production(host, &snap.prod_groups);
        let tunnel_count = snap.tunnels_by_host.get(&host.id).copied().unwrap_or(0);
        let recent_text = state
            .last_visit_of(host)
            .map(|ts| format_relative_visit(ts, snap.now_ts))
            .unwrap_or_else(|| "—".into());

        let hover: SharedString = format!("va-row-{i}").into();
        let group_hex = snap
            .group_colors
            .get(&host.group)
            .map(String::as_str)
            .unwrap_or("#268bd2");
        let group_leaf = display_group_leaf(&host.group);

        let status_dot = ui::dot(
            6.5,
            if is_live {
                theme.accent_green
            } else {
                theme.border_strong
            },
        );
        let leading: AnyElement = if is_own {
            let pick_host = host.clone();
            self.tickable(
                ("va-row-tick", i),
                hover.clone(),
                status_dot,
                ui::checkbox(theme, is_ticked),
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.leave_side_inputs(cx);
                    match ev.modifiers.shift {
                        true => {
                            this.pick_with_click(&pick_host, &ev.modifiers, cx);
                        }
                        false => this.toggle_pick(&pick_host, cx),
                    }
                }),
            )
            .into_any_element()
        } else {
            status_dot.into_any_element()
        };

        let fav_id = host.id.clone();
        let is_fav = host.favorite;
        let star_btn = div()
            .id(("va-row-fav", i))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(24.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg))
            .tooltip(make_tooltip(
                if is_fav {
                    "取消收藏"
                } else {
                    "加入常用收藏"
                },
                theme,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_host_favorite(&fav_id, cx);
                }),
            )
            .child(
                div()
                    .when(!is_fav, |el| {
                        el.opacity(0.38)
                            .group_hover(hover.clone(), |s| s.opacity(1.0))
                    })
                    .child(icon(
                        if is_fav {
                            Icons::STAR_FILLED
                        } else {
                            Icons::STAR
                        },
                        px(13.0),
                        if is_fav {
                            star_gold(theme)
                        } else {
                            theme.text_muted
                        },
                    )),
            );

        let pressed = host.clone();
        let menu_host = host.clone();
        let copy_addr = host.host.clone();
        let files_host = host.clone();
        let connect_host = host.clone();
        let connect_hover: SharedString = format!("va-row-connect-{i}").into();

        div()
            .id(("va-row", i))
            .group(hover.clone())
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(40.0))
            .px(px(12.0))
            .cursor_pointer()
            .when(!is_last, |el| {
                el.border_b_1().border_color(theme.border_subtle)
            })
            .map(|el| {
                if is_ticked || is_chosen {
                    el.bg(theme.chosen_bg)
                } else if has_menu {
                    el.bg(theme.hover_bg)
                } else {
                    el.hover(move |s| s.bg(theme.hover_bg))
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.leave_side_inputs(cx);
                    if this.pick_with_click(&pressed, &ev.modifiers, cx) {
                        return;
                    }
                    if ev.click_count == 2 {
                        this.connect_from_page(pressed.clone(), cx);
                    } else {
                        this.ssh_manager.picks.go_on_from(&pressed.id);
                        this.ssh_manager_select_host(pressed.clone(), cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev, _, cx| this.open_host_menu(&menu_host, ev, cx)),
            )
            .child(star_btn)
            // Name + status + prod/tunnel badges
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .flex_1()
                    .min_w(px(130.0))
                    .child(leading)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(host.name.clone()),
                    )
                    .when(is_prod, |el| el.child(ui::production_tag(theme)))
                    .when(tunnel_count > 0, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(2.5))
                                .px(px(4.5))
                                .rounded(px(3.5))
                                .bg(theme.accent_green.opacity(0.14))
                                .text_size(px(10.0))
                                .text_color(theme.accent_green)
                                .child(icon(Icons::LINK, px(9.5), theme.accent_green))
                                .child(tunnel_count.to_string()),
                        )
                    }),
            )
            // Monospace address
            .child(
                div()
                    .w(px(210.0))
                    .flex_shrink_0()
                    .truncate()
                    .font_family(self.settings.font_family.clone())
                    .text_size(px(11.5))
                    .text_color(theme.text_secondary)
                    .child(host.display_address()),
            )
            // Protocol
            .when(show_proto, |el| {
                el.child(
                    div()
                        .w(px(74.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .child(protocol_chip(theme, host)),
                )
            })
            // Group
            .when(show_group, |el| {
                el.child(
                    div()
                        .w(px(130.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(ui::dot(6.0, rgb(parse_hex_rgb(group_hex, 0x268bd2))))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(theme.text_secondary)
                                .child(group_leaf),
                        ),
                )
            })
            // Recent
            .when(show_recent, |el| {
                el.child(
                    div()
                        .w(px(76.0))
                        .flex_shrink_0()
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(recent_text),
                )
            })
            // Quick Actions
            .child(
                div()
                    .w(px(116.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(3.0))
                    .when(!is_picking, |el| {
                        el.child(ui::icon_btn(
                            theme,
                            format!("va-row-copy-{i}"),
                            Icons::COPY,
                            "复制地址",
                            false,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.copy_text(copy_addr.clone(), "已复制地址", cx);
                            }),
                        ))
                        .when(!is_rdp, |el| {
                            el.child(ui::icon_btn(
                                theme,
                                format!("va-row-sftp-{i}"),
                                Icons::FOLDER,
                                "打开 SFTP 文件",
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.open_files_of(files_host.clone(), cx);
                                }),
                            ))
                        })
                        .child(
                            div()
                                .id(("va-row-connect", i))
                                .group(connect_hover.clone())
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(4.0))
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .bg(theme.chosen_bg)
                                .hover(move |s| s.bg(theme.accent_fill))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.connect_from_page(connect_host.clone(), cx);
                                    }),
                                )
                                .child(
                                    svg()
                                        .data(Icons::PLAY)
                                        .size(px(10.0))
                                        .flex_shrink_0()
                                        .text_color(theme.chosen_text)
                                        .group_hover(connect_hover.clone(), move |s| {
                                            s.text_color(theme.accent_fg)
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.chosen_text)
                                        .group_hover(connect_hover, move |s| {
                                            s.text_color(theme.accent_fg)
                                        })
                                        .child("连接"),
                                ),
                        )
                    }),
            )
    }

    fn render_workspace_empty(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let searching = !state.search.trim().is_empty();
        let proto_filtered = state.proto_filter != HostProtoFilter::All;

        let (title, hint, action): (&'static str, &'static str, Option<AnyElement>) = if searching {
            (
                "没有找到匹配的主机",
                "换个关键词试试，或清空搜索查看当前分组",
                Some(
                    ui::secondary_btn(
                        theme,
                        "empty-clear-search",
                        "清除搜索",
                        cx.listener(|this, _, _, cx| {
                            this.ssh_manager.search.clear();
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                ),
            )
        } else if proto_filtered {
            (
                "当前协议筛选下没有主机",
                "点击下方按钮切换回全部协议",
                Some(
                    ui::secondary_btn(
                        theme,
                        "empty-reset-proto",
                        "显示全部协议",
                        cx.listener(|this, _, _, cx| {
                            this.ssh_manager.proto_filter = HostProtoFilter::All;
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
                ),
            )
        } else {
            match &state.scope {
                HostScope::Favorites => (
                    "还没有收藏主机",
                    "点击任意主机卡片右上角的星标，即可加入常用收藏",
                    Some(
                        ui::secondary_btn(
                            theme,
                            "empty-goto-all",
                            "浏览全部主机",
                            cx.listener(|this, _, _, cx| {
                                this.ssh_manager.scope = HostScope::All;
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    ),
                ),
                HostScope::Online => (
                    "当前没有已连接的主机",
                    "连接任意 SSH 主机后，会在这里实时显示在线会话",
                    None,
                ),
                HostScope::Recent => (
                    "还没有最近连接记录",
                    "连接过的主机会自动按最近使用时间排列在这里",
                    None,
                ),
                HostScope::SshConfig => (
                    "~/.ssh/config 里没有主机",
                    "编辑本机 OpenSSH 配置后点击重新读取",
                    Some(
                        ui::secondary_icon_btn(
                            theme,
                            "empty-reload-config",
                            Icons::REFRESH,
                            "重新读取",
                            cx.listener(|this, _, _, cx| {
                                this.host_store.write().reload_ssh_config();
                                this.show_toast("已重新读取 ~/.ssh/config", cx);
                                cx.notify();
                            }),
                        )
                        .into_any_element(),
                    ),
                ),
                HostScope::Group(group) => {
                    let target = group.clone();
                    (
                        "这个分组还没有主机",
                        "可以直接在当前分组里新建一台主机",
                        Some(
                            ui::primary_icon_btn(
                                theme,
                                "empty-new-in-group",
                                Icons::PLUS,
                                "新建主机",
                                cx.listener(move |this, _, _, cx| {
                                    this.new_host_in_group(&target, cx);
                                }),
                            )
                            .into_any_element(),
                        ),
                    )
                }
                HostScope::All => (
                    "还没有主机",
                    "新建第一台主机，或从管理菜单导入 JSON / SSH Config",
                    Some(
                        ui::primary_icon_btn(
                            theme,
                            "empty-new-first-host",
                            Icons::PLUS,
                            "新建主机",
                            cx.listener(|this, _, _, cx| this.ssh_manager_new_host(cx)),
                        )
                        .into_any_element(),
                    ),
                ),
            }
        };

        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pt(px(84.0))
            .gap(px(8.0))
            .child(ui::empty_state(theme, title, hint))
            .children(action)
    }

    /// How an import, an export or something with a group went.
    fn render_host_notice(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let theme = self.theme;
        let (msg, is_err) = self.ssh_manager.notice.clone()?;
        let (bg, color) = match is_err {
            true => (theme.err_chip_bg, theme.accent_red),
            false => (theme.chosen_bg, theme.chosen_text),
        };
        Some(
            div()
                .id("dismiss-host-notice")
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px(px(20.0))
                .py(px(7.0))
                .cursor_pointer()
                .bg(bg)
                .border_b_1()
                .border_color(theme.border_subtle)
                .text_size(px(12.0))
                .text_color(color)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.ssh_manager.notice = None;
                        cx.notify();
                    }),
                )
                .child(msg)
                .child(icon(Icons::CLOSE, px(11.0), color)),
        )
    }

    // ---------------------------------------------------------------------------------------------
    // Slide-Over Detail / Edit Drawer
    // ---------------------------------------------------------------------------------------------

    fn render_host_drawer(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .bg(theme.app_bg)
            .border_l_1()
            .border_color(theme.border_subtle)
            .shadow(theme.popover_shadows())
            .child(self.render_host_pane(true, cx))
    }

    fn render_host_pane(&self, in_drawer: bool, cx: &mut Context<Self>) -> Div {
        let state = &self.ssh_manager;
        let host = self.chosen_host();
        let pane = match (state.pane, &host) {
            // It has been deleted in the meantime.
            (HostPane::Info, None) => HostPane::Closed,
            (pane, _) => pane,
        };
        let content = match (pane, &host) {
            (HostPane::Info, Some(host)) => self.render_host_info(host, in_drawer, cx),
            (HostPane::Form, _) => self.render_host_form(in_drawer, cx),
            _ => Vec::new(),
        };
        let padding = if in_drawer { 20.0 } else { 28.0 };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("host-pane")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.ssh_mgr_scroll_handle)
                    .px(px(padding))
                    .py(px(18.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .max_w(px(CONTENT_W))
                            .mx_auto()
                            .gap(px(12.0))
                            .children(content),
                    ),
            )
            .when(pane == HostPane::Form, |el| {
                el.child(self.render_form_footer(padding, in_drawer, cx))
            })
    }

    /// The host that is chosen in the list.
    pub(crate) fn chosen_host(&self) -> Option<SshHostProfile> {
        let id = self.ssh_manager.selected_id.as_deref()?;
        let hosts = self.host_store.read().all_hosts();
        hosts.into_iter().find(|host| host.id == id)
    }

    fn close_drawer_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::icon_btn(
            self.theme,
            "close-host",
            Icons::CLOSE,
            "关闭",
            false,
            cx.listener(|this, _, _, cx| {
                this.ssh_manager.pane = HostPane::Closed;
                cx.notify();
            }),
        )
    }

    /// What the host is, and what can be done with it.
    fn render_host_info(
        &self,
        host: &SshHostProfile,
        in_drawer: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let is_rdp = host.protocol == HostProtocol::Rdp;
        let is_production = self.host_store.read().is_host_production(host);
        let (files, edited, connected) = (host.clone(), host.clone(), host.clone());
        let fav_id = host.id.clone();
        let is_fav = host.favorite;
        let copy_addr = host.host.clone();

        let fav_btn = div()
            .id("drawer-host-fav")
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(24.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg))
            .tooltip(make_tooltip(
                if is_fav {
                    "取消收藏"
                } else {
                    "加入常用收藏"
                },
                theme,
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_host_favorite(&fav_id, cx);
                }),
            )
            .child(icon(
                if is_fav {
                    Icons::STAR_FILLED
                } else {
                    Icons::STAR
                },
                px(14.0),
                if is_fav {
                    star_gold(theme)
                } else {
                    theme.text_muted
                },
            ));

        let name = div()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(16.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(host.name.clone()),
                    )
                    .child(fav_btn)
                    .when(is_production, |el| el.child(ui::production_tag(theme)))
                    .children(host_badge(theme, host))
                    .when(self.is_host_live(&host.id), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(11.0))
                                .text_color(theme.accent_green)
                                .child(ui::dot(6.0, theme.accent_green))
                                .child("已连接"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .pt(px(2.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono)
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .child(host.display_address()),
                    )
                    .child(ui::icon_btn(
                        theme,
                        "drawer-copy-addr",
                        Icons::COPY,
                        "复制地址",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.copy_text(copy_addr.clone(), "已复制地址", cx);
                        }),
                    )),
            );
        let buttons = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .when(!is_rdp, |el| {
                el.child(ui::secondary_icon_btn(
                    theme,
                    "host-files",
                    Icons::FOLDER,
                    "SFTP",
                    cx.listener(move |this, _, _, cx| this.open_files_of(files.clone(), cx)),
                ))
            })
            .child(self.render_test_btn(cx))
            .child(ui::secondary_icon_btn(
                theme,
                "host-edit",
                Icons::EDIT,
                "编辑",
                cx.listener(move |this, _, _, cx| this.edit_host(edited.clone(), None, cx)),
            ))
            .child(ui::primary_icon_btn(
                theme,
                "host-connect",
                Icons::PLAY,
                "连接",
                cx.listener(move |this, _, _, cx| this.connect_from_page(connected.clone(), cx)),
            ));
        let header = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(name)
                    .when(in_drawer, |el| el.child(self.close_drawer_btn(cx))),
            )
            .child(buttons);
        let result = self.render_form_message();

        let mut parts = vec![header.into_any_element()];
        parts.extend(result.map(IntoElement::into_any_element));
        parts.push(self.render_host_facts(host, 2).into_any_element());
        if !is_rdp {
            parts.push(self.render_host_forwards(host, cx).into_any_element());
        }
        let notes = host.notes.trim();
        parts.push(
            ui::card(theme)
                .child(ui::card_title(theme, "备注信息"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(match notes.is_empty() {
                            true => theme.text_muted,
                            false => theme.text_primary,
                        })
                        .child(match notes.is_empty() {
                            true => "没有备注".to_string(),
                            false => notes.to_string(),
                        }),
                )
                .into_any_element(),
        );
        parts
    }

    fn render_test_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::secondary_icon_btn(
            self.theme,
            "host-test",
            Icons::ZAP,
            match self.ssh_manager.testing_connection {
                true => "测试中…",
                false => "测试连接",
            },
            cx.listener(|this, _, _, cx| {
                if !this.ssh_manager.testing_connection {
                    this.ssh_manager_test_connection(cx);
                }
            }),
        )
    }

    /// Where the host is and how to get in, in so many `columns`.
    fn render_host_facts(&self, host: &SshHostProfile, columns: u16) -> Div {
        let theme = self.theme;
        let is_rdp = host.protocol == HostProtocol::Rdp;
        let via_jumpserver = !is_rdp && host.bastion_mode == BastionMode::JumpServerDirect;
        let jump = host.proxy_jump.as_deref().unwrap_or_default().trim();
        let uses_jump = !jump.is_empty() && (is_rdp || host.bastion_mode != BastionMode::Direct);
        let has_password = term_ssh::load_secret(&host.id).is_some();
        let password = match (has_password, vault_status()) {
            (true, _) => "已存入保险库",
            (false, VaultStatus::Locked) => "保险库还没解锁",
            (false, _) => "没有保存，连接时再问",
        };
        let key = host
            .identity_file
            .as_deref()
            .unwrap_or("~/.ssh 里的默认私钥");
        let mono = |text: &str| Fact::Mono(text.to_string());
        let plain = |text: &str| Fact::Plain(text.to_string());

        let mut facts = vec![
            (address_label(is_rdp, host.bastion_mode), mono(&host.host)),
            ("端口", mono(&host.port.to_string())),
            match host.jumpserver_user.as_deref() {
                Some(user) if via_jumpserver => ("JumpServer 登录账号", mono(user)),
                _ => ("登录用户名", mono(&host.user)),
            },
            ("所属分组", Fact::Group(host.group.clone())),
            (
                "连接方式",
                plain(match is_rdp {
                    true => HostProtocol::Rdp.label(),
                    false => host.bastion_mode.label(),
                }),
            ),
        ];
        let asset = (&host.jumpserver_system_user, &host.target_asset);
        facts.push(match asset {
            (Some(account), Some(asset)) if via_jumpserver => {
                ("目标资产", mono(&format!("{account}@{asset}")))
            }
            _ if via_jumpserver => ("目标资产", plain("从菜单里选")),
            _ if uses_jump => ("跳板机", mono(jump)),
            _ if is_rdp => ("分辨率", plain(&host.rdp.resolution_label())),
            _ if host.keepalive_secs == 0 => ("心跳保活", plain("关闭")),
            _ => ("心跳保活", plain(&format!("{} 秒", host.keepalive_secs))),
        });
        let auth = match is_rdp {
            true => &SshAuthMethod::Password,
            false => &host.auth,
        };
        facts.push(("认证方式", plain(auth_label(auth))));
        facts.push(match auth {
            SshAuthMethod::PrivateKey => ("私钥", mono(key)),
            SshAuthMethod::Agent => ("密钥", plain("由 SSH Agent 提供")),
            SshAuthMethod::Password | SshAuthMethod::Auto => ("登录密码", plain(password)),
        });
        let facts = facts.into_iter().map(|(label, fact)| {
            let value = div()
                .min_w_0()
                .truncate()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(theme.text_primary);
            div()
                .min_w_0()
                .child(ui::caption(theme, label))
                .child(match fact {
                    Fact::Plain(text) => value.child(text),
                    Fact::Mono(text) => value
                        .font_family(self.settings.font_family.clone())
                        .child(text),
                    Fact::Group(name) => value.child(self.group_name(&name)),
                })
        });
        ui::card(theme)
            .child(ui::card_title(theme, "连接信息"))
            .child(
                div()
                    .grid()
                    .grid_cols(columns)
                    .gap_x(px(12.0))
                    .gap_y(px(if columns > 2 { 16.0 } else { 12.0 }))
                    .children(facts.collect::<Vec<_>>()),
            )
    }

    /// A group with its colour and those above it.
    fn group_name(&self, name: &str) -> Div {
        let store = self.host_store.read();
        let color = store.group_by_name(name).map(|g| g.color_hex.as_str());
        let color = parse_hex_rgb(color.unwrap_or("#268bd2"), 0x268bd2);
        div()
            .flex()
            .items_center()
            .gap(px(7.0))
            .min_w_0()
            .child(ui::dot(7.0, rgb(color)))
            .child(div().min_w_0().truncate().child(name.replace('/', " / ")))
    }

    fn render_host_forwards(&self, host: &SshHostProfile, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let is_own = !host.from_ssh_config;
        let edited = host.clone();
        let host_for_center = host.id.clone();
        let rows = host
            .port_forwards
            .iter()
            .enumerate()
            .map(|(i, rule)| {
                let id = host.id.clone();
                let is_daemon_on = self.shared.tunnel_daemon.is_rule_active(&host.id, &rule.id);
                let host_daemon = host.clone();
                let rule_daemon = rule.clone();
                self.forward_row(rule)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(if is_daemon_on {
                                theme.accent_green
                            } else {
                                theme.text_muted
                            })
                            .child(if is_daemon_on { "常驻中" } else { "常驻" }),
                    )
                    .child(ui::toggle_switch(
                        theme,
                        format!("host-forward-daemon-{i}"),
                        is_daemon_on,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_persistent_tunnel(
                                host_daemon.clone(),
                                rule_daemon.clone(),
                                cx,
                            );
                        }),
                    ))
                    .when(is_own, |el| {
                        el.child(auto_start_label(theme)).child(ui::toggle_switch(
                            theme,
                            format!("host-forward-{i}"),
                            rule.auto_start,
                            cx.listener(move |this, _, _, cx| {
                                this.toggle_forward_auto_start(&id, i, cx);
                            }),
                        ))
                    })
            })
            .collect::<Vec<_>>();
        let is_empty = rows.is_empty();
        ui::card(theme)
            .child(
                ui::card_title(theme, "端口转发")
                    .child(ui::row_action(
                        theme,
                        "host-open-tunnels-center",
                        "常驻隧道中心",
                        cx.listener(move |this, _, _, cx| {
                            this.open_tunnels_page(Some(host_for_center.clone()), cx);
                        }),
                    ))
                    .child(ui::row_action(
                        theme,
                        "host-add-forward",
                        "+ 添加",
                        cx.listener(move |this, _, _, cx| {
                            this.edit_host(edited.clone(), Some(FormPart::Forwards), cx);
                        }),
                    )),
            )
            .when(is_empty, |el| {
                el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.text_muted)
                        .child("还没有转发规则"),
                )
            })
            .when(!is_empty, |el| {
                el.child(div().flex().flex_col().gap_2().children(rows))
            })
    }

    /// A rule, without what can be done with it.
    fn forward_row(&self, rule: &term_ssh::PortForwardRule) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(38.0))
            .px_3()
            .rounded(ui::CONTROL_RADIUS)
            .bg(theme.app_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .text_size(px(12.0))
            .child(
                ui::tag(rule.kind.flag(), theme.chosen_bg, theme.chosen_text)
                    .text_size(px(11.0))
                    .px(px(7.0))
                    .py(px(1.0)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(120.0))
                    .truncate()
                    .text_color(theme.text_command)
                    .child(rule.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(self.settings.font_family.clone())
                    .text_size(px(11.5))
                    .text_color(theme.text_secondary)
                    .child(rule.summary()),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // The form
    // ---------------------------------------------------------------------------------------------

    /// What is always asked for first, and the rest one click away.
    fn render_host_form(&self, in_drawer: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let is_rdp = form.protocol == HostProtocol::Rdp;
        let svg = match (&form.editing_id, is_rdp) {
            (Some(_), _) => Icons::EDIT,
            (None, true) => Icons::MONITOR,
            (None, false) => Icons::SERVER,
        };
        let title = match (&form.editing_id, self.chosen_host()) {
            (Some(_), Some(host)) => format!("编辑主机：{}", host.name),
            (Some(_), None) => "编辑主机".to_string(),
            (None, _) if is_rdp => "新建远程桌面".to_string(),
            (None, _) => "新建主机".to_string(),
        };
        let title = div()
            .flex()
            .items_center()
            .child(ui::modal_title(theme, svg, title).flex_1())
            .when(in_drawer, |el| el.child(self.close_drawer_btn(cx)));
        let mut parts = vec![
            title.into_any_element(),
            self.render_form_basics(in_drawer, cx).into_any_element(),
        ];
        if is_rdp {
            parts.push(self.render_form_desktop(cx).into_any_element());
            parts.push(self.render_form_desktop_more(cx).into_any_element());
        } else {
            parts.push(self.render_form_login(cx).into_any_element());
            parts.push(self.render_form_more(cx).into_any_element());
        }
        parts
    }

    /// What and where it is.
    fn render_form_basics(&self, in_drawer: bool, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let is_rdp = form.protocol == HostProtocol::Rdp;
        let protocols = [
            (HostProtocol::Ssh, Icons::SERVER, "SSH 终端"),
            (HostProtocol::Rdp, Icons::MONITOR, "RDP 远程桌面 (Windows)"),
        ];
        let protocols = protocols.map(|(protocol, svg, label)| {
            ui::tile(
                theme,
                ("protocol", protocol as usize),
                Some(svg),
                label,
                form.protocol == protocol,
                cx.listener(move |this, _, _, cx| this.set_form_protocol(protocol, cx)),
            )
        });
        let (port_w, user_w) = if in_drawer {
            (84.0, 120.0)
        } else {
            (120.0, 160.0)
        };
        ui::card(theme)
            .child(ui::card_title(theme, "基本信息"))
            .child(ui::tiles().children(protocols))
            .child(
                form_row()
                    .child(ui::labeled(
                        theme,
                        "显示名称 / 别名",
                        self.form_input(HostFormField::Name, cx),
                    ))
                    .child(ui::labeled(theme, "所属分组", self.render_group_menu(cx))),
            )
            .child(
                form_row()
                    .child(ui::labeled(
                        theme,
                        address_label(is_rdp, form.bastion_mode),
                        self.form_input(HostFormField::Host, cx),
                    ))
                    .child(
                        ui::labeled(theme, "端口", self.form_input(HostFormField::Port, cx))
                            .flex_none()
                            .w(px(port_w)),
                    )
                    // JumpServer has an account of its own, which is asked for with the asset.
                    .when(!form.is_jumpserver(), |el| {
                        el.child(
                            ui::labeled(
                                theme,
                                "登录用户名",
                                self.form_input(HostFormField::User, cx),
                            )
                            .flex_none()
                            .w(px(user_w)),
                        )
                    }),
            )
    }

    fn render_group_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let menu = state.group_menu_open.then(|| {
            let groups = self.host_store.read().groups().to_vec();
            let lines = groups
                .into_iter()
                .enumerate()
                .map(|(i, group)| {
                    let is_chosen = state.form.group == group.name;
                    ui::choice_row(theme, ("form-group", i), is_chosen)
                        .flex_shrink_0()
                        .child(div().flex_1().min_w_0().child(self.group_name(&group.name)))
                        .when(group.is_production, |el| {
                            el.child(ui::production_tag(theme))
                        })
                        .when(is_chosen, |el| el.child(ui::check_mark(theme)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.ssh_manager.form.group = group.name.clone();
                                this.ssh_manager.group_menu_open = false;
                                cx.notify();
                            }),
                        )
                })
                .collect::<Vec<_>>();
            deferred(
                ui::menu(theme)
                    .id("form-groups")
                    .absolute()
                    .top(px(36.0))
                    .left_0()
                    .right_0()
                    .max_h(px(280.0))
                    .overflow_y_scroll()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                        // The button under the pointer must not open it again.
                        this.dismissed_by_click = Some(ev.position);
                        this.ssh_manager.group_menu_open = false;
                        cx.notify();
                    }))
                    .children(lines),
            )
        });
        div()
            .relative()
            .w_full()
            .child(ui::popup_btn(
                theme,
                "form-group-menu",
                state.group_menu_open,
                self.group_name(&state.form.group),
                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                    if this.dismissed_by_click.take() != Some(ev.position) {
                        this.ssh_manager.group_menu_open = true;
                        cx.notify();
                    }
                }),
            ))
            .children(menu)
    }

    fn set_form_protocol(&mut self, protocol: HostProtocol, cx: &mut Context<Self>) {
        let form = &mut self.ssh_manager.form;
        form.protocol = protocol;
        if form.protocol == HostProtocol::Rdp {
            if form.port == "22" || form.port == "2222" {
                form.port = "3389".into();
            }
            let me = std::env::var("USER").unwrap_or_default();
            if form.user == me || form.user == "root" {
                form.user = "Administrator".into();
            }
            form.auto_warpify = false;
        } else if form.port == "3389" {
            form.port = "22".into();
        }
        cx.notify();
    }

    fn set_form_bastion(&mut self, way: BastionMode, cx: &mut Context<Self>) {
        let form = &mut self.ssh_manager.form;
        form.bastion_mode = way;
        let untouched = HostFormState::new_empty(true).user;
        if form.is_jumpserver() && form.jumpserver_user.is_empty() && form.user != untouched {
            form.jumpserver_user = form.user.clone();
        }
        match way {
            BastionMode::JumpServerDirect if form.port == "22" => form.port = "2222".into(),
            BastionMode::Direct | BastionMode::ProxyJumpChain if form.port == "2222" => {
                form.port = "22".into();
            }
            _ => {}
        }
        match way {
            BastionMode::Direct => {}
            BastionMode::ProxyJumpChain => form.focused = HostFormField::ProxyJump,
            BastionMode::JumpServerDirect => form.focused = HostFormField::JumpServerUser,
        }
        cx.notify();
    }

    /// How to log in, and what that takes.
    fn render_form_login(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let methods = [
            SshAuthMethod::Auto,
            SshAuthMethod::Agent,
            SshAuthMethod::PrivateKey,
            SshAuthMethod::Password,
        ];
        let methods = methods
            .into_iter()
            .enumerate()
            .map(|(i, method)| {
                ui::tile(
                    theme,
                    ("auth-method", i),
                    None,
                    auth_label(&method),
                    form.auth == method,
                    cx.listener(move |this, _, _, cx| {
                        let form = &mut this.ssh_manager.form;
                        form.auth = method.clone();
                        match method {
                            SshAuthMethod::PrivateKey => form.focused = HostFormField::IdentityFile,
                            SshAuthMethod::Password => form.focused = HostFormField::Password,
                            _ => {}
                        }
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();
        let about = match form.auth {
            SshAuthMethod::Auto => Some("依次尝试 SSH Agent、~/.ssh 里的私钥和下面的密码。"),
            SshAuthMethod::Agent => Some("使用 SSH Agent 里的密钥。"),
            _ => None,
        };
        ui::card(theme)
            .child(ui::card_title(theme, "身份认证"))
            .child(ui::tiles().children(methods))
            .children(about.map(|text| {
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(text)
            }))
            .when(form.asks_for_key(), |el| el.child(self.render_form_key(cx)))
            .when(form.asks_for_password(), |el| {
                el.child(self.render_form_password("登录密码", cx))
            })
    }

    fn render_form_key(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let chosen = self.ssh_manager.form.identity_file.trim();
        let keys = self
            .managed_ssh_keys
            .iter()
            .take(8)
            .enumerate()
            .map(|(i, key)| {
                let path = key.display_path();
                let is_chosen =
                    chosen == path || term_ssh::expand_tilde_path(chosen) == key.private_path;
                let color = match is_chosen {
                    true => theme.chosen_text,
                    false => theme.accent_warp,
                };
                ui::chip(theme, ("form-key", i), is_chosen)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.ssh_manager.form.identity_file = path.clone();
                            cx.notify();
                        }),
                    )
                    .child(icon(Icons::KEY, px(11.0), color))
                    .child(key.name.clone())
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                form_row()
                    .items_end()
                    .gap_2()
                    .child(ui::labeled(
                        theme,
                        "私钥路径",
                        self.form_input(HostFormField::IdentityFile, cx),
                    ))
                    .child(ui::secondary_icon_btn(
                        theme,
                        "browse-key",
                        Icons::KEY,
                        "浏览私钥…",
                        cx.listener(|this, _, _, cx| this.prompt_browse_ssh_key(cx)),
                    )),
            )
            .when(!keys.is_empty(), |el| {
                el.child(chips(theme, "已托管密钥：").children(keys))
            })
    }

    fn render_form_password(&self, label: &'static str, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let is_shown = self.ssh_manager.form.show_password;
        form_row()
            .items_end()
            .gap_2()
            .child(ui::labeled(
                theme,
                label,
                self.form_input(HostFormField::Password, cx),
            ))
            .child(ui::secondary_icon_btn(
                theme,
                "toggle-password",
                Icons::EYE,
                if is_shown { "隐藏" } else { "显示" },
                cx.listener(|this, _, _, cx| {
                    let form = &mut this.ssh_manager.form;
                    form.show_password = !form.show_password;
                    cx.notify();
                }),
            ))
    }

    /// What is seldom needed. Each line says how it is, and opens when it is to be changed.
    fn render_form_more(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let way = match (form.bastion_mode, form.proxy_jump.trim()) {
            (BastionMode::ProxyJumpChain, jump) if !jump.is_empty() => {
                format!("{}，经过 {jump}", form.bastion_mode.label())
            }
            (way, _) => way.label().to_string(),
        };
        let forwards = match form.port_forwards.len() {
            0 => "未设置".to_string(),
            n => format!("{n} 条"),
        };
        let has_totp = form.has_saved_totp || !form.totp_secret.trim().is_empty();
        let notes = match form.notes.trim() {
            "" => "未填写".to_string(),
            notes => notes.to_string(),
        };
        let keepalive = div()
            .flex()
            .items_center()
            .gap_2()
            .text_color(theme.text_muted)
            .child("每")
            .child(
                div().w(px(52.0)).child(
                    self.form_input(HostFormField::KeepaliveSecs, cx)
                        .h(px(26.0)),
                ),
            )
            .child("秒一次");
        let open = self.ssh_manager.open_part;
        let is_open = |part| open == Some(part);
        ui::card(theme)
            .child(ui::card_title(theme, "更多选项"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .my(px(-9.0))
                    .child(
                        self.fold_line(FormPart::Way, "连接方式", way, cx)
                            .border_t_0(),
                    )
                    .when(is_open(FormPart::Way), |el| {
                        el.child(self.render_form_way(cx))
                    })
                    .child(self.fold_line(FormPart::Forwards, "端口转发", forwards, cx))
                    .when(is_open(FormPart::Forwards), |el| {
                        el.child(self.render_form_forwards(cx))
                    })
                    .child(self.fold_line(
                        FormPart::Totp,
                        "TOTP 动态口令",
                        if has_totp { "已设置" } else { "未设置" }.to_string(),
                        cx,
                    ))
                    .when(is_open(FormPart::Totp), |el| {
                        el.child(self.render_form_totp(cx))
                    })
                    .child(self.fold_line(FormPart::Notes, "备注信息", notes, cx))
                    .when(is_open(FormPart::Notes), |el| {
                        el.child(folded().child(self.form_input(HostFormField::Notes, cx)))
                    })
                    .child(more_line(theme, "心跳保活").child(keepalive))
                    .child(
                        more_line(theme, "启用 SSH Agent 转发").child(self.form_switch(
                            "form-forward-agent",
                            form.forward_agent,
                            |form| form.forward_agent = !form.forward_agent,
                            cx,
                        )),
                    )
                    .child(
                        more_line(theme, "远程自动启用块模式").child(self.form_switch(
                            "form-auto-warpify",
                            form.auto_warpify,
                            |form| form.auto_warpify = !form.auto_warpify,
                            cx,
                        )),
                    ),
            )
    }

    fn fold_line(
        &self,
        part: FormPart,
        label: &'static str,
        value: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let is_open = self.ssh_manager.open_part == Some(part);
        more_line(theme, label)
            .id(("form-part", part as usize))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    let state = &mut this.ssh_manager;
                    state.open_part = (state.open_part != Some(part)).then_some(part);
                    let field = match (part, state.form.bastion_mode) {
                        (FormPart::Way, BastionMode::Direct) => None,
                        (FormPart::Way, BastionMode::ProxyJumpChain) => {
                            Some(HostFormField::ProxyJump)
                        }
                        (FormPart::Way, BastionMode::JumpServerDirect) => {
                            Some(HostFormField::JumpServerUser)
                        }
                        (FormPart::Forwards, _) => Some(HostFormField::PfName),
                        (FormPart::Totp, _) => Some(HostFormField::TotpSecret),
                        (FormPart::Notes, _) => Some(HostFormField::Notes),
                    };
                    // What is folded away must not go on taking what is typed.
                    state.form.focused = match state.open_part {
                        Some(_) => field.unwrap_or(state.form.focused),
                        None => HostFormField::Name,
                    };
                    cx.notify();
                }),
            )
            .child(
                div()
                    .max_w(gpui::relative(0.62))
                    .truncate()
                    .text_color(theme.text_muted)
                    .child(value),
            )
            .child(icon(
                match is_open {
                    true => Icons::CHEVRON_DOWN,
                    false => Icons::CHEVRON_RIGHT,
                },
                px(13.0),
                theme.text_muted,
            ))
    }

    fn form_switch(
        &self,
        id: &'static str,
        is_on: bool,
        toggle: fn(&mut HostFormState),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        ui::toggle_switch(
            self.theme,
            id,
            is_on,
            cx.listener(move |this, _, _, cx| {
                toggle(&mut this.ssh_manager.form);
                cx.notify();
            }),
        )
    }

    /// What it takes to get to the host when it is not reached directly.
    fn render_form_way(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let ways = BastionMode::ALL.map(|way| {
            ui::tile(
                theme,
                ("form-way", way as usize),
                None,
                way.label(),
                form.bastion_mode == way,
                cx.listener(move |this, _, _, cx| this.set_form_bastion(way, cx)),
            )
        });
        let part = folded().child(ui::tiles().children(ways));
        match form.bastion_mode {
            BastionMode::Direct => part,
            BastionMode::ProxyJumpChain => {
                let hosts = self
                    .other_ssh_hosts()
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| {
                        ui::suggestion(
                            theme,
                            ("append-jump", i),
                            format!("+ {name}"),
                            false,
                            cx.listener(move |this, _, _, cx| {
                                let chain = &mut this.ssh_manager.form.proxy_jump;
                                if !chain.trim().is_empty() {
                                    chain.push(',');
                                }
                                chain.push_str(&name);
                                cx.notify();
                            }),
                        )
                    })
                    .collect::<Vec<_>>();
                part.child(ui::labeled(
                    theme,
                    "跳板链主机（多个用英文逗号分隔，如 bastion1,bastion2）",
                    self.form_input(HostFormField::ProxyJump, cx),
                ))
                .when(!hosts.is_empty(), |el| {
                    el.child(chips(theme, "点击追加跳板：").children(hosts))
                })
            }
            BastionMode::JumpServerDirect => part.child(
                form_row()
                    .child(ui::labeled(
                        theme,
                        "JumpServer 登录账号",
                        self.form_input(HostFormField::JumpServerUser, cx),
                    ))
                    .child(ui::labeled(
                        theme,
                        "资产系统用户",
                        self.form_input(HostFormField::JumpServerSystemUser, cx),
                    ))
                    .child(ui::labeled(
                        theme,
                        "目标资产地址",
                        self.form_input(HostFormField::TargetAsset, cx),
                    )),
            ),
        }
    }

    /// Saved hosts that this one can be reached through.
    fn other_ssh_hosts(&self) -> Vec<String> {
        let editing = self.ssh_manager.form.editing_id.as_deref();
        let hosts = self.host_store.read().all_hosts();
        hosts
            .into_iter()
            .filter(|h| h.protocol == HostProtocol::Ssh && editing != Some(h.id.as_str()))
            .map(|h| h.name)
            .take(8)
            .collect()
    }

    fn render_form_forwards(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let rules = form
            .port_forwards
            .iter()
            .enumerate()
            .map(|(i, rule)| {
                self.forward_row(rule)
                    .child(auto_start_label(theme))
                    .child(ui::toggle_switch(
                        theme,
                        format!("form-forward-{i}"),
                        rule.auto_start,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(rule) = this.ssh_manager.form.port_forwards.get_mut(i) {
                                rule.auto_start = !rule.auto_start;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(ui::icon_btn(
                        theme,
                        format!("form-forward-delete-{i}"),
                        Icons::TRASH,
                        "删除这条规则",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            let rules = &mut this.ssh_manager.form.port_forwards;
                            if i < rules.len() {
                                rules.remove(i);
                            }
                            cx.notify();
                        }),
                    ))
            })
            .collect::<Vec<_>>();
        let kinds = ForwardKind::ALL.map(|kind| {
            ui::suggestion(
                theme,
                ("forward-kind", kind as usize),
                kind.flag(),
                form.pf_kind == kind,
                cx.listener(move |this, _, _, cx| {
                    this.ssh_manager.form.pf_kind = kind;
                    cx.notify();
                }),
            )
        });
        let narrow = |label: &'static str, field: HostFormField, w: f32, cx: &mut Context<Self>| {
            ui::labeled(theme, label, self.form_input(field, cx))
                .flex_none()
                .w(px(w))
        };
        let has_target = form.pf_kind != ForwardKind::DynamicSocks5;
        let new_rule = div()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(10.0))
            .rounded(ui::CONTROL_RADIUS)
            .bg(theme.app_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .child(div().flex().gap(px(6.0)).children(kinds))
            .child(
                form_row()
                    .items_end()
                    .gap_2()
                    .child(ui::labeled(
                        theme,
                        "隧道名称",
                        self.form_input(HostFormField::PfName, cx),
                    ))
                    .child(narrow("绑定端口", HostFormField::PfBindPort, 78.0, cx))
                    .when(has_target, |el| {
                        el.child(narrow("目标地址", HostFormField::PfTargetHost, 108.0, cx))
                            .child(narrow("目标端口", HostFormField::PfTargetPort, 78.0, cx))
                    })
                    .child(ui::secondary_icon_btn(
                        theme,
                        "add-forward",
                        Icons::PLUS,
                        "添加",
                        cx.listener(|this, _, _, cx| {
                            let page = &mut this.ssh_manager;
                            if let Err(err) = page.form.add_draft_port_forward() {
                                page.say(err, true);
                            }
                            cx.notify();
                        }),
                    )),
            );
        folded().children(rules).child(new_rule)
    }

    fn render_form_totp(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        // The code of this very moment, from what has been typed or saved.
        let code = match form.totp_secret.trim() {
            "" => form.editing_id.as_deref().and_then(load_totp_secret),
            typed => Some(typed.to_string()),
        };
        let code = code.and_then(|secret| generate_totp_now(&secret).ok());
        folded()
            .child(
                form_row()
                    .items_center()
                    .child(self.form_input(HostFormField::TotpSecret, cx).flex_1())
                    .when_some(code, |el, (code, seconds)| {
                        let copied = code.clone();
                        el.child(
                            ui::chip(theme, "copy-live-totp", true)
                                .h(ui::CONTROL_H)
                                .font_family(self.settings.font_family.clone())
                                .text_size(px(13.0))
                                .tooltip(make_tooltip("点击复制", theme))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.copy_text(copied.clone(), "已复制动态口令", cx);
                                    }),
                                )
                                .child(code),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.text_muted)
                                .child(format!("{seconds} 秒")),
                        )
                    }),
            )
            .when(form.has_saved_totp && form.totp_secret.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child("已保存，留空就保持不变"),
                )
            })
    }

    /// How a Windows desktop is opened.
    fn render_form_desktop(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let sizes = RdpSettings::PRESET_RESOLUTIONS.into_iter().enumerate();
        let sizes = sizes
            .map(|(i, (w, h, label))| {
                let is_chosen = match w {
                    0 => form.rdp_fullscreen || form.rdp_width == 0,
                    _ => !form.rdp_fullscreen && (form.rdp_width, form.rdp_height) == (w, h),
                };
                ui::tile(
                    theme,
                    ("rdp-size", i),
                    None,
                    label,
                    is_chosen,
                    cx.listener(move |this, _, _, cx| {
                        let form = &mut this.ssh_manager.form;
                        form.rdp_fullscreen = w == 0;
                        (form.rdp_width, form.rdp_height) = (w, h);
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();
        let client = MacRdpClient::detect().display_name();
        let line = |label: &'static str, switch: Stateful<Div>| {
            div()
                .flex()
                .items_center()
                .h(px(24.0))
                .text_size(px(12.0))
                .text_color(theme.text_primary)
                .child(div().flex_1().child(label))
                .child(switch)
        };
        ui::card(theme)
            .child(
                ui::card_title(theme, "远程桌面设置").child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(format!("用 {client} 打开")),
                ),
            )
            .child(ui::labeled(
                theme,
                "分辨率预设",
                ui::tiles().children(sizes),
            ))
            .child(self.render_form_password("Windows 登录密码", cx))
            .child(line(
                "双向剪贴板共享",
                self.form_switch(
                    "rdp-clipboard",
                    form.rdp_clipboard,
                    |form| form.rdp_clipboard = !form.rdp_clipboard,
                    cx,
                ),
            ))
            .child(line(
                "自动适配窗口分辨率",
                self.form_switch(
                    "rdp-dynamic-size",
                    form.rdp_dynamic_res,
                    |form| form.rdp_dynamic_res = !form.rdp_dynamic_res,
                    cx,
                ),
            ))
            .child(line(
                "管理员控制台会话",
                self.form_switch(
                    "rdp-admin",
                    form.rdp_admin,
                    |form| form.rdp_admin = !form.rdp_admin,
                    cx,
                ),
            ))
    }

    fn render_form_desktop_more(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let jump = self.ssh_manager.form.proxy_jump.trim();
        let jumps = self
            .other_ssh_hosts()
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let is_chosen = jump == name;
                ui::suggestion(
                    theme,
                    ("rdp-jump", i),
                    name.clone(),
                    is_chosen,
                    cx.listener(move |this, _, _, cx| {
                        let jump = &mut this.ssh_manager.form.proxy_jump;
                        match is_chosen {
                            true => jump.clear(),
                            false => *jump = name.clone(),
                        }
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();
        let input = |label: &'static str, field: HostFormField, cx: &mut Context<Self>| {
            ui::labeled(theme, label, self.form_input(field, cx))
        };
        ui::card(theme)
            .child(ui::card_title(theme, "更多选项"))
            .child(
                form_row()
                    .child(input("AD 域（选填）", HostFormField::RdpDomain, cx))
                    .child(input(
                        "共享本机目录（映射为磁盘，选填）",
                        HostFormField::RdpShareFolder,
                        cx,
                    )),
            )
            .child(
                form_row()
                    .child(input(
                        "RD Gateway 网关（选填）",
                        HostFormField::RdpGateway,
                        cx,
                    ))
                    .child(input(
                        "负载均衡令牌（选填）",
                        HostFormField::RdpLoadBalance,
                        cx,
                    )),
            )
            .child(input("SSH 跳板隧道（选填）", HostFormField::ProxyJump, cx))
            .when(!jumps.is_empty(), |el| {
                el.child(chips(theme, "一键绑定 SSH 跳板机：").children(jumps))
            })
            .child(input("备注信息", HostFormField::Notes, cx))
    }

    /// What came of testing or saving, if the form is still what it was then.
    fn render_form_message(&self) -> Option<Div> {
        let theme = self.theme;
        let (text, is_error) = self.ssh_manager.message()?;
        let color = match is_error {
            true => theme.accent_red,
            false => theme.accent_green,
        };
        let message = div().text_size(px(12.0)).text_color(color);
        Some(message.child(text.to_string()))
    }

    /// What can be done with the host in the form. It never scrolls away.
    fn render_form_footer(
        &self,
        padding: f32,
        in_drawer: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let is_rdp = state.form.protocol == HostProtocol::Rdp;
        let editing = state.form.editing_id.as_deref();
        let deletable = self
            .chosen_host()
            .filter(|host| !host.from_ssh_config && editing == Some(host.id.as_str()));
        let result = self.render_form_message();
        let save = match cfg!(target_os = "macos") {
            true => "保存配置 (⌘S)",
            false => "保存配置 (Ctrl+S)",
        };
        div()
            .flex_shrink_0()
            .px(px(padding))
            .py(px(13.0))
            .bg(theme.sidebar_bg)
            .border_t_1()
            .border_color(theme.border_subtle)
            .child(
                // As wide as the form above, and in the same place.
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .max_w(px(CONTENT_W))
                    .mx_auto()
                    .children(result)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(deletable, |el, host| {
                                el.child(ui::red_btn(
                                    theme,
                                    "host-delete",
                                    Icons::TRASH,
                                    if in_drawer {
                                        "删除"
                                    } else {
                                        "删除此主机"
                                    },
                                    cx.listener(move |this, _, _, cx| {
                                        let hosts = std::slice::from_ref(&host);
                                        this.ask_first(ConfirmState::hosts(hosts, &[]), cx);
                                    }),
                                ))
                            })
                            .child(div().flex_1())
                            .child(ui::secondary_btn(
                                theme,
                                "host-cancel",
                                "取消",
                                cx.listener(|this, _, _, cx| this.leave_host_form(cx)),
                            ))
                            .child(self.render_test_btn(cx))
                            .child(ui::secondary_icon_btn(
                                theme,
                                "host-save",
                                Icons::CHECK,
                                if in_drawer { "保存配置" } else { save },
                                cx.listener(|this, _, _, cx| this.ssh_manager_save(false, cx)),
                            ))
                            .child(ui::primary_icon_btn(
                                theme,
                                "host-save-and-connect",
                                Icons::PLAY,
                                match is_rdp {
                                    true => "保存并启动 RDP",
                                    false => "保存并立即连接",
                                },
                                cx.listener(|this, _, _, cx| this.ssh_manager_save(true, cx)),
                            )),
                    ),
            )
    }

    fn form_input(&self, field: HostFormField, cx: &mut Context<Self>) -> Stateful<Div> {
        use HostFormField::{Name, Notes, PfName};
        let state = &self.ssh_manager;
        let is_focused = self.focused_field() == Some(Field::HostForm(field));
        let is_prose = matches!(field, Name | Notes | PfName);
        ui::input_box(self.theme, is_focused)
            .id(("host-field", field as usize))
            .w_full()
            // What has to be right to the letter.
            .when(!is_prose, |el| {
                el.font_family(self.settings.font_family.clone())
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.ssh_manager.search_focused = false;
                    this.ssh_manager.group_filter_focused = false;
                    this.ssh_manager.new_group_open = false;
                    this.ssh_manager.tools_menu_open = false;
                    this.ssh_manager.form.focused = field;
                    cx.notify();
                }),
            )
            .child(self.render_field(
                Field::HostForm(field),
                state.form.field_value(field),
                field.placeholder(),
                14.0,
                cx,
            ))
    }
}

/// What is known about a host.
enum Fact {
    Plain(String),
    /// To be read letter by letter.
    Mono(String),
    Group(String),
}

fn toolbar(theme: Theme) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_2()
        .h(px(TOOLBAR_H))
        .bg(theme.sidebar_bg)
        .border_b_1()
        .border_color(theme.border_subtle)
}

fn address_label(is_rdp: bool, way: BastionMode) -> &'static str {
    match (is_rdp, way) {
        (true, _) => "Windows 主机地址 / IP",
        (false, BastionMode::JumpServerDirect) => "堡垒机地址 / IP",
        (false, _) => "主机地址 / IP",
    }
}

fn auth_label(method: &SshAuthMethod) -> &'static str {
    match method {
        SshAuthMethod::Auto => "自动协商",
        SshAuthMethod::Agent => "SSH Agent",
        SshAuthMethod::PrivateKey => "私钥文件",
        SshAuthMethod::Password => "密码认证",
    }
}

fn auto_start_label(theme: Theme) -> Div {
    div()
        .flex_shrink_0()
        .text_size(px(11.0))
        .text_color(theme.text_muted)
        .child("连上自启")
}

/// Inputs next to each other.
fn form_row() -> Div {
    div().flex().w_full().min_w_0().gap(px(12.0))
}

/// Things to pick from, after a few words about them.
fn chips(theme: Theme, about: impl Into<SharedString>) -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.0)).child(
        div()
            .text_size(px(11.0))
            .text_color(theme.text_muted)
            .child(about.into()),
    )
}

/// A line of what is seldom needed. Its value goes to the right end.
fn more_line(theme: Theme, label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(36.0))
        .border_t_1()
        .border_color(theme.border_subtle)
        .text_size(px(12.0))
        .text_color(theme.text_primary)
        .child(div().flex_1().flex_shrink_0().child(label))
}

/// Below an open line.
fn folded() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .pt(px(2.0))
        .pb(px(14.0))
}

fn view_mode_btn(
    theme: Theme,
    id: &'static str,
    svg_data: &'static [u8],
    tooltip: &'static str,
    chosen: bool,
    on_click: impl Fn(&MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(30.0))
        .h_full()
        .rounded(px(5.0))
        .cursor_pointer()
        .tooltip(make_tooltip(tooltip, theme))
        .map(|el| match chosen {
            true => el.bg(theme.active_tab_bg).shadow(theme.card_shadow()),
            false => el.hover(move |s| s.bg(theme.hover_bg)),
        })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon(
            svg_data,
            px(13.5),
            if chosen {
                theme.text_command
            } else {
                theme.text_secondary
            },
        ))
}

fn protocol_chip(theme: Theme, host: &SshHostProfile) -> Div {
    if let Some(badge) = host_badge(theme, host) {
        return badge;
    }
    ui::tag("SSH", theme.surface_elevated, theme.text_muted)
}

/// Consistent warm amber-gold star color across all Light and Dark themes (independent of ANSI
/// yellow terminal text adjustments such as dark ochre in GitHub Light).
pub(crate) fn star_gold(theme: Theme) -> gpui::Hsla {
    if theme.is_light {
        rgb(0xe5a00d).into()
    } else {
        rgb(0xfbbf24).into()
    }
}

fn display_group_leaf(group: &str) -> String {
    if group == SSH_CONFIG_GROUP {
        "ssh config".into()
    } else {
        group.rsplit('/').next().unwrap_or(group).to_string()
    }
}

fn is_profile_production(profile: &SshHostProfile, prod_groups: &HashSet<String>) -> bool {
    if prod_groups
        .iter()
        .any(|pg| group_matches_tree(&profile.group, pg))
    {
        return true;
    }
    let g = profile.group.to_lowercase();
    if g.contains("生产") || g.split('/').any(|seg| seg == "prod" || seg == "production") {
        return true;
    }
    profile
        .tags
        .iter()
        .any(|t| t.eq_ignore_ascii_case("prod") || t.contains("生产"))
}

/// Filter and sort hosts for the Variant A Host Manager workspace.
/// When the search box is non-empty, search runs globally across all groups so hosts are never
/// hidden behind an unrelated selected group.
fn ssh_page_visible_hosts_from(
    all: &[SshHostProfile],
    state: &SshManagerState,
    live: &HashSet<String>,
) -> Vec<SshHostProfile> {
    let q = state.search.trim().to_lowercase();
    let mut hosts: Vec<SshHostProfile> = all
        .iter()
        .filter(|h| state.proto_filter.matches(h))
        .filter(|h| {
            if !q.is_empty() {
                return [
                    h.name.as_str(),
                    h.host.as_str(),
                    h.user.as_str(),
                    h.group.as_str(),
                    h.notes.as_str(),
                ]
                .into_iter()
                .chain(h.target_asset.as_deref())
                .chain(h.tags.iter().map(String::as_str))
                .any(|field| field.to_lowercase().contains(&q));
            }
            match &state.scope {
                HostScope::All => true,
                HostScope::Online => live.contains(&h.id),
                HostScope::Favorites => h.favorite,
                HostScope::Recent => state.last_visit_of(h).is_some(),
                HostScope::SshConfig => h.from_ssh_config,
                HostScope::Group(name) => group_matches_tree(&h.group, name),
            }
        })
        .cloned()
        .collect();

    hosts.sort_by(|a, b| match state.sort {
        HostSort::Name => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| compare_host_ip(&a.host, &b.host)),
        HostSort::Ip => compare_host_ip(&a.host, &b.host)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        HostSort::Recent => {
            if q.is_empty() && state.scope == HostScope::Recent {
                let va = state.last_visit_of(a).unwrap_or(0);
                let vb = state.last_visit_of(b).unwrap_or(0);
                vb.cmp(&va)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            } else {
                let fav_ord = b.favorite.cmp(&a.favorite);
                let live_ord = live.contains(&b.id).cmp(&live.contains(&a.id));
                let visit_ord = state
                    .last_visit_of(b)
                    .unwrap_or(0)
                    .cmp(&state.last_visit_of(a).unwrap_or(0));
                fav_ord
                    .then(live_ord)
                    .then(visit_ord)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }
        }
    });
    hosts
}

/// Filter the left sidebar group tree while preserving ancestors of matching subgroups and
/// respecting fold state when unfiltered. Returns `(group, has_children)`.
fn visible_nav_groups(
    groups: &[SshHostGroup],
    query: &str,
    folded: &HashSet<String>,
) -> Vec<(SshHostGroup, bool)> {
    let q = query.trim().to_lowercase();
    let has_child = |parent: &str| {
        let prefix = format!("{parent}/");
        groups.iter().any(|g| g.name.starts_with(&prefix))
    };

    if q.is_empty() {
        let is_folded_away = |name: &str| {
            std::iter::successors(name.rsplit_once('/'), |(parent, _)| parent.rsplit_once('/'))
                .any(|(parent, _)| folded.contains(parent))
        };
        return groups
            .iter()
            .filter(|g| !is_folded_away(&g.name))
            .map(|g| (g.clone(), has_child(&g.name)))
            .collect();
    }

    let mut keep: HashSet<&str> = HashSet::new();
    for g in groups {
        if g.name.to_lowercase().contains(&q) || g.leaf_name().to_lowercase().contains(&q) {
            keep.insert(g.name.as_str());
            let mut cur = g.name.as_str();
            while let Some((parent, _)) = cur.rsplit_once('/') {
                keep.insert(parent);
                cur = parent;
            }
        }
    }
    groups
        .iter()
        .filter(|g| keep.contains(g.name.as_str()))
        .map(|g| (g.clone(), has_child(&g.name)))
        .collect()
}

/// Natural IPv4 comparison (`192.168.1.2 < 192.168.1.10`) with lexical fallback for hostnames.
fn compare_host_ip(a: &str, b: &str) -> Ordering {
    match (a.trim().parse::<Ipv4Addr>(), b.trim().parse::<Ipv4Addr>()) {
        (Ok(ia), Ok(ib)) => ia.octets().cmp(&ib.octets()),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

fn format_relative_visit(unix_ts: i64, now_ts: i64) -> String {
    let diff = (now_ts - unix_ts).max(0);
    if diff < 60 {
        "刚刚".into()
    } else if diff < 3_600 {
        format!("{} 分钟前", diff / 60)
    } else if diff < 86_400 {
        format!("{} 小时前", diff / 3_600)
    } else if diff < 86_400 * 30 {
        format!("{} 天前", diff / 86_400)
    } else {
        format!("{} 个月前", diff / (86_400 * 30))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_host(id: &str, name: &str, ip: &str, group: &str) -> SshHostProfile {
        let mut h = SshHostProfile::new(name, ip, "root");
        h.id = id.into();
        h.group = group.into();
        h
    }

    #[test]
    fn global_search_searches_across_all_groups() {
        let mut state = SshManagerState::new(true);
        state.scope = HostScope::Group("IT 基础设施所需".into());
        state.search = "152.242".into();

        let hosts = vec![
            mk_host("1", "k8s-master-01", "10.0.1.10", "IT 基础设施所需"),
            mk_host("2", "ECM-prod", "192.168.152.242", "ECM"),
        ];
        let res = ssh_page_visible_hosts_from(&hosts, &state, &HashSet::new());
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].id, "2");
    }

    #[test]
    fn favorites_and_online_and_recent_scopes_and_sort_order() {
        let mut state = SshManagerState::new(true);
        let mut h1 = mk_host("1", "alpha", "192.168.1.10", "ECM");
        h1.favorite = true;
        let h2 = mk_host("2", "beta", "192.168.1.2", "ECM");
        let mut h3 = mk_host("3", "gamma", "10.0.0.5", "leoch");
        h3.protocol = HostProtocol::Rdp;
        state.host_visits.insert("2".into(), 2_000);
        state.host_visits.insert("3".into(), 3_000);

        let all = vec![h1, h2, h3];
        let live = HashSet::from(["2".to_string()]);

        // Default Recent sort in All scope: Favorite -> Online -> Recent -> Name
        let ordered = ssh_page_visible_hosts_from(&all, &state, &live);
        assert_eq!(
            ordered.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec!["1", "2", "3"]
        );

        // Favorites scope
        state.scope = HostScope::Favorites;
        let favs = ssh_page_visible_hosts_from(&all, &state, &live);
        assert_eq!(favs.len(), 1);
        assert_eq!(favs[0].id, "1");

        // Recent scope strictly newest first
        state.scope = HostScope::Recent;
        let recent = ssh_page_visible_hosts_from(&all, &state, &live);
        assert_eq!(
            recent.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec!["3", "2"]
        );

        // Natural IP sort
        state.scope = HostScope::All;
        state.sort = HostSort::Ip;
        let by_ip = ssh_page_visible_hosts_from(&all, &state, &live);
        assert_eq!(
            by_ip.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec!["3", "2", "1"]
        );

        // Protocol filter RDP
        state.proto_filter = HostProtoFilter::Rdp;
        let rdp = ssh_page_visible_hosts_from(&all, &state, &live);
        assert_eq!(rdp.len(), 1);
        assert_eq!(rdp[0].id, "3");
    }

    #[test]
    fn nav_group_filter_keeps_parent_ancestors_visible() {
        let groups = vec![
            SshHostGroup::new("生产环境", "#dc322f", true),
            SshHostGroup::new("生产环境/华东集群", "#dc322f", true),
            SshHostGroup::new("测试", "#268bd2", false),
        ];
        let matched = visible_nav_groups(&groups, "华东", &HashSet::new());
        let names: Vec<&str> = matched.iter().map(|(g, _)| g.name.as_str()).collect();
        assert_eq!(names, vec!["生产环境", "生产环境/华东集群"]);
        assert!(matched[0].1);
        assert!(!matched[1].1);
    }

    #[test]
    fn relative_visit_labels_are_clean() {
        assert_eq!(format_relative_visit(1_000, 1_030), "刚刚");
        assert_eq!(format_relative_visit(1_000, 1_300), "5 分钟前");
        assert_eq!(format_relative_visit(1_000, 8_200), "2 小时前");
        assert_eq!(format_relative_visit(1_000, 1_000 + 3 * 86_400), "3 天前");
    }
}
