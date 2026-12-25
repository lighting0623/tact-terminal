use std::time::Duration;

use gpui::{
    Animation, AnimationExt, BoxShadow, Context, FontWeight, Hsla, IntoElement, MouseButton,
    SharedString, Window, WindowControlArea, div, ease_out_quint, point, prelude::*, px, relative,
    rgb,
};
use term_core::{TermLine, ViewportMode};
use term_mcp::McpSecurityPolicy;
use uuid::Uuid;

use crate::icons::{Icons, app_logo, icon};
use crate::modals::{ActiveModal, WorkspacePage};
use crate::render_blocks::short_path;
use crate::render_panels::TABBAR_H;
use crate::shortcuts::ShortcutAction;
use crate::side_panels::MONITOR_PANEL_W;
use crate::spaces::{HeroRect, OverviewGridLayout, Space, SpaceKind, parse_hex_rgb};
use crate::tab::{Bottom, TerminalTab};
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

/// What a workspace has to show at the moment.
#[derive(Clone)]
pub struct SpacePreviewSnapshot {
    space: Space,
    is_active: bool,
    tabs: Vec<MiniTab>,
    /// The name, the host, the folder and the branch of the current one.
    title: Option<String>,
    host: Option<String>,
    folder: Option<String>,
    branch: Option<String>,
    recent_blocks: Vec<MiniBlock>,
    /// The text of a program that has the screen for itself.
    screen_lines: Vec<String>,
    parts: WindowParts,
    /// Goes to the right end below the card.
    about: String,
}

impl SpacePreviewSnapshot {
    /// Where one is in it, in a few words.
    fn place_label(&self) -> String {
        match (&self.host, &self.folder, &self.space.bound_group) {
            (Some(host), Some(folder), _) => format!("{host} · {folder}"),
            (None, Some(folder), _) => folder.clone(),
            (_, None, Some(group)) => format!("绑定分组 · {group}"),
            (_, None, None) => "没有终端".to_string(),
        }
    }

    fn icon(&self) -> &'static [u8] {
        let is_remote = self.host.is_some() || self.space.bound_group.is_some();
        match (self.space.kind.is_agent(), is_remote) {
            (true, _) => Icons::BOT,
            (false, true) => Icons::SERVER,
            (false, false) => Icons::TERMINAL,
        }
    }
}

#[derive(Clone)]
struct MiniTab {
    title: String,
    is_current: bool,
    is_remote: bool,
}

#[derive(Clone)]
struct MiniBlock {
    command: String,
    output: Vec<String>,
    is_remote: bool,
    has_failed: bool,
}

/// The first `count` lines that have something in them.
fn text_lines<'a>(lines: impl IntoIterator<Item = &'a TermLine>, count: usize) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| line.to_plain_text().trim_end().to_string())
        .filter(|line| !line.is_empty())
        .take(count)
        .collect()
}

impl WorkspaceView {
    pub(crate) fn build_space_preview(&self, sp: &Space) -> SpacePreviewSnapshot {
        let active_space_id = self.active_space_id();
        let is_active = sp.id == active_space_id;
        let tab_indices = self.tab_indices_in_space(sp.id);
        let tab_count = tab_indices.len();

        // Pick the active tab inside this space (matching last_active_tab or current active_tab)
        let focus_tab_idx = if is_active {
            (self.active_tab < self.tabs.len() && self.tabs[self.active_tab].space_id == sp.id)
                .then_some(self.active_tab)
                .or_else(|| tab_indices.first().copied())
        } else {
            sp.last_active_tab
                .and_then(|tid| {
                    tab_indices
                        .iter()
                        .copied()
                        .find(|&i| self.tabs[i].tab_id == tid)
                })
                .or_else(|| tab_indices.first().copied())
        };
        let focus_tab = focus_tab_idx.and_then(|idx| self.tabs.get(idx));

        // The current one is among them, however many there are.
        let current = tab_indices.iter().position(|&i| Some(i) == focus_tab_idx);
        let tabs: Vec<MiniTab> = tab_indices
            .iter()
            .skip(current.unwrap_or(0).saturating_sub(4))
            .take(5)
            .map(|&idx| {
                let tab = &self.tabs[idx];
                MiniTab {
                    title: tab.tab_title(),
                    is_current: Some(idx) == focus_tab_idx,
                    is_remote: tab.session.is_ssh(),
                }
            })
            .collect();

        let host = focus_tab
            .filter(|tab| tab.session.is_ssh())
            .map(|tab| tab.tab_title());
        let folder = focus_tab.map(|tab| {
            let home = tab.session.completion_env().home_dir();
            short_path(&tab.session.cwd(), &home)
        });
        let branch = focus_tab.and_then(|tab| {
            let branch = tab.prompt_context.git_branch.clone();
            branch.or_else(|| tab.session.git_branch())
        });
        let (blocks, bottom) = focus_tab.map_or((Vec::new(), Bottom::Input), |tab| tab.screen());
        let recent_blocks: Vec<MiniBlock> = blocks[blocks.len().saturating_sub(6)..]
            .iter()
            .map(|block| MiniBlock {
                command: block.command.clone(),
                output: text_lines(block.output_lines_arc().iter(), 3),
                is_remote: block.is_remote,
                has_failed: block.status.exit_code().is_some_and(|code| code != 0),
            })
            .collect();
        let screen_lines = focus_tab
            .filter(|tab| {
                recent_blocks.is_empty() || tab.session.viewport_mode() != ViewportMode::Blocks
            })
            .map(|tab| text_lines(&tab.session.alt_screen_snapshot().0, 10))
            .unwrap_or_default();

        let panels = self.panel_layout_for(focus_tab);
        let width = |shown: bool, full: f32| if shown { full } else { 0.0 };
        let has_dock = focus_tab.is_none_or(|t| t.session.viewport_mode() == ViewportMode::Blocks)
            && bottom != Bottom::Running;
        let left = width(panels.left, self.left_panel_w());
        let parts = WindowParts {
            windows: if self.lists_windows() { left } else { 0.0 },
            hosts: if self.lists_windows() { 0.0 } else { left },
            sftp: width(panels.sftp, self.sftp_panel_w_for(focus_tab)),
            monitor: width(panels.monitor, MONITOR_PANEL_W),
            dock: width(
                has_dock,
                self.dock_height(
                    focus_tab.map_or(1, |t| t.editor.line_count()),
                    self.settings.line_height_px(),
                ),
            ),
        };

        let count = (tab_count > 0).then(|| format!("{tab_count} 个窗口"));
        let place = match (&sp.bound_group, tab_count) {
            (Some(group), _) => Some(group.clone()),
            (None, 0) => None,
            (None, _) => Some(if host.is_some() { "SSH" } else { "本地" }.to_string()),
        };
        let about: Vec<_> = place.into_iter().chain(count).collect();

        SpacePreviewSnapshot {
            space: sp.clone(),
            is_active,
            tabs,
            title: focus_tab.map(TerminalTab::tab_title),
            host,
            folder,
            branch,
            recent_blocks,
            screen_lines,
            parts,
            about: about.join(" · "),
        }
    }

