//! The list of hosts in their groups. Beside the terminal, beside the settings and on the page for
//! hosts it is one and the same list: what is searched for, what is folded away and how wide it is
//! goes for all of them. On its own page it can be enlarged to fill the page.

use std::collections::{BTreeMap, HashSet};

use gpui::{
    AnyElement, App, Context, Div, ElementId, FontWeight, IntoElement, MouseButton, MouseDownEvent,
    SharedString, Stateful, Window, div, prelude::*, px, rgb, svg,
};
use term_ssh::{HostProtocol, SSH_CONFIG_GROUP, SshHostGroup, SshHostProfile, group_matches_tree};

use crate::host_picks::{Branch, Ticked, can_be_deleted, can_be_picked};
use crate::icons::{Icons, icon, make_tooltip};
use crate::modals::{ConfirmState, HostPane, SshListFilter, WorkspacePage};
use crate::side_panels::ListEdge;
use crate::spaces::parse_hex_rgb;
use crate::tab::TerminalTab;
use crate::text_field::Field;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

/// Between cards, from side to side and from one to the next.
const CARD_GAP: f32 = 6.0;
/// A card gets no narrower than this as long as another one fits into its row.
const CARD_MIN_W: f32 = 230.0;
const LARGE_CARD_MIN_W: f32 = 290.0;
const PADDING: f32 = 10.0;
const INDENT: f32 = 15.0;
pub(crate) const DEFAULT_GROUP: &str = "默认分组";
/// Groups that nobody has given a colour have this one.
const PLAIN_GROUP_COLOR: &str = "#268bd2";

/// A group that is on view.
struct GroupOnView {
    group: SshHostGroup,
    /// Those directly in it, none while it is folded.
    hosts: Vec<SshHostProfile>,
    /// How many there are with those in the groups below.
    count: usize,
    is_folded: bool,
    /// The host that is being added goes here.
    gets_new_host: bool,
    /// `None` where it cannot be ticked.
    ticked: Option<Ticked>,
}

/// The hosts that these windows are connected to.
pub(crate) fn hosts_connected_in<'a>(
    windows: impl IntoIterator<Item = &'a TerminalTab>,
) -> HashSet<&'a str> {
    windows
        .into_iter()
        .flat_map(|tab| &tab.panes)
        .filter(|pane| pane.session.is_ssh() && pane.disconnected_msg.is_none())
        .filter_map(|pane| pane.ssh_profile.as_ref())
        .map(|profile| profile.id.as_str())
        .collect()
}