    /// The workspaces to go to, below their button in the title bar.
    pub fn render_spaces_popover(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let (agents, own): (Vec<_>, Vec<_>) = self
            .spaces
            .iter()
            .enumerate()
            .partition(|(_, space)| space.kind.is_agent());
        let mut rows = |spaces: Vec<(usize, &Space)>| {
            spaces
                .into_iter()
                .map(|(i, space)| {
                    render_popover_space_row(theme, i, self.build_space_preview(space), cx)
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        let (agents, own) = (rows(agents), rows(own));
        // One of the two things at the bottom.
        let action = |id: &'static str, svg, label: String, color: Hsla| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(5.0))
                .px_2()
                .py(px(3.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(color)
                .hover(move |s| s.bg(theme.hover_bg))
                .child(icon(svg, px(12.0), color))
                .child(label)
        };
        let overview_key = self
            .settings
            .shortcuts
            .tooltip_suffix(ShortcutAction::ToggleSpacesOverview);

        div()
            .id("spaces-popover-bridge")
            .absolute()
            .top(px(38.0))
            // Next to the list of windows, the button has one more at its right.
            .right(px(if self.windows_at_side() { 41.0 } else { 10.0 }))
            .pt(px(8.0))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.set_space_popover_hover(*hovered, cx);
            }))
            .child(
                div()
                    .id("spaces-popover-card")
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .w(px(352.0))
                    .max_h(px(540.0))
                    .rounded(ui::POPOVER_RADIUS)
                    .bg(theme.popup_bg)
                    .border_1()
                    .border_color(theme.border_strong)
                    .shadow(theme.modal_shadows())
                    .overflow_hidden()
                    .child(
                        div()
                            .id("spaces-popover-scroll")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_2()
                            .children(own)
                            .when(!agents.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px_2()
                                        .pt_2()
                                        .pb_1()
                                        .mt_1p5()
                                        .border_t_1()
                                        .border_color(theme.border_subtle)
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text_muted)
                                        .child("AI 协同空间")
                                        .when(self.completed_agent_space_count() > 0, |el| {
                                            el.child(ui::row_action(
                                                theme,
                                                "popover-clean-agents",
                                                "清理已完成",
                                                cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.cleanup_completed_agent_spaces(cx);
                                                }),
                                            ))
                                        }),
                                )
                                .children(agents)
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .py_2()
                            .rounded_b(ui::POPOVER_INNER_RADIUS)
                            .bg(theme.popup_footer_bg)
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .child(
                                action(
                                    "popover-new-space",
                                    Icons::PLUS,
                                    "新建工作区".into(),
                                    theme.text_secondary,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_new_space_modal(cx);
                                    }),
                                ),
                            )
                            .child(
                                action(
                                    "popover-open-overview",
                                    Icons::SPACES_GRID,
                                    format!("全部工作区{overview_key}"),
                                    theme.accent_warp,
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_spaces_overview(cx);
                                    }),
                                ),
                            ),
                    )
                    .with_animation(
                        ("spaces-pop-enter", self.space_popover_seq),
                        Animation::new(Duration::from_millis(190)).with_easing(ease_out_quint()),
                        |el, delta| {
                            el.mt(px((1.0 - delta) * -10.0))
                                .opacity(0.15 + 0.85 * delta)
                        },
                    ),
            )
    }

    /// The name of the workspace that has just been switched to.
    pub fn render_space_switch_hud(&self) -> impl IntoElement + use<> {
        let theme = self.theme;
        let Some((seq, name, _, active_idx, total)) = self.space_hud.clone() else {
            return div().into_any_element();
        };
        div()
            .absolute()
            .top(px(52.0))
            .right(px(14.0))
            .child(
                notice_box(theme)
                    .child(name)
                    .child(
                        div()
                            .text_color(theme.text_muted)
                            .child(format!("{} / {total}", active_idx + 1)),
                    )
                    .with_animations(
                        ("space-hud-anim", seq),
                        vec![
                            Animation::new(Duration::from_millis(190))
                                .with_easing(ease_out_quint()),
                            Animation::new(Duration::from_millis(500)),
                            Animation::new(Duration::from_millis(240))
                                .with_easing(ease_out_quint()),
                        ],
                        |el, phase, delta| match phase {
                            0 => el.mt(px((1.0 - delta) * -12.0)).opacity(delta),
                            1 => el.opacity(1.0),
                            _ => el.mt(px(delta * -6.0)).opacity(1.0 - delta),
                        },
                    ),
            )
            .into_any_element()
    }

    /// A short word on what has just happened, below the title bar of every page. It goes away by
    /// itself.
    pub fn render_toast(&self, toast: crate::workspace::Toast) -> impl IntoElement + use<> {
        div()
            .absolute()
            .top(px(54.0))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                notice_box(self.theme)
                    .max_w(px(560.0))
                    .child(div().min_w_0().truncate().child(toast.text))
                    .with_animation(
                        ("toast-enter", toast.seq),
                        Animation::new(Duration::from_millis(170)).with_easing(ease_out_quint()),
                        |el, delta| el.mt(px((1.0 - delta) * -10.0)).opacity(delta),
                    ),
            )
    }

    /// Top-center animated connection progress card shown while dialing an SSH or RDP host,
    /// with a smooth GPU-animated sweeping bar, 3-dot wave, elapsed timer, and instant Cancel button.
    pub fn render_connecting_card(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if matches!(
            self.modal,
            ActiveModal::PasswordPrompt(_) | ActiveModal::LoginQuestion(_)
        ) {
            return None;
        }
        let st = self.connecting.as_ref()?;
        let theme = self.theme;
        let elapsed_secs = st.started_at.elapsed().as_secs_f32();
        let reduce = cx.reduce_motion();
        if !reduce {
            window.request_animation_frame();
        }
        // Smooth continuous sweep (0.0 -> 1.0 -> 0.0 every 1.4s) + 3-dot wave pulse
        let phase = (elapsed_secs / 1.4) % 1.0;
        let sweep_t = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
        let bar_w = 112.0_f32;
        let card_w = 368.0_f32;
        let bar_x = sweep_t * (card_w - bar_w);

        let dot_alpha = |idx: usize| -> f32 {
            if reduce {
                return 0.75;
            }
            let wave = ((elapsed_secs * 5.2 - idx as f32 * 0.85).sin() + 1.0) * 0.5;
            0.28 + 0.72 * wave
        };
        let elapsed_label = format!("{elapsed_secs:.1}s");
        let host_name = st.host_name.clone();
        let subtitle = format!("{} · {}", st.detail, st.endpoint);
        let accent = theme.accent_warp;

        Some(
            div()
                .absolute()
                .top(px(54.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id(("connecting-card", st.id))
                        .occlude()
                        .relative()
                        .w(px(card_w))
                        .overflow_hidden()
                        .rounded(px(12.0))
                        .bg(theme.popup_bg)
                        .border_1()
                        .border_color(theme.border_strong)
                        .shadow(theme.popover_shadows())
                        // Top sweeping accent shimmer track
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.5))
                                .bg(theme.hover_bg)
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left(px(bar_x))
                                        .w(px(bar_w))
                                        .h_full()
                                        .rounded_full()
                                        .bg(accent),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .px_3p5()
                                .py_2p5()
                                .pt(px(11.0))
                                // Pulsing icon badge
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(30.0))
                                        .rounded(px(8.0))
                                        .bg(theme.active_tab_bg)
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .child(icon(Icons::SERVER, px(14.0), accent)),
                                )
                                // Host title, live wave dots & endpoint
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
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(12.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.text_primary)
                                                        .child(host_name),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(3.0))
                                                        .children((0..3).map(|idx| {
                                                            let mut c = accent;
                                                            c.a *= dot_alpha(idx);
                                                            div()
                                                                .size(px(4.5))
                                                                .rounded_full()
                                                                .bg(c)
                                                        })),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_size(px(11.0))
                                                        .text_color(theme.text_muted)
                                                        .child(elapsed_label),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(11.0))
                                                .text_color(theme.text_muted)
                                                .child(subtitle),
                                        ),
                                )
                                // Instant cancel button
                                .child(ui::secondary_btn(
                                    theme,
                                    "cancel-connecting-btn",
                                    "取消",
                                    cx.listener(|this, _, _, cx| {
                                        this.cancel_connecting(cx);
                                    }),
                                )),
                        )
                        .with_animation(
                            ("connecting-enter", st.id),
                            Animation::new(Duration::from_millis(180))
                                .with_easing(ease_out_quint()),
                            |el, delta| el.mt(px((1.0 - delta) * -10.0)).opacity(0.2 + 0.8 * delta),
                        ),
                ),
        )
    }

    /// All spaces as cards.
    pub fn render_spaces_overview_page(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let vp = window.viewport_size();
        let layout = OverviewGridLayout::compute(f32::from(vp.width), f32::from(vp.height));
        self.render_spaces_overview_surface(
            layout,
            &[],
            false,
            window.is_fullscreen(),
            window.is_maximized(),
            cx,
        )
    }

    /// The overview standing still, and above it the spaces that are on their way between their card
    /// and the whole window.
    ///
    /// GPUI cannot draw a page at another scale. So the frame of a moving space grows or shrinks
    /// while it changes over from what the card shows to the page itself, which stays in its place
    /// and is only cut off at the frame.
    pub fn render_space_zooms(
        &mut self,
        zooms: &[(Uuid, f32)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let vp = window.viewport_size();
        let (win_w, win_h) = (f32::from(vp.width), f32::from(vp.height));
        let layout = OverviewGridLayout::compute(win_w, win_h);
        let scroll_y = f32::from(self.overview_scroll_handle.offset().y);
        let in_overview = self.page == WorkspacePage::SpacesOverview;
        let moving: Vec<Uuid> = zooms.iter().map(|(id, _)| *id).collect();
        let overview = self.render_spaces_overview_surface(
            layout,
            &moving,
            !in_overview,
            window.is_fullscreen(),
            window.is_maximized(),
            cx,
        );

        let mut layers = Vec::new();
        for &(id, open) in zooms {
            let Some(idx) = self.spaces.iter().position(|sp| sp.id == id) else {
                continue;
            };
            let is_active = idx == self.active_space;
            let rect = HeroRect::lerp(
                layout.card_rect(idx, scroll_y),
                HeroRect::full_window(win_w, win_h),
                open,
            );
            let page_opacity = page_opacity(open);
            let page = (is_active && page_opacity > 0.0).then(|| {
                let now = self.page;
                if in_overview {
                    self.page = self.overview_from;
                }
                let page = self.render_page(window, cx);
                self.page = now;
                div()
                    .absolute()
                    .left(px(-rect.x))
                    .top(px(-rect.y))
                    .w(px(win_w))
                    .h(px(win_h))
                    .bg(theme.app_bg_solid)
                    .opacity(page_opacity)
                    .child(page)
            });

            // It is lifted while it moves, and lies on the overview again at either end.
            let lift = 4.0 * open * (1.0 - open);
            let shadows = theme
                .overview_card_shadows()
                .into_iter()
                .map(|shadow| BoxShadow {
                    offset: point(shadow.offset.x, shadow.offset.y + px(8.0 * lift)),
                    blur_radius: shadow.blur_radius + px(18.0 * lift),
                    ..shadow
                })
                .collect::<Vec<_>>();
            // A growing card shows to the end what it showed when it was chosen.
            let snap = match &self.chosen_card {
                Some((chosen, snap)) if *chosen == id && !in_overview => snap.clone(),
                _ => self.build_space_preview(&self.spaces[idx]),
            };
            let radius = px(CARD_RADIUS * (1.0 - open));
            layers.push(
                div()
                    .id(("space-zoom", idx))
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .rounded(radius)
                    .shadow(shadows)
                    .overflow_hidden()
                    .occlude()
                    .child(render_space_miniature(
                        theme,
                        &self.settings.font_family,
                        &snap,
                        layout.card_w,
                        open,
                    ))
                    .children(page)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(radius)
                            .map(|el| card_border(el, is_active && in_overview))
                            .border_color(theme.border_strong.opacity(1.0 - open))
                            // On its way out, the page takes no more clicks.
                            .when(in_overview, |el| el.occlude()),
                    ),
            );
        }

        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .child(overview)
            .children(layers)
            .into_any_element()
    }

    fn render_spaces_overview_surface(
        &self,
        layout: OverviewGridLayout,
        moving: &[Uuid],
        is_backdrop_only: bool,
        is_fullscreen: bool,
        is_maximized: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let total_spaces = self.spaces.len();
        let completed_count = self.completed_agent_space_count();
        let can_delete = total_spaces > 1 && !is_backdrop_only;
        let switcher = &self.space_switcher;

        let previews: Vec<SpacePreviewSnapshot> = self
            .spaces
            .iter()
            .map(|sp| self.build_space_preview(sp))
            .collect();

        // Rows are made by hand: wrapping could put a card elsewhere than `OverviewGridLayout` does.
        let total_items = previews.len() + 1; // Spaces + trailing `+` New Space card
        let row_count = total_items.div_ceil(layout.cols.max(1));

        let mut card_elements: Vec<gpui::AnyElement> = previews
            .into_iter()
            .enumerate()
            .map(|(idx, snap)| {
                let is_away = moving.contains(&snap.space.id);
                let is_ringed = !is_backdrop_only
                    && idx == switcher.selected
                    && (switcher.armed || switcher.keyboard_nav);
                render_overview_space_card(
                    theme,
                    &mono,
                    layout,
                    idx,
                    snap,
                    is_ringed,
                    is_away,
                    can_delete,
                    is_backdrop_only,
                    cx,
                )
                .into_any_element()
            })
            .collect();

        // Trailing `+` New Space card matching exact `(card_w, card_h)`
        card_elements
            .push(render_overview_add_card(theme, layout, is_backdrop_only, cx).into_any_element());

        let mut rows: Vec<Vec<gpui::AnyElement>> = Vec::with_capacity(row_count);
        let mut iter = card_elements.into_iter();
        for _ in 0..row_count {
            let mut row = Vec::with_capacity(layout.cols);
            for _ in 0..layout.cols {
                if let Some(item) = iter.next() {
                    row.push(item);
                }
            }
            if !row.is_empty() {
                rows.push(row);
            }
        }

        let mut root = div()
            .id(if is_backdrop_only {
                "spaces-overview-backdrop"
            } else {
                "spaces-overview-page"
            })
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .bg(theme.overview_bg);

        let switch_key = self
            .settings
            .shortcuts
            .get(ShortcutAction::ToggleSpacesOverview);
        let switch_hint =
            switch_key.map(|key| format!("按住 {} 切换 · 松开进入", key.compact_label()));
        // It also serves as the title bar.
        let header = div()
            .id(if is_backdrop_only {
                "spaces-overview-header-bg"
            } else {
                "spaces-overview-header"
            })
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .h(px(layout.header_h))
            .w_full()
            .pl(if cfg!(target_os = "macos") && !is_fullscreen {
                px(76.0)
            } else {
                px(16.0)
            })
            .pr(if cfg!(target_os = "macos") {
                px(16.0)
            } else {
                px(0.0)
            })
            .when(!is_backdrop_only, |el| {
                el.window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |ev, window, _| {
                        if ev.click_count == 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    })
            })
            .child(
                div()
                    .id(if is_backdrop_only {
                        "spaces-overview-back-bg"
                    } else {
                        "spaces-overview-back"
                    })
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(theme.text_secondary)
                    .hover(move |s| s.bg(theme.hover_bg).text_color(theme.text_command))
                    .when(!is_backdrop_only, |el| {
                        el.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_spaces_overview(cx);
                            }),
                        )
                    })
                    .child(icon(Icons::ARROW_LEFT, px(13.0), theme.text_secondary))
                    .child("返回"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary)
                    .child(format!("{total_spaces} 个工作区"))
                    .when(completed_count > 0 && !is_backdrop_only, |el| {
                        el.child(ui::row_action(
                            theme,
                            "overview-clean-agents",
                            format!("清理 {completed_count} 个已完成的 AI 工作区"),
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.cleanup_completed_agent_spaces(cx);
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .h_full()
                    .gap_2()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .children(switch_hint)
                    .when(!cfg!(target_os = "macos") && !is_backdrop_only, |el| {
                        el.child(crate::render_panels::windows_caption_controls(
                            theme,
                            is_maximized,
                        ))
                    }),
            );

        let scroll_y = f32::from(self.overview_scroll_handle.offset().y);
        let mut scroll_container = div()
            .id(if is_backdrop_only {
                "spaces-overview-scroll-bg"
            } else {
                "spaces-overview-scroll"
            })
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(layout.pad_x))
            .pt(px(layout.pad_top))
            .pb(px(36.0));

        if is_backdrop_only {
            scroll_container = scroll_container.overflow_hidden();
        } else {
            scroll_container = scroll_container
                .overflow_y_scroll()
                .track_scroll(&self.overview_scroll_handle)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.toggle_spaces_overview(cx);
                    }),
                );
        }

        let grid = div()
            .flex()
            .flex_col()
            .gap(px(layout.gap_y))
            .when(is_backdrop_only && scroll_y.abs() > 0.5, |el| {
                el.mt(px(scroll_y))
            })
            .children(rows.into_iter().map(|row_items| {
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(layout.gap_x))
                    .children(row_items)
            }));

        root = root.child(header).child(scroll_container.child(grid));
        root
    }

    /// Above the terminal of a workspace that belongs to an AI: what it is doing, and how to step in.
    pub fn render_agent_space_banner(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let space = self.active_space()?;
        let SpaceKind::Agent {
            client_name,
            active_task,
            busy,
            taken_over,
            ..
        } = &space.kind
        else {
            return None;
        };
        let theme = self.theme;
        let sid = space.id;
        let state = match (busy, taken_over, active_task) {
            (true, _, Some(task)) => format!("{client_name} 正在运行：{task}"),
            (true, _, None) => format!("{client_name} 正在运行"),
            (false, true, _) => format!("已由你接管，{client_name} 在等待"),
            (false, false, _) => format!("这是 {client_name} 的工作区"),
        };
        let is_unrestricted = self.settings.mcp.policy == McpSecurityPolicy::FullAccess;
        Some(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_2()
                .h(px(44.0))
                .px_4()
                .bg(theme.sidebar_bg)
                .border_b_1()
                .border_color(theme.border_subtle)
                .child(icon(Icons::BOT, px(15.0), theme.accent_purple))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(theme.text_primary)
                        .child(state),
                )
                .when(is_unrestricted, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .text_color(theme.accent_red)
                            .child("完全访问，不再询问"),
                    )
                })
                .child(ui::secondary_btn(
                    theme,
                    "agent-takeover-btn",
                    match taken_over {
                        true => "交还",
                        false => "接管",
                    },
                    cx.listener(move |this, _, _, cx| this.toggle_takeover_agent_space(sid, cx)),
                ))
                .when(*busy, |el| {
                    el.child(ui::red_btn(
                        theme,
                        "agent-abort-btn",
                        Icons::CLOSE,
                        "中断",
                        cx.listener(move |this, _, _, cx| this.abort_agent_space_tasks(sid, cx)),
                    ))
                }),
        )
    }
}