impl WorkspaceView {
    /// The list at the left edge of the window. `footer` stands below it and does not scroll.
    pub fn render_hosts_sidebar(
        &self,
        width: f32,
        footer: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let can_enlarge = self.page == WorkspacePage::SshManager;
        let footer = footer.or_else(|| self.render_picks_bar(false, cx));
        let groups = self.groups_on_view();
        let is_empty = groups.is_empty();
        let rows = groups
            .into_iter()
            .enumerate()
            .map(|(i, group)| self.render_group(i, group, width, cx).into_any_element())
            .collect::<Vec<_>>();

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
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .p(px(12.0))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.render_host_search(cx).flex_1())
                            .when(can_enlarge, |el| el.child(self.render_enlarge_btn(cx))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(self.render_host_filter(cx).flex_1())
                            .child(self.render_new_group_btn(cx)),
                    )
                    .when(state.new_group_open, |el| {
                        el.child(self.render_group_form(cx))
                    }),
            )
            .child(
                div()
                    .id("host-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(PADDING))
                    .py(px(9.0))
                    .gap(px(5.0))
                    .children(rows)
                    .when(is_empty, |el| el.child(self.render_no_hosts(cx))),
            )
            .children(footer.map(|footer| {
                div()
                    .flex_shrink_0()
                    .p(px(PADDING))
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(footer)
            }))
            .when(self.page == WorkspacePage::Terminal, |el| {
                el.children(self.render_monitor_sheet(cx))
            })
            .child(self.render_list_edge(ListEdge::Hosts, cx))
    }

    /// The list when it fills the page, `width` wide.
    pub(crate) fn render_enlarged_hosts(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let groups = self.groups_on_view();
        let is_empty = groups.is_empty();
        let rows = groups
            .into_iter()
            .enumerate()
            .map(|(i, group)| {
                self.render_large_group(i, group, width, cx)
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .child(
                div()
                    .id("host-wall")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .px(px(20.0))
                    .pt(px(14.0))
                    .pb(px(28.0))
                    .children(rows)
                    .when(is_empty, |el| el.child(self.render_no_hosts(cx))),
            )
            .children(self.render_picks_bar(true, cx).map(|bar| {
                div()
                    .flex_shrink_0()
                    .px(px(20.0))
                    .py(px(PADDING))
                    .bg(theme.sidebar_bg)
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(bar)
            }))
    }

    /// The groups in the order of their tree, without those below a folded one and those that have
    /// nothing to show.
    fn groups_on_view(&self) -> Vec<GroupOnView> {
        let state = &self.ssh_manager;
        let hosts = self.filtered_hosts();
        let mut by_group: BTreeMap<&str, Vec<&SshHostProfile>> = BTreeMap::new();
        for host in &hosts {
            by_group.entry(&host.group).or_default().push(host);
        }
        let is_folded_away = |name: &str| {
            std::iter::successors(name.rsplit_once('/'), |(parent, _)| parent.rsplit_once('/'))
                .any(|(parent, _)| state.is_group_folded(parent))
        };
        let adds_host = self.page == WorkspacePage::SshManager
            && state.pane == HostPane::Form
            && state.form.editing_id.is_none();
        // While the list is narrowed down, only what matches is of interest.
        let is_narrowed = state.is_narrowed();
        let groups = self.host_store.read().tree_groups();
        let ticked = |name: &str| {
            let can_be = self.page == WorkspacePage::SshManager && name != SSH_CONFIG_GROUP;
            can_be.then(|| match state.picks.is_empty() {
                true => Ticked::Nothing,
                false => {
                    let branch = Branch::new(name, &hosts, &groups, !is_narrowed);
                    state.picks.ticked(&branch)
                }
            })
        };
        groups
            .iter()
            .filter(|group| !is_folded_away(&group.name))
            .filter_map(|group| {
                let count = hosts
                    .iter()
                    .filter(|host| group_matches_tree(&host.group, &group.name))
                    .count();
                let gets_new_host = adds_host && state.form.group == group.name;
                let is_kept =
                    !is_narrowed && group.name != SSH_CONFIG_GROUP && group.name != DEFAULT_GROUP;
                if count == 0 && !gets_new_host && !is_kept {
                    return None;
                }
                let is_folded = state.is_group_folded(&group.name);
                let here = by_group.get(group.name.as_str());
                let hosts = here.into_iter().flatten().filter(|_| !is_folded);
                Some(GroupOnView {
                    hosts: hosts.map(|&host| host.clone()).collect(),
                    ticked: ticked(&group.name),
                    group: group.clone(),
                    count,
                    is_folded,
                    gets_new_host,
                })
            })
            .collect()
    }

    /// The hosts that are on view, from the first to the last.
    pub(crate) fn hosts_in_order(&self) -> Vec<SshHostProfile> {
        let groups = self.groups_on_view().into_iter();
        let hosts = groups.flat_map(|group| group.hosts);
        hosts.filter(can_be_picked).collect()
    }

    /// What `picture` stands for can be ticked: under the pointer, and as long as something is, there
    /// is a box in its place. Nothing else moves for that.
    fn tickable(
        &self,
        id: impl Into<ElementId>,
        hover: SharedString,
        picture: impl IntoElement,
        tick_box: Div,
        on_tick: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Div {
        let is_picking = self.is_picking();
        div()
            .relative()
            .flex_shrink_0()
            .child(
                div()
                    .when(is_picking, |el| el.opacity(0.0))
                    .group_hover(hover.clone(), |s| s.opacity(0.0))
                    .child(picture),
            )
            .child(
                div()
                    .id(id)
                    .absolute()
                    // It is easier to hit than the box that is seen.
                    .inset(px(-8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(!is_picking, |el| {
                        el.opacity(0.0).group_hover(hover, |s| s.opacity(1.0))
                    })
                    .on_mouse_down(MouseButton::Left, on_tick)
                    .child(tick_box),
            )
    }

    pub(crate) fn filtered_hosts(&self) -> Vec<SshHostProfile> {
        let store = self.host_store.read();
        let hosts = match self.ssh_manager.filter {
            SshListFilter::All => store.all_hosts(),
            SshListFilter::Saved => store.saved_hosts().to_vec(),
            SshListFilter::SshConfig => store.config_hosts().to_vec(),
        };
        let wanted = self.ssh_manager.search.trim().to_lowercase();
        let matches = |text: &str| text.to_lowercase().contains(&wanted);
        hosts
            .into_iter()
            .filter(|h| {
                [&h.name, &h.host, &h.user, &h.group]
                    .into_iter()
                    .chain(&h.target_asset)
                    .any(|text| matches(text))
            })
            .collect()
    }

    fn render_no_hosts(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let is_searching = !state.search.trim().is_empty();
        let from_config = state.filter == SshListFilter::SshConfig;
        let has_any = !self.host_store.read().all_hosts().is_empty();
        let empty = match (is_searching, from_config) {
            (true, _) => ui::empty_state(theme, "没有匹配的主机", ""),
            (false, true) => ui::empty_state(theme, "~/.ssh/config 里没有主机", ""),
            (false, false) if has_any => ui::empty_state(theme, "还没有保存过主机", ""),
            (false, false) => {
                ui::empty_state(theme, "还没有主机", "先建一个，或者直接在终端里用 ssh 登录")
            }
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .child(empty)
            .map(|el| match (is_searching, from_config) {
                (true, _) => el,
                (false, true) => el.child(self.render_reload_btn(cx)),
                (false, false) => el.child(ui::secondary_icon_btn(
                    theme,
                    "first-host",
                    Icons::PLUS,
                    "新建主机",
                    cx.listener(|this, _, _, cx| this.new_host_in_group(DEFAULT_GROUP, cx)),
                )),
            })
    }

    fn render_reload_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::row_action(
            self.theme,
            "reload-ssh-config",
            "重新读取",
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.host_store.write().reload_ssh_config();
                this.show_toast("已重新读取 ~/.ssh/config", cx);
            }),
        )
    }

    // ---------------------------------------------------------------------------------------------
    // What the list is narrowed down with
    // ---------------------------------------------------------------------------------------------

    pub(crate) fn render_host_search(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = self.theme;
        ui::input_box(theme, self.is_searching_hosts())
            .id("host-search")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.leave_side_inputs(cx);
                    this.mcp_port_focused = false;
                    this.ssh_agent_socket_focused = false;
                    this.audit_search_focused = false;
                    this.ssh_manager.new_group_open = false;
                    this.ssh_manager.search_focused = true;
                }),
            )
            .child(icon(Icons::SEARCH, px(13.0), theme.text_muted))
            .child(self.render_field(
                Field::HostQuery,
                &self.ssh_manager.search,
                "搜索主机名 / IP / 分组…",
                14.0,
                cx,
            ))
    }

    pub(crate) fn render_host_filter(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        ui::segmented(theme).children(SshListFilter::ALL.map(|filter| {
            ui::segment(
                theme,
                ("host-filter", filter as usize),
                filter.label(),
                self.ssh_manager.filter == filter,
                cx.listener(move |this, _, _, cx| {
                    this.ssh_manager.filter = filter;
                    cx.notify();
                }),
            )
            .flex_1()
        }))
    }

    pub(crate) fn render_new_group_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::row_action(
            self.theme,
            "new-group",
            "+ 分组",
            cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                let state = &mut this.ssh_manager;
                state.new_group_open = !state.new_group_open;
                state.new_group_parent = None;
                state.search_focused = false;
                cx.notify();
            }),
        )
        .h(px(29.0))
        .rounded(ui::CONTROL_RADIUS)
        .text_color(self.theme.text_primary)
    }

    /// Makes the list as large as the page.
    fn render_enlarge_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::square_btn(
            self.theme,
            "enlarge-hosts",
            Icons::GROW,
            self.theme.accent_warp,
            "放大列表",
            cx.listener(|this, _, _, cx| this.toggle_enlarged_hosts(cx)),
        )
    }

    // ---------------------------------------------------------------------------------------------
    // Groups
    // ---------------------------------------------------------------------------------------------

    fn render_group(
        &self,
        i: usize,
        on_view: GroupOnView,
        list_w: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let group = &on_view.group;
        let depth = group.depth() as f32;
        let cards_w = list_w - 2.0 * PADDING - depth * INDENT - 8.0;
        let is_picking = self.is_picking();
        let hover: SharedString = format!("host-group-{i}").into();
        let header = self
            .group_header(i, &on_view, hover.clone(), cx)
            .h(px(29.0))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_command)
                    .child(group.leaf_name().to_string()),
            )
            .when(group.is_production, |el| {
                el.child(ui::production_tag(theme))
            })
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .child(on_view.count.to_string()),
            )
            .child(div().flex_1())
            // On top of the end of a long name instead of pushing it together.
            .children((!is_picking).then(|| {
                self.group_tools(i, &on_view, hover, cx)
                    .absolute()
                    .right(px(34.0))
                    .pl(px(6.0))
                    .bg(theme.hover_bg)
            }))
            .children((group.name != SSH_CONFIG_GROUP && !is_picking).then(|| {
                let name = group.name.clone();
                ui::boxed_icon_btn(
                    theme,
                    format!("group-new-host-{i}"),
                    Icons::PLUS,
                    format!("在「{}」里新建主机", group.leaf_name()),
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.new_host_in_group(&name, cx);
                    }),
                )
            }));

        let is_folded = on_view.is_folded;
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .when(depth > 0.0, |el| {
                el.ml(px((depth - 1.0) * INDENT))
                    .pl(px(INDENT - 1.0))
                    .border_l_1()
                    .border_color(theme.border_subtle)
            })
            .child(header)
            .when(!is_folded, |el| {
                el.child(
                    self.render_cards(i, on_view, cards_w, CARD_MIN_W, cx)
                        .ml(px(8.0)),
                )
            })
    }

    fn render_large_group(
        &self,
        i: usize,
        on_view: GroupOnView,
        list_w: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let group = &on_view.group;
        let hover: SharedString = format!("host-group-{i}").into();
        let is_picking = self.is_picking();
        // The groups above it are named too, now that they are not shown as a tree.
        let path = group.name.rsplit_once('/').map(|(above, _)| {
            div()
                .flex_shrink_0()
                .text_color(theme.text_muted)
                .child(format!("{} / ", above.replace('/', " / ")))
        });
        let own_count = match on_view.is_folded {
            true => on_view.count,
            false => on_view.hosts.len(),
        };
        let header = self
            .group_header(i, &on_view, hover.clone(), cx)
            .h(px(34.0))
            .mx(px(-6.0))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .children(path)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(group.leaf_name().to_string()),
                    ),
            )
            .when(group.is_production, |el| {
                el.child(ui::production_tag(theme))
            })
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(format!("{own_count} 台")),
            )
            .child(div().flex_1())
            .children((!is_picking).then(|| self.group_tools(i, &on_view, hover, cx)))
            .children((group.name != SSH_CONFIG_GROUP && !is_picking).then(|| {
                let name = group.name.clone();
                ui::secondary_icon_btn(
                    theme,
                    format!("group-new-host-{i}"),
                    Icons::PLUS,
                    "新建主机",
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.new_host_in_group(&name, cx);
                    }),
                )
                .h(px(27.0))
                .px(px(10.0))
                .text_size(px(11.0))
            }));

        let is_folded = on_view.is_folded;
        div()
            .flex()
            .flex_col()
            .pb(px(if is_folded { 4.0 } else { 14.0 }))
            .child(header)
            .when(!is_folded, |el| {
                el.child(
                    self.render_cards(i, on_view, list_w - 40.0, LARGE_CARD_MIN_W, cx)
                        .mt(px(2.0)),
                )
            })
    }

    /// The line of a group, up to its name. A click folds the group.
    fn group_header(
        &self,
        i: usize,
        on_view: &GroupOnView,
        hover: SharedString,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let name = on_view.group.name.clone();
        let clicked = on_view.group.clone();
        let dot = group_dot(&on_view.group);
        let dot = match on_view.ticked {
            None => dot,
            Some(ticked) => {
                let name = name.clone();
                self.tickable(
                    ("tick-group", i),
                    hover.clone(),
                    dot,
                    // The dot has less room around it than the icon of a host.
                    tick_box(theme, ticked).size(px(13.0)).mr(px(2.0)),
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.leave_side_inputs(cx);
                        this.toggle_picked_group(&name, cx);
                    }),
                )
            }
        };
        div()
            .id(("host-group", i))
            .group(hover)
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .px(px(6.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.ssh_manager.toggle_group(&name);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev, _, cx| this.open_group_menu(&clicked, ev, cx)),
            )
            .child(icon(
                match on_view.is_folded {
                    true => Icons::CHEVRON_RIGHT,
                    false => Icons::CHEVRON_DOWN,
                },
                px(12.0),
                theme.text_muted,
            ))
            .child(dot)
    }

    /// What can be done with a group, shown under the pointer.
    fn group_tools(
        &self,
        i: usize,
        on_view: &GroupOnView,
        hover: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let group = &on_view.group;
        let is_own = group.name != SSH_CONFIG_GROUP;
        let parent = group.name.clone();
        let opened = group.name.clone();
        let deleted = can_be_deleted(&group.name).then(|| group.name.clone());
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .opacity(0.0)
            .group_hover(hover, |s| s.opacity(1.0))
            .when(!is_own, |el| el.child(self.render_reload_btn(cx)))
            .when(is_own, |el| {
                el.child(ui::row_action(
                    theme,
                    format!("group-add-{i}"),
                    "+ 子组",
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.new_group_below(&parent, cx);
                    }),
                ))
            })
            .when(on_view.count > 0, |el| {
                el.child(
                    ui::row_action(
                        theme,
                        format!("group-open-{i}"),
                        "全连",
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_host_group_in_space(&opened, cx);
                        }),
                    )
                    .text_color(theme.accent_warp)
                    .tooltip(make_tooltip(
                        format!("连接这一组的 {} 台主机", on_view.count),
                        theme,
                    )),
                )
            })
            .when_some(deleted, |el, name| {
                el.child(ui::icon_btn(
                    theme,
                    format!("group-delete-{i}"),
                    Icons::TRASH,
                    "删除分组",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ask_to_delete_group(&name, cx);
                    }),
                ))
            })
    }

    /// A new group, at the top or below another one.
    pub(crate) fn render_group_form(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const COLORS: [&str; 6] = [
            PLAIN_GROUP_COLOR,
            "#dc322f",
            "#2aa198",
            "#b58900",
            "#6c71c4",
            "#859900",
        ];
        let theme = self.theme;
        let state = &self.ssh_manager;
        let parent = state.new_group_parent.as_deref();
        let groups = self.host_store.read().groups().to_vec();
        let top = ui::suggestion(
            theme,
            "new-group-parent-none",
            "顶级分组",
            parent.is_none(),
            cx.listener(|this, _, _, cx| {
                this.ssh_manager.new_group_parent = None;
                cx.notify();
            }),
        );
        let parents = groups
            .into_iter()
            .enumerate()
            .map(|(i, group)| {
                ui::suggestion(
                    theme,
                    ("new-group-parent", i),
                    group.display_breadcrumb(),
                    parent == Some(group.name.as_str()),
                    cx.listener(move |this, _, _, cx| {
                        let state = &mut this.ssh_manager;
                        state.new_group_parent = Some(group.name.clone());
                        state.new_group_color = group.color_hex.clone();
                        state.new_group_is_prod |= group.is_production;
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();
        let colors = COLORS
            .into_iter()
            .enumerate()
            .map(|(i, hex)| {
                ui::dot(16.0, rgb(parse_hex_rgb(hex, 0x268bd2)))
                    .id(("new-group-color", i))
                    .cursor_pointer()
                    .border_2()
                    .border_color(match state.new_group_color == hex {
                        true => theme.text_command,
                        false => gpui::transparent_black(),
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.ssh_manager.new_group_color = hex.into();
                            cx.notify();
                        }),
                    )
            })
            .collect::<Vec<_>>();

        div()
            .id("new-group-form")
            .flex()
            .flex_col()
            .gap(px(9.0))
            .p(px(10.0))
            .rounded(ui::CONTROL_RADIUS)
            .bg(theme.card_bg)
            .border_1()
            .border_color(theme.border_strong)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(ui::input_box(theme, true).child(self.render_field(
                Field::GroupName,
                &state.new_group_name,
                "分组名称",
                14.0,
                cx,
            )))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(ui::caption(theme, "父分组").pr_1())
                    .child(top)
                    .children(parents),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex().gap_1().children(colors))
                    .child(ui::checkbox_row(
                        theme,
                        "new-group-prod",
                        "生产环境",
                        state.new_group_is_prod,
                        cx.listener(|this, _, _, cx| {
                            let state = &mut this.ssh_manager;
                            state.new_group_is_prod = !state.new_group_is_prod;
                            cx.notify();
                        }),
                    )),
            )
            .child(
                ui::button_row(theme, "")
                    .child(
                        ui::secondary_btn(
                            theme,
                            "cancel-new-group",
                            "取消",
                            cx.listener(|this, _, _, cx| {
                                this.ssh_manager.new_group_open = false;
                                cx.notify();
                            }),
                        )
                        .h(px(28.0)),
                    )
                    .child(
                        ui::primary_btn(
                            theme,
                            "confirm-new-group",
                            "创建分组",
                            cx.listener(|this, _, _, cx| this.ssh_manager_create_group(cx)),
                        )
                        .h(px(28.0)),
                    ),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // Hosts
    // ---------------------------------------------------------------------------------------------

    /// The hosts of a group in as many columns as fit into `width`.
    fn render_cards(
        &self,
        group: usize,
        on_view: GroupOnView,
        width: f32,
        min_w: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let columns = ((width + CARD_GAP) / (min_w + CARD_GAP)).floor().max(1.0);
        let live = self.live_host_ids();
        let new_host = (!on_view.is_folded && on_view.gets_new_host).then(|| {
            card_box(theme)
                .bg(theme.card_bg)
                .border_color(theme.accent_warp)
                .child(
                    div()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(12.0))
                                .text_color(theme.text_muted)
                                .child(icon(Icons::SERVER, px(13.0), theme.chosen_text))
                                .child("新主机"),
                        )
                        .child(
                            div()
                                .pt(px(2.0))
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child("还没保存"),
                        ),
                )
        });
        let cards = on_view
            .hosts
            .into_iter()
            .enumerate()
            .map(|(i, host)| {
                let is_live = live.contains(host.id.as_str());
                self.render_card(group * 1000 + i, host, is_live, cx)
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .grid()
            .grid_cols(columns as u16)
            .gap(px(CARD_GAP))
            .children(cards)
            .children(new_host)
    }

    /// The hosts that a session is connected to.
    pub(crate) fn live_host_ids(&self) -> HashSet<&str> {
        hosts_connected_in(&self.tabs)
    }

    pub(crate) fn is_host_live(&self, id: &str) -> bool {
        self.live_host_ids().contains(id)
    }

    fn render_card(
        &self,
        i: usize,
        host: SshHostProfile,
        is_live: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let on_page = self.page == WorkspacePage::SshManager;
        let is_rdp = host.protocol == HostProtocol::Rdp;
        let state = &self.ssh_manager;
        let is_picking = self.is_picking();
        let is_ticked = is_picking && state.picks.has(&host.id);
        // On its own page the one that is shown, elsewhere the one that the session in front is on.
        let is_chosen = match on_page {
            true => {
                !is_picking
                    && state.pane != HostPane::Closed
                    && state.selected_id.as_deref() == Some(host.id.as_str())
            }
            false => {
                let profile = self.active_tab().and_then(|tab| tab.ssh_profile.as_ref());
                self.page == WorkspacePage::Terminal && profile.is_some_and(|p| p.id == host.id)
            }
        };
        let hover: SharedString = format!("host-card-{i}").into();
        let address = host.display_address();
        let is_own = can_be_picked(&host);
        let has_menu = self.has_host_menu(&host.id);
        let (pressed, connected, edited, deleted) =
            (host.clone(), host.clone(), host.clone(), host.clone());
        let clicked = host.clone();
        let picture = icon(
            match is_rdp {
                true => Icons::MONITOR,
                false => Icons::SERVER,
            },
            px(13.0),
            theme.chosen_text,
        );
        let picture = match on_page && is_own {
            false => picture.into_any_element(),
            true => {
                let host = host.clone();
                self.tickable(
                    ("tick-host", i),
                    hover.clone(),
                    picture,
                    ui::checkbox(theme, is_ticked),
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.leave_side_inputs(cx);
                        match ev.modifiers.shift {
                            true => {
                                this.pick_with_click(&host, &ev.modifiers, cx);
                            }
                            false => this.toggle_pick(&host, cx),
                        }
                    }),
                )
                .into_any_element()
            }
        };

        card_box(theme)
            .id(("host-card", i))
            .group(hover.clone())
            .cursor_pointer()
            // On the page they lie on the ground that they have in the sidebar.
            .when(on_page && state.enlarged, |el| {
                el.bg(theme.card_bg).shadow(theme.card_shadow())
            })
            .map(|el| match is_chosen {
                _ if is_ticked => el.bg(theme.chosen_bg).border_color(theme.accent_warp),
                true if on_page => el.bg(theme.card_bg).border_color(theme.accent_warp),
                true => el.bg(theme.card_bg).border_color(theme.border_strong),
                false => el.hover(move |s| s.bg(theme.hover_bg)),
            })
            .when(has_menu && !is_ticked && !is_chosen, |el| {
                el.bg(theme.hover_bg).border_color(theme.border_strong)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.leave_side_inputs(cx);
                    if this.page != WorkspacePage::SshManager {
                        this.start_ssh_connect(pressed.clone(), None, cx);
                    } else if this.pick_with_click(&pressed, &ev.modifiers, cx) {
                        // It was not about this one alone.
                    } else if ev.click_count == 2 {
                        this.connect_from_page(pressed.clone(), cx);
                    } else {
                        this.ssh_manager.picks.go_on_from(&pressed.id);
                        this.ssh_manager_select_host(pressed.clone(), cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev, _, cx| this.open_host_menu(&clicked, ev, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(picture)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_command)
                                    .child(host.name.clone()),
                            )
                            .children(host_badge(theme, &host))
                            .when(is_live, |el| el.child(ui::dot(6.0, theme.accent_green))),
                    )
                    .child(
                        div()
                            .pt(px(2.0))
                            .truncate()
                            .font_family(self.settings.font_family.clone())
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(address),
                    ),
            )
            // They lie on the end of a long name, so the card needs no room for them.
            .when(!on_page, |el| {
                el.child(
                    div()
                        .absolute()
                        .right(px(42.0))
                        .flex()
                        .rounded(px(6.0))
                        .bg(theme.hover_bg)
                        .opacity(0.0)
                        .group_hover(hover.clone(), |s| s.opacity(1.0))
                        .child(ui::icon_btn(
                            theme,
                            format!("host-edit-{i}"),
                            Icons::EDIT,
                            "编辑主机",
                            false,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_ssh_manager_page(Some(edited.clone()), cx);
                            }),
                        ))
                        .when(is_own, |el| {
                            el.child(ui::icon_btn(
                                theme,
                                format!("host-delete-{i}"),
                                Icons::TRASH,
                                "删除主机",
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let hosts = std::slice::from_ref(&deleted);
                                    this.ask_first(ConfirmState::hosts(hosts, &[]), cx);
                                }),
                            ))
                        }),
                )
            })
            .when(!is_picking, |el| {
                el.child(play_btn(
                    theme,
                    i,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.connect_from_page(connected.clone(), cx);
                    }),
                ))
            })
    }
}