/// The box around a short message that floats over the page.
fn notice_box(theme: Theme) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(theme.popup_bg)
        .border_1()
        .border_color(theme.border_strong)
        .shadow(theme.popover_shadows())
        .text_size(px(13.0))
        .text_color(theme.text_command)
}

/// How far the AI is with its workspace.
fn agent_state(kind: &SpaceKind) -> Option<&'static str> {
    if kind.is_busy_agent() {
        Some("运行中")
    } else if kind.is_completed_agent() {
        Some("已完成")
    } else {
        None
    }
}

fn render_popover_space_row(
    theme: Theme,
    i: usize,
    snap: SpacePreviewSnapshot,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement + use<> {
    let sid = snap.space.id;
    let place = match &snap.space.kind {
        SpaceKind::Agent {
            active_task: Some(task),
            busy: true,
            ..
        } => task.clone(),
        kind => agent_state(kind).map_or_else(|| snap.place_label(), str::to_string),
    };
    let is_busy = snap.space.kind.is_busy_agent();
    let color = match (snap.space.kind.is_agent(), snap.host.is_some()) {
        (true, _) => theme.accent_purple,
        (false, true) => theme.chosen_text,
        (false, false) => theme.accent_cyan,
    };
    let svg = snap.icon();
    let is_active = snap.is_active;
    div()
        .id(("spaces-popover-row", i))
        .flex()
        .items_center()
        .gap_3()
        .p_2()
        .rounded(px(10.0))
        .cursor_pointer()
        .when(is_active, |el| el.bg(theme.hover_bg))
        .hover(move |s| s.bg(theme.hover_bg))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.select_space(sid, cx);
            }),
        )
        .child(
            div()
                .relative()
                .flex_shrink_0()
                .child(render_tiny_window(theme, &snap))
                // An AI is at work in it.
                .when(is_busy, |el| {
                    el.child(
                        ui::dot(12.0, theme.accent_green)
                            .absolute()
                            .right(px(-3.0))
                            .bottom(px(-3.0))
                            .border_2()
                            .border_color(theme.popup_bg),
                    )
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_command)
                                .child(snap.space.name),
                        )
                        .when(is_active, |el| {
                            el.child(ui::tag("当前", theme.chosen_bg, theme.chosen_text))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .pt(px(2.0))
                        .child(icon(svg, px(12.0), color))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(theme.text_secondary)
                                .child(place),
                        ),
                ),
        )
}

/// The window of a workspace so small that nothing in it can be read, only what kind it is.
fn render_tiny_window(theme: Theme, snap: &SpacePreviewSnapshot) -> gpui::Div {
    let accent: Hsla = rgb(parse_hex_rgb(&snap.space.color_hex, 0x268bd2)).into();
    let bar = |width: f32, height: f32, color: Hsla| {
        div()
            .flex_shrink_0()
            .w(px(width))
            .h(px(height))
            .rounded_full()
            .bg(color)
    };
    let is_empty = snap.recent_blocks.is_empty();
    let shown = &snap.recent_blocks[snap.recent_blocks.len().saturating_sub(3)..];
    let blocks = shown.iter().map(|block| {
        let width = (block.command.chars().count().clamp(6, 26) as f32) * 2.4;
        div()
            .flex()
            .flex_col()
            .gap(px(1.5))
            .pl(px(3.0))
            .border_l_2()
            .border_color(block_edge(theme, block).unwrap_or(accent))
            .child(bar(width.min(70.0), 3.5, theme.text_secondary.opacity(0.8)))
            .when(!block.output.is_empty(), |el| {
                el.child(bar(56.0, 2.5, theme.text_muted.opacity(0.45)))
            })
    });
    div()
        .flex()
        .flex_col()
        .w(px(94.0))
        .h(px(58.0))
        .rounded(px(7.0))
        .bg(theme.app_bg_solid)
        .map(|el| match snap.is_active {
            true => el.border_2().border_color(theme.accent_warp),
            false => el.border_1().border_color(theme.border_strong),
        })
        .child({
            let is_mac = cfg!(target_os = "macos");
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(2.5))
                .h(px(9.0))
                .px(px(4.0))
                .rounded_t(px(5.0))
                .bg(theme.tabbar_bg)
                .border_b_1()
                .border_color(theme.border_subtle)
                .when(is_mac, |el| {
                    el.children(WINDOW_BUTTONS.map(|color| ui::dot(3.0, rgb(color))))
                })
                .child(bar(28.0, 3.5, accent.opacity(0.65)).when(is_mac, |el| el.ml_1()))
                .when(!is_mac, |el| {
                    el.child(div().flex_1()).children(
                        [theme.border_strong, theme.border_strong, theme.text_muted]
                            .map(|color| bar(3.5, 1.5, color)),
                    )
                })
        })
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .justify_center()
                .gap(px(3.0))
                .px(px(5.0))
                .overflow_hidden()
                .children(blocks)
                .when(is_empty, |el| {
                    el.child(bar(42.0, 3.5, theme.border_strong)).child(bar(
                        62.0,
                        3.0,
                        theme.border_subtle,
                    ))
                }),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(3.0))
                .h(px(11.0))
                .px(px(5.0))
                .border_t_1()
                .border_color(theme.border_subtle)
                .when(snap.host.is_some(), |el| {
                    el.child(bar(18.0, 4.5, theme.chosen_bg).rounded(px(2.0)))
                })
                .child(
                    bar(28.0, 4.5, theme.prompt_chip_bg)
                        .rounded(px(2.0))
                        .border_1()
                        .border_color(theme.chip_border),
                ),
        )
}