/// The colour that a group has been given, in front of its name.
pub(crate) fn group_dot(group: &SshHostGroup) -> Div {
    ui::dot(7.0, rgb(parse_hex_rgb(&group.color_hex, 0x268bd2)))
}

fn tick_box(theme: Theme, ticked: Ticked) -> Div {
    match ticked {
        Ticked::Nothing => ui::checkbox(theme, false),
        Ticked::Some => ui::half_checkbox(theme),
        Ticked::All => ui::checkbox(theme, true),
    }
}

/// The outline of the card for a host.
fn card_box(theme: Theme) -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .h(px(56.0))
        .px(px(10.0))
        .rounded(ui::CONTROL_RADIUS)
        .bg(theme.app_bg)
        .border_1()
        .border_color(theme.border_subtle)
}

/// How the host is reached when that is not directly.
pub(crate) fn host_badge(theme: Theme, host: &SshHostProfile) -> Option<Div> {
    let jump = host.proxy_jump.as_deref().unwrap_or_default().trim();
    if host.protocol == HostProtocol::Rdp {
        let text = match jump.is_empty() {
            true => "RDP",
            false => "RDP·隧道",
        };
        let bg = theme.accent_purple.opacity(0.13);
        return Some(ui::tag(text, bg, theme.accent_purple));
    }
    let text = host.bastion_mode.short_badge()?;
    Some(ui::tag(text, theme.chosen_bg, theme.chosen_text))
}

/// Connects to a host. It is the only way to do so with one click everywhere.
pub(crate) fn play_btn(
    theme: Theme,
    i: usize,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let hover: SharedString = format!("host-play-{i}").into();
    div()
        .id(("host-play", i))
        .group(hover.clone())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(25.0))
        .rounded(px(6.0))
        .bg(theme.chosen_bg)
        .hover(move |s| s.bg(theme.accent_fill))
        .tooltip(make_tooltip("连接", theme))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(
            svg()
                .data(Icons::PLAY)
                .size(px(12.0))
                .flex_shrink_0()
                .text_color(theme.chosen_text)
                .group_hover(hover, move |s| s.text_color(theme.accent_fg)),
        )
}