/// The three buttons at the top of a window.
const WINDOW_BUTTONS: [u32; 3] = [0xff5f57, 0xfebc2e, 0x28c840];

/// The left edge of a block, as in the terminal.
fn block_edge(theme: Theme, block: &MiniBlock) -> Option<Hsla> {
    match (block.has_failed, block.is_remote) {
        (true, _) => Some(theme.accent_red),
        (false, true) => Some(theme.accent_cyan),
        (false, false) => None,
    }
}

/// A workspace in the overview: its window in small, and the name below. It takes exactly the place
/// that [`OverviewGridLayout`] has for it, because a growing window starts from there.
#[allow(clippy::too_many_arguments)]
fn render_overview_space_card(
    theme: Theme,
    mono: &str,
    layout: OverviewGridLayout,
    idx: usize,
    snap: SpacePreviewSnapshot,
    is_ringed: bool,
    is_away: bool,
    can_delete: bool,
    is_backdrop_only: bool,
    cx: &mut Context<WorkspaceView>,
) -> gpui::Stateful<gpui::Div> {
    let sid = snap.space.id;
    let is_active = snap.is_active;
    let hover: SharedString = format!("ov-card-{idx}").into();
    let state = agent_state(&snap.space.kind);
    let window = div()
        .relative()
        .w(px(layout.card_w))
        .h(px(layout.card_h))
        .when(is_away, |el| el.opacity(0.0))
        .when(is_ringed, |el| {
            el.child(
                div()
                    .absolute()
                    .inset(px(-4.0))
                    .rounded(px(CARD_RADIUS + 4.0))
                    .border_3()
                    .border_color(theme.accent_warp),
            )
        })
        .child(
            div()
                .relative()
                .size_full()
                .rounded(px(CARD_RADIUS))
                .shadow(theme.overview_card_shadows())
                .child(render_space_miniature(
                    theme,
                    mono,
                    &snap,
                    layout.card_w,
                    0.0,
                ))
                // The outline lies on top, so that nothing below shows through at the corners.
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(CARD_RADIUS))
                        .map(|el| card_border(el, is_active && !is_backdrop_only))
                        .border_color(theme.border_strong),
                )
                .when(!is_ringed && !is_backdrop_only, |el| {
                    el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(CARD_RADIUS))
                            .border_2()
                            .border_color(theme.accent_warp)
                            .opacity(0.0)
                            .group_hover(hover.clone(), |s| s.opacity(0.55)),
                    )
                })
                .when(can_delete, |el| {
                    el.child(
                        div()
                            .id(("ov-close-space", idx))
                            .absolute()
                            .top(px(8.0))
                            .right(px(8.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(22.0))
                            .rounded_full()
                            .bg(theme.popup_bg)
                            .border_1()
                            .border_color(theme.border_strong)
                            .opacity(0.0)
                            .group_hover(hover.clone(), |s| s.opacity(1.0))
                            .hover(move |s| s.bg(theme.err_chip_bg).border_color(theme.accent_red))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_space(sid, cx);
                                }),
                            )
                            .child(icon(Icons::CLOSE, px(11.0), theme.text_secondary)),
                    )
                }),
        );
    let caption = div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(layout.caption_h))
        .pt(px(8.0))
        .px_1()
        .children(state.map(|state| ui::tag(state, theme.chosen_bg, theme.chosen_text)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(match is_ringed {
                    true => theme.accent_warp,
                    false => theme.text_command,
                })
                .child(snap.space.name),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(snap.about),
        );

    div()
        .id(if is_backdrop_only {
            ("overview-space-card-bg", idx)
        } else {
            ("overview-space-card", idx)
        })
        .group(hover)
        .flex()
        .flex_col()
        .w(px(layout.card_w))
        .cursor_pointer()
        .when(!is_backdrop_only, |el| {
            el.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.select_space(sid, cx);
                }),
            )
        })
        .child(window)
        .child(caption)
}

/// The place after the last workspace, where the next one goes.
fn render_overview_add_card(
    theme: Theme,
    layout: OverviewGridLayout,
    is_backdrop_only: bool,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement + use<> {
    let window = div()
        .id(if is_backdrop_only {
            "overview-add-space-card-bg"
        } else {
            "overview-add-space-card"
        })
        .flex()
        .items_center()
        .justify_center()
        .w(px(layout.card_w))
        .h(px(layout.card_h))
        .rounded(px(CARD_RADIUS))
        .cursor_pointer()
        .bg(theme.surface_elevated)
        .border_1()
        .border_color(theme.border_strong)
        .hover(move |s| s.bg(theme.hover_bg).border_color(theme.accent_warp))
        .when(!is_backdrop_only, |el| {
            el.on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_new_space_modal(cx);
                }),
            )
        })
        .child(icon(Icons::PLUS, px(28.0), theme.text_secondary));
    div()
        .flex()
        .flex_col()
        .w(px(layout.card_w))
        .child(window)
        .child(
            div()
                .flex()
                .items_center()
                .h(px(layout.caption_h))
                .pt(px(8.0))
                .px_1()
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child("新建工作区"),
        )
}

/// Corner radius of a card in the overview.
const CARD_RADIUS: f32 = 12.0;

/// How much of the page shows in a frame that is `open`. It takes turns with what the card shows,
/// see [`render_space_miniature`], so that the frame is never empty on the way.
fn page_opacity(open: f32) -> f32 {
    smooth((open - 0.3) / 0.5)
}

/// From 0 to 1 with a soft start and end.
fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The card of the active space has a stronger outline.
fn card_border(card: gpui::Div, is_active: bool) -> gpui::Div {
    if is_active {
        card.border_2()
    } else {
        card.border_1()
    }
}

/// Sizes of the parts of a space's window at full size, which its miniature grows into. A part that
/// is not shown has none.
#[derive(Clone, Copy, Default)]
struct WindowParts {
    /// The list of windows, which goes up to the top.
    windows: f32,
    hosts: f32,
    sftp: f32,
    monitor: f32,
    dock: f32,
}

/// The window of a space in small. `open` tells how far it is on its way to the full size: the frame
/// and its parts grow along, while everything that can be read keeps its size and fades away,
/// because the page itself takes over from there.
fn render_space_miniature(
    theme: Theme,
    mono: &str,
    snap: &SpacePreviewSnapshot,
    card_w: f32,
    open: f32,
) -> gpui::Div {
    const TITLEBAR_H: f32 = 24.0;
    const DOCK_H: f32 = 30.0;

    let legible = 1.0 - smooth(open / 0.55);
    let radius = px(CARD_RADIUS * (1.0 - open));
    let grow = |small: f32, full: f32| px(small + (full - small) * open);

    // Title bar with the tabs, or with the name of the current one next to the list of them.
    let tab_count = snap.tabs.len();
    let has_windows = snap.parts.windows > 0.0;
    let has_hosts = snap.parts.hosts > 0.0;
    let tabs = snap.tabs.iter().map(|tab| {
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(3.0))
            .min_w(px(if tab_count > 2 { 34.0 } else { 56.0 }))
            .max_w(px(if tab_count > 2 { 66.0 } else { 104.0 }))
            .h(px(15.0))
            .px(px(6.0))
            .rounded(px(4.0))
            .border_1()
            .map(|el| match tab.is_current {
                true => el
                    .bg(theme.active_tab_bg)
                    .border_color(theme.border_subtle)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_command),
                false => el
                    .border_color(gpui::transparent_black())
                    .text_color(theme.text_muted),
            })
            .text_size(px(10.0))
            .when(tab.is_remote, |el| {
                el.child(icon(Icons::SERVER, px(9.0), theme.chosen_text))
            })
            .child(div().min_w_0().truncate().child(tab.title.clone()))
    });
    let title = || {
        div()
            .min_w_0()
            .truncate()
            .text_size(px(10.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_command)
            .child(snap.title.clone().unwrap_or_default())
    };
    let is_mac = cfg!(target_os = "macos");
    let buttons = || WINDOW_BUTTONS.map(|color| ui::dot(6.0, rgb(color)));
    let win_caption = || {
        let color = theme.text_muted.opacity(0.75);
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .pl(px(4.0))
            .child(icon(Icons::WIN_MIN, px(7.0), color))
            .child(icon(Icons::WIN_MAX, px(6.5), color))
            .child(icon(Icons::WIN_CLOSE, px(7.0), color))
    };
    let sidebar_btn = || {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .ml(px(2.0))
            .size(px(14.0))
            .rounded(px(4.0))
            .when(has_hosts, |el| el.bg(theme.active_tab_bg))
            .child(icon(
                Icons::SIDEBAR,
                px(8.0),
                match has_hosts {
                    true => theme.accent_warp,
                    false => theme.text_muted,
                },
            ))
    };
    let titlebar = div()
        .flex_shrink_0()
        .h(grow(TITLEBAR_H, TABBAR_H))
        .map(|bar| match has_windows {
            true => bar.rounded_tr(radius),
            false => bar.rounded_t(radius),
        })
        .bg(theme.tabbar_bg)
        .border_b_1()
        .border_color(theme.border_subtle)
        .when(legible > 0.0, |bar| {
            bar.child(
                div()
                    .h(px(TITLEBAR_H - 1.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .pl(px(9.0))
                    .pr(px(7.0))
                    .overflow_hidden()
                    .opacity(legible)
                    .map(|el| match has_windows {
                        true => el.child(title()),
                        false => el
                            .when(is_mac, |el| el.children(buttons()))
                            .when(!is_mac, |el| el.child(app_logo(theme, px(11.0))))
                            .child(sidebar_btn())
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .mr(px(2.0))
                                    .w(px(1.0))
                                    .h(px(8.0))
                                    .bg(theme.border_subtle),
                            )
                            .children(tabs),
                    })
                    .when(tab_count == 0, |el| {
                        let accent = rgb(parse_hex_rgb(&snap.space.color_hex, 0x268bd2));
                        el.child(ui::dot(5.0, accent)).child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(10.0))
                                .text_color(theme.text_muted)
                                .child(snap.space.name.clone()),
                        )
                    })
                    .when(!is_mac, |el| el.child(div().flex_1()).child(win_caption())),
            )
        });

    // Panels are only hinted at by the room they take, and by a few bars in them.
    let bar = |width: f32, height: f32, color: Hsla| {
        div()
            .flex_shrink_0()
            .w(relative(width))
            .h(px(height))
            .rounded_full()
            .bg(color)
    };
    let panel = |small: f32, full: f32, bars: Vec<gpui::Div>| {
        div()
            .flex_shrink_0()
            .w(grow((card_w * small).round(), full))
            .h_full()
            .bg(theme.sidebar_bg)
            .border_color(theme.border_subtle)
            .when(legible > 0.0, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .w(px((card_w * small).round() - 1.0))
                        .px(px(5.0))
                        .py(px(6.0))
                        .opacity(legible)
                        .children(bars),
                )
            })
    };
    let boxed = |height: f32| {
        div()
            .flex_shrink_0()
            .w_full()
            .h(px(height))
            .rounded(px(3.0))
            .bg(theme.app_bg_solid)
            .border_1()
            .border_color(theme.border_subtle)
    };
    let faint = theme.border_strong.opacity(0.6);
    let parts = snap.parts;
    let windows = has_windows.then(|| {
        let mut bars = vec![
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .h(px(12.0))
                .px(px(2.0))
                .when(is_mac, |el| el.children(buttons()))
                .when(!is_mac, |el| {
                    el.child(app_logo(theme, px(10.0)))
                        .child(div().flex_1())
                        .child(bar(0.22, 3.5, faint))
                }),
            boxed(7.0),
        ];
        bars.extend(snap.tabs.iter().map(|tab| {
            boxed(13.0)
                .flex()
                .items_center()
                .px(px(4.0))
                .when(tab.is_current, |el| {
                    el.bg(theme.active_tab_bg).border_color(theme.accent_warp)
                })
                .child(bar(
                    0.6,
                    3.0,
                    match tab.is_current {
                        true => theme.text_secondary,
                        false => faint,
                    },
                ))
        }));
        bars.extend([0.45, 0.7, 0.62].map(|width| bar(width, 3.0, theme.border_subtle)));
        panel(0.2, parts.windows, bars)
            .rounded_l(radius)
            .border_r_1()
    });
    let hosts = (parts.hosts > 0.0).then(|| {
        let bars = vec![
            boxed(6.0),
            bar(0.6, 4.0, faint),
            boxed(11.0),
            boxed(11.0),
            bar(0.45, 4.0, faint),
            boxed(11.0),
        ];
        panel(0.16, parts.hosts, bars).border_r_1()
    });
    let sftp = (parts.sftp > 0.0).then(|| {
        let blue = theme.accent_blue.opacity(0.4);
        let bars = vec![
            bar(0.55, 5.0, faint),
            bar(0.78, 4.0, blue),
            bar(0.62, 4.0, blue),
            bar(0.7, 4.0, theme.border_subtle),
        ];
        panel(0.2, parts.sftp, bars).border_l_1()
    });
    let monitor = (parts.monitor > 0.0).then(|| {
        let bars = vec![
            bar(0.45, 5.0, theme.accent_green.opacity(0.6)),
            bar(1.0, 4.0, theme.border_subtle),
            bar(0.72, 4.0, theme.border_subtle),
        ];
        panel(0.18, parts.monitor, bars).border_l_1()
    });

    // What is on the screen: the last blocks standing on the input, or the text of a full-screen
    // program.
    let line = |size: f32, color: Hsla, text: String| {
        div()
            .flex_shrink_0()
            .text_size(px(size))
            .line_height(relative(1.35))
            .text_color(color)
            .truncate()
            .child(text)
    };
    let blocks = snap.recent_blocks.iter().map(|block| {
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .relative()
            .px(px(10.0))
            .py(px(4.0))
            .border_t_1()
            .border_color(theme.border_subtle)
            .children(block_edge(theme, block).map(|color| {
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.0))
                    .bg(color)
            }))
            .child(
                line(11.0, theme.text_command, block.command.clone()).font_weight(FontWeight::BOLD),
            )
            .children(
                block
                    .output
                    .iter()
                    .map(|text| line(10.0, theme.text_secondary, text.clone())),
            )
    });
    let screen = div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .font_family(mono.to_string())
        .opacity(legible)
        .map(|el| {
            if !snap.recent_blocks.is_empty() {
                el.justify_end().children(blocks)
            } else if !snap.screen_lines.is_empty() {
                el.px(px(10.0)).py(px(6.0)).children(
                    snap.screen_lines
                        .iter()
                        .map(|text| line(10.0, theme.text_primary, text.clone())),
                )
            } else {
                el.items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .size(px(28.0))
                            .rounded(px(8.0))
                            .bg(theme.sidebar_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(icon(snap.icon(), px(14.0), theme.text_muted)),
                    )
                    .child(line(10.0, theme.text_muted, snap.place_label()))
            }
        });

    // Where the session is, as in the line above the input.
    let chip = |svg: &'static [u8], text: &String, bg: Hsla, border: Hsla, color: Hsla| {
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(4.0))
            .h(px(17.0))
            .px(px(6.0))
            .rounded(px(3.5))
            .bg(bg)
            .border_1()
            .border_color(border)
            .text_color(color)
            .child(icon(svg, px(10.0), color))
            .child(div().min_w_0().truncate().child(text.clone()))
    };
    let host = snap.host.as_ref().map(|host| {
        let bg = theme.chosen_bg;
        chip(Icons::SERVER, host, bg, bg, theme.chosen_text)
    });
    let place =
        |svg, text: &String, color| chip(svg, text, theme.prompt_chip_bg, theme.chip_border, color);
    let home = "~".to_string();
    let folder = snap.folder.as_ref().unwrap_or(&home);
    let folder = place(Icons::FOLDER, folder, theme.prompt_chip_text);
    let branch = snap
        .branch
        .as_ref()
        .map(|branch| place(Icons::GIT_BRANCH, branch, theme.accent_green));
    let dock = div()
        .flex_shrink_0()
        .h(grow(DOCK_H, parts.dock))
        .map(|dock| match has_windows {
            true => dock.rounded_br(radius),
            false => dock.rounded_b(radius),
        })
        .bg(theme.app_bg_solid)
        .border_t_1()
        .border_color(theme.border_subtle)
        .when(legible > 0.0, |el| {
            el.child(
                div()
                    .h(px(DOCK_H - 1.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .px(px(8.0))
                    .overflow_hidden()
                    .opacity(legible)
                    .font_family(mono.to_string())
                    .text_size(px(10.0))
                    .children(host)
                    .child(folder)
                    .children(branch),
            )
        });

    div()
        .flex()
        .size_full()
        .rounded(radius)
        .bg(theme.app_bg_solid)
        .children(windows)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(titlebar)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .children(hosts)
                        .child(screen)
                        .children(sftp)
                        .children(monitor),
                )
                .child(dock),
        )
}
