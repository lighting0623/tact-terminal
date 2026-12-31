use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use chrono::Local;
use gpui::{
    AnyElement, Bounds, Context, Div, Entity, FontWeight, Hsla, IntoElement, MouseButton, Pixels,
    SharedString, Stateful, StyledText, TextLayout, Window, canvas, div, prelude::*, px, relative,
    rgb, rgba, transparent_black,
};
use term_completer::paths::is_windows_path;
pub(crate) use term_completer::paths::short_path;
use term_core::{Block, BlockStatus, TermLine, ViewportMode};
use term_editor::{Pointed, TokenKind, VimMode, highlight_shell};
use term_ssh::format_human_size;

use crate::completion_menu::CompletionMenu;
use crate::context_menu::{Action, Target};
use crate::dir_popover::DirPopover;
use crate::gpu_grid::{GridCursor, ImeAnchorElement, TerminalGridElement};
use crate::icons::{Icons, icon, make_tooltip, running_ring};
use crate::monitor::STRIP_H;
use crate::pinned_head::PinnedHead;
use crate::popover;
use crate::render_panels::TABBAR_H;
use crate::selection::{Held, OutputSelectionSource, Place, Selectable, follow_mouse};
use crate::settings::CursorStyleSetting;
use crate::settings::MonitorPlace;
use crate::shortcuts::ShortcutAction;
use crate::side_panels::{MONITOR_PANEL_W, SidePanel};
use crate::tab::{Bottom, LeftOut, SplitLayout, TerminalPane};
use crate::text_field::{Field, pointed_at};
use crate::theme::Theme;
use crate::ui;
use crate::window_list::{clock, elapsed};
use crate::workspace::WorkspaceView;

// The input dock from top to bottom: a hairline, where the session is, the input line.
const DOCK_TOP: f32 = 9.0;
const DOCK_GAP: f32 = 6.0;
const DOCK_BOTTOM: f32 = 16.0;
const INPUT_MIN_H: f32 = 26.0;
const INPUT_LINE_GAP: f32 = 2.0;
const CARET_W: f32 = 1.8;
/// How strong the input of a pane without the focus is.
const UNFOCUSED: f32 = 0.55;
/// The line above each pane of a split window, which says what is in it.
pub const PANE_TITLE_H: f32 = 26.0;
/// Between two panes.
const DIVIDER_W: f32 = 5.0;
/// What the input takes with one line in it, for the size of the terminal above.
const ONE_LINE_DOCK_H: f32 = 82.0;
/// Around a program that has the screen to itself.
const SCREEN_PADDING: f32 = 12.0;
/// Programs that have the screen to themselves are of no use with less.
const FEWEST_ROWS: usize = 5;
/// The lines about a session with one row of text each.
const PRODUCTION_H: f32 = 27.0;
const NOTICE_H: f32 = 37.0;

/// Above and below a command with its output.
const BLOCK_PY: f32 = 13.0;
/// This many lines of a command stay above its output while that is scrolled.
const PINNED_LINES: usize = 3;

impl WorkspaceView {
    pub fn render_center_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let vp = window.viewport_size();
        let panels = self.panel_layout();
        let left_w = self.left_w();
        let sftp_w = if panels.sftp {
            self.sftp_panel_w()
        } else {
            0.0
        };
        let mon_w = if panels.monitor { MONITOR_PANEL_W } else { 0.0 };
        let right_w = sftp_w + mon_w;
        let strip_h = match self.picture_place() {
            Some(MonitorPlace::Top) => STRIP_H,
            _ => 0.0,
        };
        let (cell_w, line_h) = self.cached_cell_metrics(window);
        let center_w = (f32::from(vp.width) - left_w - right_w - 36.0).max(240.0);
        let sends_to_group = self.sends_to_group();
        let above_h = TABBAR_H + strip_h;
        let below_h = ONE_LINE_DOCK_H + self.send_bar_h();
        let center_h = (f32::from(vp.height) - above_h - below_h).max(180.0);
        let (pane_count, split_layout) = self
            .active_tab()
            .map(|t| (t.panes.len().max(1), t.split_layout))
            .unwrap_or((1, SplitLayout::Single));
        let pane_w = if split_layout == SplitLayout::Horizontal {
            (center_w / pane_count as f32).max(200.0)
        } else {
            center_w
        };
        let pane_h = if split_layout == SplitLayout::Vertical {
            (center_h / pane_count as f32).max(120.0)
        } else {
            center_h
        };
        let cols = ((pane_w / cell_w).floor() as usize).clamp(36, 300);
        let stacked = match split_layout {
            SplitLayout::Vertical => pane_count,
            _ => 1,
        };
        let title_h = if pane_count > 1 { PANE_TITLE_H } else { 0.0 };
        let sizes: Vec<_> = self.active_tab().map_or_else(Vec::new, |tab| {
            let rows_of = |pane| {
                let above = title_h + self.session_strips_h(pane);
                rows_in(center_h, stacked, above, line_h)
            };
            tab.panes.iter().map(|pane| (cols, rows_of(pane))).collect()
        });
        if let Some(tab) = self.active_tab_mut() {
            for (pane, size) in tab.panes.iter_mut().zip(sizes) {
                if pane.last_grid_size != size {
                    pane.last_grid_size = size;
                    let _ = pane.session.resize(size.0, size.1);
                }
            }
        }

        let Some(tab) = self.active_tab() else {
            return div().flex_1().bg(theme.app_bg).into_any_element();
        };

        let is_split = tab.is_split();
        let active_pane_idx = tab.active_pane;
        let agent_banner = self.render_agent_space_banner(cx);
        // In a split window every pane has its own. Above them all they would come and go with the
        // focus, and everything below would move.
        let strips = (!is_split).then(|| self.render_session_strips(tab, cx));

        let pane_size = (pane_w, pane_h);
        let body = if is_split {
            let ratios = if tab.split_ratios.len() == tab.panes.len() {
                tab.split_ratios.clone()
            } else {
                vec![1.0 / tab.panes.len().max(1) as f32; tab.panes.len()]
            };
            let axis_total = if split_layout == SplitLayout::Vertical {
                center_h.max(200.0)
            } else {
                center_w.max(240.0)
            };
            let is_vert = split_layout == SplitLayout::Vertical;
            let mut container = div()
                .id("split-panes-container")
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .w_full()
                .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                    if let Some((div_idx, last_pos)) = this.dragging_split {
                        if ev.pressed_button != Some(MouseButton::Left) {
                            this.dragging_split = None;
                            return;
                        }
                        let cur_pos = if is_vert {
                            f32::from(ev.position.y)
                        } else {
                            f32::from(ev.position.x)
                        };
                        let delta_px = cur_pos - last_pos;
                        if delta_px.abs() >= 2.0 {
                            this.dragging_split = Some((div_idx, cur_pos));
                            if let Some(t) = this.active_tab_mut() {
                                t.adjust_split_divider(div_idx, delta_px / axis_total);
                            }
                            cx.notify();
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        this.dragging_split = None;
                    }),
                );
            container = if is_vert {
                container.flex_col()
            } else {
                container.flex_row()
            };
            for (pidx, pane) in tab.panes.iter().enumerate() {
                let is_focused = pidx == active_pane_idx;
                let pane_title = pane.session.title_label();
                let pane_is_prod = pane.is_production;
                let ratio = ratios.get(pidx).copied().unwrap_or(0.5);
                let pane_elem = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when(!is_focused, |el| {
                        // The first click into it goes to it before it does anything else.
                        el.capture_any_mouse_down(cx.listener(move |this, _, _, cx| {
                            this.focus_pane(pidx, cx);
                        }))
                    })
                    .child(self.render_session_strips(pane, cx))
                    .child(self.render_pane(pane, pane_size, cell_w, line_h, cx));
                if pidx > 0 {
                    let div_idx = pidx - 1;
                    let hover_group: SharedString = format!("split-divider-{div_idx}").into();
                    let handle = div()
                        .id(("split-divider", div_idx))
                        .group(hover_group.clone())
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme.app_bg)
                        .map(|h| {
                            let line = div()
                                .bg(theme.border_strong)
                                .group_hover(hover_group, |s| s.bg(theme.text_muted));
                            if is_vert {
                                h.w_full()
                                    .h(px(DIVIDER_W))
                                    .cursor_row_resize()
                                    .child(line.w_full().h(px(1.0)))
                            } else {
                                h.h_full()
                                    .w(px(DIVIDER_W))
                                    .cursor_col_resize()
                                    .child(line.h_full().w(px(1.0)))
                            }
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, _| {
                                let pos = if is_vert {
                                    f32::from(ev.position.y)
                                } else {
                                    f32::from(ev.position.x)
                                };
                                this.dragging_split = Some((div_idx, pos));
                            }),
                        );
                    container = container.child(handle);
                }
                container = container.child(
                    div()
                        .id(("split-pane", pidx))
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .min_h_0()
                        .map(|p| {
                            if is_vert {
                                p.w_full().h(relative(ratio))
                            } else {
                                p.h_full().w(relative(ratio))
                            }
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                let is_other =
                                    this.active_tab().is_some_and(|t| t.active_pane != pidx);
                                if is_other && this.pane_to_focus.is_none() {
                                    this.focus_pane(pidx, cx);
                                }
                            }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .h(px(PANE_TITLE_H))
                                .pl(px(16.0))
                                .pr_2()
                                .border_b_1()
                                .border_color(theme.border_subtle)
                                .text_size(px(12.0))
                                .map(|el| match is_focused {
                                    true => el.text_color(theme.text_command),
                                    false => el.bg(theme.sidebar_bg).text_color(theme.text_muted),
                                })
                                .when(pane_is_prod, |el| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .size(px(6.0))
                                            .rounded_full()
                                            .bg(theme.accent_red),
                                    )
                                })
                                .child(div().flex_1().min_w_0().truncate().child(pane_title))
                                .child(
                                    div()
                                        .id(("close-pane", pidx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(18.0))
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(theme.hover_bg))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.close_pane(pidx, cx);
                                            }),
                                        )
                                        .child(icon(Icons::CLOSE, px(10.0), theme.text_muted)),
                                ),
                        )
                        .child(pane_elem),
                );
            }
            container.into_any_element()
        } else {
            self.render_pane(tab, pane_size, cell_w, line_h, cx)
        };

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme.app_bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.leave_side_inputs(cx)),
            )
            .when(strip_h > 0.0, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .h(px(strip_h))
                        .child(self.monitor_picture.clone()),
                )
            })
            .children(agent_banner)
            .when(!self.rdp_sessions.is_empty(), |el| {
                el.child(self.render_active_rdp_bar(cx))
            })
            .children(strips)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .children(self.render_monitor_on_terminal(cx)),
            )
            .when(sends_to_group, |el| el.child(self.render_send_bar(cx)))
            .into_any_element()
    }

    /// Height of what stands below the output while nothing is running, at the right in a window
    /// that is split.
    pub(crate) fn below_terminal(&self) -> f32 {
        let pane = self.active_tab().and_then(|tab| tab.panes.last());
        let dock = pane.map_or(0.0, |pane| {
            let lines = pane.editor.line_count();
            match pane.session.viewport_mode() {
                ViewportMode::Blocks => self.dock_height(lines, self.settings.line_height_px()),
                _ => 0.0,
            }
        });
        dock + self.send_bar_h()
    }

    /// The Windows desktops that are open in another program, one per line.
    fn render_active_rdp_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let rows = self.rdp_sessions.iter().enumerate().map(|(idx, sess)| {
            let sid = sess.id;
            let pid = sess.profile.id.clone();
            let about = match &sess.via_bastion {
                Some(bastion) => {
                    let (conns, sent, received) = sess.stats();
                    format!(
                        "经过 {bastion}，{conns} 个连接，发送 {}，接收 {}",
                        format_human_size(sent),
                        format_human_size(received)
                    )
                }
                None => format!("{}，{}", sess.client_name, sess.local_endpoint),
            };
            pane_strip(theme, false)
                .gap_3()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme.text_command)
                        .child(sess.profile.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.text_muted)
                        .child(format!("{}，{about}", sess.profile.rdp.resolution_label())),
                )
                .child(ui::row_action(
                    theme,
                    format!("rdp-copy-pw-{idx}"),
                    "复制密码",
                    cx.listener(move |this, _, _, cx| this.copy_rdp_password(&pid, cx)),
                ))
                .child(ui::row_action(
                    theme,
                    format!("rdp-reopen-{idx}"),
                    "打开窗口",
                    cx.listener(move |this, _, _, cx| this.reopen_rdp_session(sid, cx)),
                ))
                .child(ui::row_action(
                    theme,
                    format!("rdp-close-{idx}"),
                    "断开",
                    cx.listener(move |this, _, _, cx| this.close_rdp_session(sid, cx)),
                ))
        });
        div().flex_shrink_0().children(rows.collect::<Vec<_>>())
    }

    /// What there is to say above the pane of a production host.
    fn production_notice(&self, pane: &TerminalPane) -> Option<&'static str> {
        // Every key goes straight to the shell there, so no command can be looked at first.
        let is_unguarded =
            pane.session.viewport_mode() == ViewportMode::Classic && !pane.is_starting();
        let notice = match (is_unguarded, self.settings.prod_safety_guard) {
            (true, _) => "生产环境，经典模式下不会检查命令",
            (false, false) => "生产环境，危险命令的确认已经关掉",
            // The line above the window says so as well.
            (false, true) if self.windows_at_side() => return None,
            (false, true) => "生产环境",
        };
        pane.is_production.then_some(notice)
    }

    /// Height of [`Self::render_session_strips`]. What a lost session has is left out: there is no
    /// program any more that needs to know how much room it has.
    fn session_strips_h(&self, pane: &TerminalPane) -> f32 {
        let production_h = self.production_notice(pane).map_or(0.0, |_| PRODUCTION_H);
        let notice_h = pane.status_banner.as_ref().map_or(0.0, |_| NOTICE_H);
        production_h + notice_h
    }

    /// What there is to say about the session of a pane, in lines above it.
    fn render_session_strips(
        &self,
        pane: &TerminalPane,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        div()
            .flex_shrink_0()
            .when_some(self.production_notice(pane), |el, text| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .h(px(PRODUCTION_H))
                        .bg(theme.err_chip_bg)
                        .border_b_1()
                        .border_color(theme.accent_red)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.accent_red)
                        .child(icon(Icons::SHIELD, px(13.0), theme.accent_red))
                        .child(text),
                )
            })
            .when_some(pane.status_banner.clone(), |el, (msg, is_err)| {
                let id = pane.id;
                el.child(
                    pane_strip(theme, is_err)
                        .min_h(px(NOTICE_H))
                        // A path or two make it longer than the pane is wide.
                        .child(div().flex_1().min_w_0().child(msg))
                        .child(ui::icon_btn(
                            theme,
                            "dismiss-banner",
                            Icons::CLOSE,
                            "",
                            false,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(pane) = this.pane_by_session_id_mut(id) {
                                    pane.status_banner = None;
                                }
                                cx.notify();
                            }),
                        )),
                )
            })
            .when_some(pane.disconnected_msg.clone(), |el, reason| {
                let (id, can_reconnect) = (
                    pane.id,
                    pane.session.is_native_ssh() && pane.ssh_profile.is_some(),
                );
                let is_retrying = pane.reconnect.is_going_on();
                el.child(
                    pane_strip(theme, true)
                        .child(div().flex_1().min_w_0().child(reason))
                        .when(can_reconnect && is_retrying, |el| {
                            el.child(ui::secondary_btn(
                                theme,
                                "cancel-auto-reconnect-btn",
                                "不再重试",
                                cx.listener(move |this, _, _, cx| {
                                    this.stop_reconnecting(id, cx);
                                }),
                            ))
                        })
                        .when(can_reconnect, |el| {
                            el.child(ui::secondary_btn(
                                theme,
                                "reconnect-ssh-btn",
                                "重新连接",
                                cx.listener(move |this, _, _, cx| this.reconnect_now(id, cx)),
                            ))
                        }),
                )
            })
    }

    /// What is typed goes to this pane, unless something else takes the keys.
    fn has_focus(&self, pane: &TerminalPane) -> bool {
        self.active_tab().is_some_and(|tab| tab.id == pane.id)
    }

    /// One half of a split window, or all there is. Everything in it is in the same place with the
    /// focus and without, so that nothing moves under the mouse when it is clicked.
    fn render_pane(
        &self,
        pane: &TerminalPane,
        size: (f32, f32),
        cell_w: f32,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let screen = match pane.session.viewport_mode() {
            ViewportMode::Blocks => {
                let blocks = self.render_blocks_mode(pane, size, cell_w, line_h, cx);
                return blocks.into_any_element();
            }
            ViewportMode::AltScreen => self
                .render_alt_screen(pane, cell_w, line_h, cx)
                .into_any_element(),
            ViewportMode::Classic => self
                .render_classic_mode(pane, cell_w, line_h, cx)
                .into_any_element(),
        };
        // It must not change the size of a screen that a program has all to itself.
        let on_top = self.render_question(pane.id, cx).map(|question| {
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .child(question)
        });
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(screen)
            .children(on_top)
            .into_any_element()
    }

    /// The commands of a pane with their output, the newest at the bottom.
    fn render_block_list(
        &self,
        pane: &TerminalPane,
        mut blocks: Vec<Block>,
        cell_w: f32,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        // The layout stays small during long sessions unless something is being looked for.
        const WINDOW_BLOCKS: usize = 40;

        let theme = self.theme;
        let query = &pane.block_filter;
        let needle = query.to_lowercase();
        let contains = |text: &str| match pane.search_case_sensitive {
            true => text.contains(query.as_str()),
            false => text.to_lowercase().contains(&needle),
        };
        blocks.retain(|b| {
            let is_match = !pane.search_filter_only
                || query.is_empty()
                || contains(&b.command)
                || contains(&b.plain_output());
            // Without the one that is running there would be nowhere to type.
            b.status.is_running() || (is_match && (b.bookmarked || !pane.bookmarks_only))
        });
        let shows_all = pane.show_all_archived_blocks || !query.is_empty() || pane.bookmarks_only;
        let archived = match shows_all {
            true => 0,
            false => blocks.len().saturating_sub(WINDOW_BLOCKS),
        };
        // The line above the window has said already which host it is.
        let is_said = self.windows_at_side();
        let blocks = &blocks[archived..];
        let sections = blocks
            .iter()
            .enumerate()
            .map(|(i, block)| {
                let before = i.checked_sub(1).map(|i| &blocks[i]);
                let host = match is_said {
                    true => host_if_changed(block, before),
                    false => block.is_remote.then(|| login_of(block)),
                };
                self.render_block_section(pane, block, host, cell_w, line_h, cx)
            })
            .collect::<Vec<_>>();

        pane.follow_output();
        div()
            .id("block-scroll-area")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&pane.scroll_handle)
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_output_menu))
            .child(
                div()
                    // It must not shrink to the height of the view, or there is nothing to scroll.
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .w_full()
                    .min_h(relative(1.0))
                    .when(archived > 0, |el| {
                        el.child(div().flex().justify_center().py_3().child(ui::row_action(
                            theme,
                            "expand-archived-blocks",
                            format!("显示更早的 {archived} 条命令"),
                            cx.listener(|this, _, _, cx| {
                                if let Some(t) = this.active_tab_mut() {
                                    t.show_all_archived_blocks = true;
                                }
                                cx.notify();
                            }),
                        )))
                    })
                    .children(sections),
            )
    }

    /// The output of a pane with the small picture of the monitor on it, if that is there.
    fn render_output(&self, pane: &TerminalPane, output: AnyElement, below: f32) -> Div {
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(output)
            .children(self.render_picture_on(pane, below))
    }

    fn render_blocks_mode(
        &self,
        pane: &TerminalPane,
        (center_w, center_h): (f32, f32),
        cell_w: f32,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (blocks, bottom) = pane.screen();
        // What is running has the place of the input until it is done.
        let has_input = bottom != Bottom::Running;
        let sent = match bottom {
            Bottom::Starting(command) => Some(command),
            Bottom::Input | Bottom::Running => None,
        };

        // What opens above the input belongs to typing there.
        let is_typing = has_input && self.has_focus(pane);
        let popup_bottom = self.dock_height(pane.editor.line_count(), line_h) + 6.0;
        // Popovers stay inside their pane: `center_h` leaves out the input dock they overlap.
        let popover_w = popover::WIDTH.min((center_w - 24.0).max(280.0));
        let popover_max_h = (center_h + ONE_LINE_DOCK_H - popup_bottom - 12.0).max(150.0);
        let dir_popover = (is_typing && pane.dir_popover.open)
            .then(|| self.render_dir_popover(popup_bottom, popover_w, popover_max_h, cx));
        let git_popover = (is_typing && pane.git_popover_open && !pane.dir_popover.open)
            .then(|| self.render_git_context_popover(popup_bottom, popover_w, popover_max_h, cx));

        // It lies on top of the output, so that nothing moves when it opens.
        let completion_popup = (is_typing && pane.completion.is_open() && !pane.dir_popover.open)
            .then(|| {
                let word_x = self.input_text_width(
                    pane.editor
                        .text()
                        .get(..pane.completion.word_start())
                        .and_then(|before| before.rsplit('\n').next())
                        .unwrap_or_default(),
                    cell_w,
                );
                let room = (word_x, center_w, popup_bottom, popover_max_h);
                self.render_completion_popup(&pane.completion, room, cx)
            });

        let is_searching = pane.filter_active || !pane.block_filter.is_empty();
        // There is a red line above the input of a production host. It stays without the input.
        let is_marked = !has_input && pane.is_production && self.windows_at_side();
        let start_page = self.active_tab().filter(|tab| self.has_start_page(tab));
        let output = match start_page {
            Some(tab) => self
                .render_start_page(tab, center_w, center_h, cx)
                .into_any_element(),
            None => self
                .render_block_list(pane, blocks, cell_w, line_h, cx)
                .into_any_element(),
        };
        // The input is only gone until the command is done.
        let missing_h = match has_input {
            true => 0.0,
            false => self.dock_height(pane.editor.line_count(), line_h),
        };
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(is_searching, |el| {
                let has_room = center_w >= 560.0 || pane.search_filter_only || pane.bookmarks_only;
                el.child(self.render_terminal_find_bar(pane, has_room, line_h, cx))
            })
            .child(self.render_output(pane, output, missing_h))
            .children(self.render_question(pane.id, cx))
            .when(has_input, |el| {
                el.child(self.render_editor_dock(pane, sent, cell_w, line_h, cx))
            })
            .when(is_marked, |el| {
                let line = div().absolute().bottom_0().left_0().right_0();
                el.child(line.h(px(2.0)).bg(self.theme.accent_red))
            })
            .when_some(dir_popover, |el, pop| el.child(pop))
            .when_some(git_popover, |el, pop| el.child(pop))
            .when_some(completion_popup, |el, popup| el.child(popup))
    }

    /// Looks for text in the output. With `can_filter` it can also leave out the commands without it.
    fn render_terminal_find_bar(
        &self,
        pane: &TerminalPane,
        can_filter: bool,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mono_font = self.settings.font_family.clone();
        let has_focus = self.has_focus(pane);
        let query = pane.block_filter.clone();
        let active = pane.filter_active && has_focus;
        let case_sensitive = pane.search_case_sensitive;
        let filter_only = pane.search_filter_only;
        let total = pane.search_matches.len();
        let cur_idx = if total > 0 {
            pane.search_current.min(total - 1) + 1
        } else {
            0
        };
        let counter_text = if query.is_empty() {
            String::new()
        } else if total == 0 {
            "无匹配".to_string()
        } else {
            format!("{cur_idx} / {total}")
        };
        let no_match = !query.is_empty() && total == 0;

        let (field, hint) = (Field::OutputQuery, "查找");
        let input = match has_focus {
            true => self.render_field(field, &query, hint, 14.0, cx),
            false => self.render_idle_field(field, &query, hint, cx),
        };

        let bookmarks_only = pane.bookmarks_only;
        let filters = can_filter.then(|| {
            [
                ui::suggestion(
                    theme,
                    "find-toggle-filter-only",
                    "只看匹配的",
                    filter_only,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(t) = this.active_tab_mut() {
                            t.search_filter_only = !t.search_filter_only;
                            t.recompute_search_matches(false);
                            t.scroll_to_active_search_match(line_h);
                        }
                        cx.notify();
                    }),
                ),
                ui::suggestion(
                    theme,
                    "find-bookmarks-only",
                    "只看收藏的",
                    bookmarks_only,
                    cx.listener(|this, _, _, cx| {
                        if let Some(t) = this.active_tab_mut() {
                            t.bookmarks_only = !t.bookmarks_only;
                        }
                        cx.notify();
                    }),
                ),
            ]
        });
        div()
            .when(!has_focus, |el| el.opacity(UNFOCUSED))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1p5()
            .px_4()
            .py_1p5()
            .border_b_1()
            .border_color(theme.border_subtle)
            .text_size(px(12.0))
            .child(
                ui::input_box(theme, active)
                    .id("terminal-find-input")
                    .flex_1()
                    .max_w(px(420.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if let Some(t) = this.active_tab_mut() {
                                t.filter_active = true;
                            }
                            cx.notify();
                        }),
                    )
                    .child(icon(Icons::SEARCH, px(12.0), theme.text_muted))
                    .child(input.font_family(mono_font)),
            )
            .child(
                div()
                    .min_w(px(48.0))
                    .px_1()
                    .text_color(match no_match {
                        true => theme.accent_red,
                        false => theme.text_muted,
                    })
                    .child(counter_text),
            )
            .child(ui::icon_btn(
                theme,
                "find-prev-match",
                Icons::CHEVRON_UP,
                match cfg!(target_os = "macos") {
                    true => "上一个 (⇧Enter)",
                    false => "上一个 (Shift+Enter)",
                },
                false,
                cx.listener(move |this, _, _, cx| {
                    if let Some(t) = this.active_tab_mut() {
                        t.step_search_match(false, line_h);
                    }
                    cx.notify();
                }),
            ))
            .child(ui::icon_btn(
                theme,
                "find-next-match",
                Icons::CHEVRON_DOWN,
                "下一个 (Enter)",
                false,
                cx.listener(move |this, _, _, cx| {
                    if let Some(t) = this.active_tab_mut() {
                        t.step_search_match(true, line_h);
                    }
                    cx.notify();
                }),
            ))
            .child(
                ui::suggestion(
                    theme,
                    "find-toggle-case",
                    "Aa",
                    case_sensitive,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(t) = this.active_tab_mut() {
                            t.search_case_sensitive = !t.search_case_sensitive;
                            t.recompute_search_matches(false);
                            t.scroll_to_active_search_match(line_h);
                        }
                        cx.notify();
                    }),
                )
                .tooltip(make_tooltip("区分大小写", theme)),
            )
            .children(filters.into_iter().flatten())
            .child(div().flex_1())
            .child(ui::icon_btn(
                theme,
                "clear-block-filter",
                Icons::CLOSE,
                "",
                false,
                cx.listener(|this, _, _, cx| {
                    if let Some(t) = this.active_tab_mut() {
                        t.filter_active = false;
                        t.bookmarks_only = false;
                        t.block_filter.clear();
                        t.search_matches.clear();
                        t.search_current = 0;
                    }
                    cx.notify();
                }),
            ))
    }

    /// Click handler that runs `cmd` and puts the branch popover away.
    fn run_and_close(
        cmd: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static + use<> {
        let view = cx.weak_entity();
        move |_, _, cx| {
            let _ = view.update(cx, |this, cx| {
                if let Some(t) = this.active_tab_mut() {
                    t.git_popover_open = false;
                }
                this.rerun_command(cmd.clone(), cx);
            });
        }
    }

    /// Branch, changed files and a few git commands, opened from the branch above the input.
    fn render_git_context_popover(
        &self,
        bottom: f32,
        width: f32,
        max_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let Some(tab) = self.active_tab() else {
            return div().into_any_element();
        };
        let (git, branch) = (tab.prompt_context.clone(), tab.session.git_branch());
        let dialect = tab.session.dialect();
        let is_looked_up = tab.knows_context;
        let is_out_of_reach = tab.session.is_behind_menu();
        let current = git
            .git_branch
            .clone()
            .or(branch)
            .unwrap_or_else(|| "HEAD".into());
        let count = |text: String, color| div().text_color(color).child(text);
        let header = popover::header(theme, Icons::GIT_BRANCH, theme.accent_green)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .font_family(mono.clone())
                    .text_size(px(12.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(current.clone()),
                    )
                    .when(git.has_git_changes(), |el| {
                        el.child(count(
                            format!("+{}", git.git_insertions),
                            theme.accent_green,
                        ))
                        .child(count(format!("-{}", git.git_deletions), theme.accent_red))
                    }),
            )
            .child(
                div().flex().flex_shrink_0().items_center().children(
                    [
                        ("git-act-status", "状态", "git status"),
                        ("git-act-diff", "改动统计", "git diff --stat"),
                        ("git-act-log", "最近提交", "git log --oneline -n 15"),
                        ("git-act-pull", "拉取", "git pull"),
                    ]
                    .map(|(id, label, cmd)| {
                        div()
                            .id(id)
                            .flex()
                            .items_center()
                            .h(px(22.0))
                            .px_2()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(theme.text_secondary)
                            .hover(move |s| s.bg(theme.hover_bg).text_color(theme.text_primary))
                            .tooltip(make_tooltip(cmd, theme))
                            .on_mouse_down(
                                MouseButton::Left,
                                Self::run_and_close(cmd.to_string(), cx),
                            )
                            .child(label)
                    }),
                ),
            );

        let branches = git
            .git_branches
            .iter()
            .filter(|name| **name != current)
            .enumerate()
            .map(|(idx, name)| {
                popover::row(theme, ("git-pop-br", idx), false)
                    .on_mouse_down(
                        MouseButton::Left,
                        Self::run_and_close(format!("git checkout {}", dialect.escape(name)), cx),
                    )
                    .child(icon(Icons::GIT_BRANCH, px(12.0), theme.text_muted))
                    .child(popover::row_name(theme, mono.clone()).child(name.clone()))
            })
            .collect::<Vec<_>>();
        let files = git
            .git_files
            .iter()
            .enumerate()
            .map(|(idx, (code, path))| {
                let color = if code.contains('D') {
                    theme.accent_red
                } else if code.contains('?') || code.contains('A') {
                    theme.accent_green
                } else {
                    theme.accent_yellow
                };
                popover::row(theme, ("git-pop-file", idx), false)
                    .on_mouse_down(
                        MouseButton::Left,
                        Self::run_and_close(format!("git diff -- {}", dialect.escape(path)), cx),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(13.0))
                            .font_family(mono.clone())
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(color)
                            .child(code.trim().chars().take(1).collect::<String>()),
                    )
                    .child(popover::row_name(theme, mono.clone()).child(path.clone()))
            })
            .collect::<Vec<_>>();
        let about_files = match (is_looked_up, files.is_empty()) {
            (true, true) => Some("工作区干净，没有未提交的改动"),
            (true, false) => Some("未提交的改动（点击查看差异）"),
            (false, _) if is_out_of_reach => None,
            (false, _) => Some("正在读取…"),
        };
        let label = |text: &'static str| {
            div()
                .flex_shrink_0()
                .px(px(15.0))
                .pt(px(7.0))
                .pb(px(3.0))
                .text_size(px(10.5))
                .text_color(theme.text_muted)
                .child(text)
        };

        popover::frame(theme, "git-popover", 16.0, bottom, width)
            .max_h(px(max_h.min(360.0)))
            .on_mouse_down_out(cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                this.dismissed_by_click = Some(ev.position);
                if let Some(t) = this.active_tab_mut() {
                    t.git_popover_open = false;
                }
                cx.notify();
            }))
            .child(header)
            .child(
                div()
                    .id("git-pop-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb_1()
                    .children(about_files.map(label))
                    .children(files)
                    .when(!branches.is_empty(), |el| {
                        el.child(label("其他分支（点击切换）")).children(branches)
                    }),
            )
            .into_any_element()
    }

    /// A command and its output. While a long output is scrolled, the command stays above it.
    fn render_block_section(
        &self,
        pane: &TerminalPane,
        block: &Block,
        host: Option<String>,
        cell_w: f32,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mono_font = self.settings.font_family.clone();
        let font_size = self.settings.font_size;
        let block_id = block.id;
        let has_focus = self.has_focus(pane);
        let remote_home = block
            .is_remote
            .then(|| pane.session.completion_env().home_dir());
        let cwd = match &remote_home {
            Some(home) => short_path(&block.cwd, home),
            None => shorten_path(&block.cwd),
        };
        let group_name: SharedString = format!("blk-{}", block_id.0).into();
        // O(1) Arc clone for completed blocks during 120fps scrolling (plain output fetched lazily on Copy click)
        let lines_arc: Arc<Vec<TermLine>> = block.output_lines_arc();

        let is_failed =
            matches!(block.status, BlockStatus::Completed { exit_code, .. } if exit_code != 0);

        let is_running = block.status.is_running();
        let small = px((font_size - 2.5).clamp(10.5, 16.0));
        let took = match block.status {
            BlockStatus::Completed { duration_ms, .. } if self.settings.show_block_duration => {
                Some(format!("({})", format_warp_duration(duration_ms)))
            }
            _ => None,
        };
        let now = Local::now();
        let started = clock(block.started_at, now);
        let running_for = is_running.then(|| (now - block.started_at).num_seconds());
        let place = || {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(20.0))
                .pb(px(2.0))
                .font_family(mono_font.clone())
                .text_size(small)
                .text_color(theme.text_muted)
                .children(host.clone().map(|host| {
                    let (bg, color) = match block.is_remote {
                        true => (theme.chosen_bg, theme.chosen_text),
                        false => (theme.surface_elevated, theme.text_secondary),
                    };
                    div()
                        .min_w(px(64.0))
                        // In a narrow window it gives way before the path does.
                        .flex_shrink(1000.0)
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded_sm()
                        .bg(bg)
                        .text_color(color)
                        .when(block.is_remote, |el| {
                            el.child(icon(Icons::SERVER, small, color))
                        })
                        .child(div().min_w_0().truncate().child(host))
                }))
                .child(ui::tail_text(cwd.clone()))
                .children(took.clone().map(|took| div().flex_shrink_0().child(took)))
                .when_some(block.git_branch.clone(), |el, branch| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(theme.accent_purple)
                            .child(icon(Icons::GIT_BRANCH, small, theme.accent_purple))
                            .child(branch),
                    )
                })
                .when(is_failed, |el| {
                    let code = block.status.exit_code().unwrap_or(1);
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded_sm()
                            .bg(theme.err_chip_bg)
                            .text_color(theme.accent_red)
                            .child(format!("退出码 {code}")),
                    )
                })
                .when(block.bookmarked, |el| {
                    el.child(icon(Icons::STAR_FILLED, small, theme.accent_yellow))
                })
                .child(div().flex_1())
                .children(running_for.map(|secs| {
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_color(theme.accent_warp)
                        .child(running_ring(small, theme.accent_warp, secs))
                        .child(elapsed(secs))
                }))
                .child(div().flex_shrink_0().child(started.clone()))
        };

        // Hover-only action capsule; it floats over the block's top-right corner so it neither
        // stretches the meta row nor cuts into the path. A right click offers the same and more.
        let is_menu_open = self.context_menu.is_some();
        let on_click = |action| {
            cx.listener(move |this: &mut Self, _: &gpui::MouseDownEvent, _, cx| {
                this.act(action, Target::Block(block_id), cx);
            })
        };
        let actions = div()
            .absolute()
            .top(px(-6.0))
            .right(px(-4.0))
            .flex()
            .items_center()
            .gap(px(1.0))
            .p(px(1.0))
            .rounded(px(8.0))
            .bg(theme.popup_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .shadow(theme.card_shadow())
            .opacity(0.0)
            .when(!is_menu_open, |el| {
                el.group_hover(group_name.clone(), |s| s.opacity(1.0))
            })
            .child(ui::icon_btn(
                theme,
                format!("filter-blk-{}", block_id.0),
                Icons::FILTER,
                format!(
                    "查找{}",
                    self.settings
                        .shortcuts
                        .tooltip_suffix(ShortcutAction::FilterBlocks)
                ),
                false,
                on_click(Action::Find),
            ))
            .child(ui::icon_btn(
                theme,
                format!("copy-cmd-{}", block_id.0),
                Icons::COPY,
                "复制命令",
                false,
                on_click(Action::CopyCommand),
            ))
            .child(ui::icon_btn(
                theme,
                format!("copy-out-{}", block_id.0),
                Icons::CLIPBOARD_TEXT,
                "复制输出",
                false,
                on_click(Action::CopyOutput),
            ))
            .map(|el| match is_running {
                true => el.child(ui::icon_btn(
                    theme,
                    "blocks-in-running",
                    Icons::TERMINAL,
                    "切换成命令块",
                    false,
                    on_click(Action::SwitchToBlocks),
                )),
                false => el
                    .child(ui::icon_btn(
                        theme,
                        format!("rerun-{}", block_id.0),
                        Icons::REFRESH,
                        "重新运行",
                        false,
                        on_click(Action::RunAgain),
                    ))
                    .child(ui::icon_btn(
                        theme,
                        format!("collapse-{}", block_id.0),
                        if block.collapsed {
                            Icons::CHEVRON_RIGHT
                        } else {
                            Icons::CHEVRON_DOWN
                        },
                        if block.collapsed {
                            "展开输出"
                        } else {
                            "折叠输出"
                        },
                        false,
                        on_click(Action::Fold),
                    )),
            })
            .child(ui::icon_btn(
                theme,
                format!("bookmark-{}", block_id.0),
                if block.bookmarked {
                    Icons::STAR_FILLED
                } else {
                    Icons::STAR
                },
                if block.bookmarked {
                    "取消收藏"
                } else {
                    "收藏此块"
                },
                false,
                on_click(Action::Bookmark),
            ));

        let is_expanded_large = pane.expanded_large_blocks.contains(&block_id);
        let output_highlights = pane.block_output_highlights(block_id);
        let has_search_hits = !output_highlights.is_empty();
        let drawn = match is_expanded_large || has_search_hits {
            true => LeftOut::DRAWN_AT_MOST,
            false => LeftOut::DRAWN,
        };
        let truncated = pane
            .left_out
            .of(block_id, is_running, lines_arc.len(), drawn);
        let visible_lines: Arc<Vec<TermLine>> = match truncated {
            0 => lines_arc,
            _ => Arc::new(lines_arc[truncated..].to_vec()),
        };

        let cmd_highlights = pane.block_command_highlights(block_id);
        let output_highlights = output_highlights
            .into_iter()
            .filter_map(|(r, c0, c1, active)| {
                r.checked_sub(truncated).map(|vr| (vr, c0, c1, active))
            })
            .collect::<Vec<_>>();
        let has_active_match = pane.active_search_block_id() == Some(block_id);
        let is_focused_block = pane.focused_block_id == Some(block_id);

        let head = |command: Div| {
            div().flex().flex_col().w_full().child(place()).child(
                command
                    .min_w_0()
                    .font_family(mono_font.clone())
                    .text_size(px(font_size))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.text_command),
            )
        };
        // Of a long command only the first lines stay above its output.
        let is_long = block.command.len() > pane.last_grid_size.0 || block.command.contains('\n');
        let escape = pane.session.dialect().escape_sign();
        let text =
            |limit| render_command_text(&block.command, escape, &cmd_highlights, limit, theme);
        let short_head = is_long.then(|| {
            let command_h = (font_size * 1.618).round() * PINNED_LINES as f32;
            let command = div().max_h(px(command_h)).overflow_hidden();
            head(command.child(text(PINNED_LINES)))
        });
        let head = head(div().child(text(usize::MAX)));

        let has_menu = self.has_context_menu(pane.id, block_id);
        let (ground, hovered) = match is_failed {
            true => (theme.block_error_bg, theme.block_error_bg),
            false if has_menu => (theme.block_hover_bg, theme.block_hover_bg),
            false if is_menu_open => (theme.app_bg, theme.app_bg),
            false => (theme.app_bg, theme.block_hover_bg),
        };
        // Down the left edge: what is being looked at, how it went, or where it ran.
        let edge = match block.status {
            _ if has_menu => Some(theme.accent_warp),
            _ if has_active_match => Some(rgb(0xff9f1c).into()),
            _ if is_focused_block => Some(theme.accent_warp),
            _ if is_failed => Some(theme.accent_red),
            _ if is_running => Some(theme.accent_warp),
            _ if block.is_remote => Some(theme.accent_cyan),
            _ if block.bookmarked => Some(theme.accent_yellow),
            _ => None,
        };

        // Where the output of a running command goes on, and with it what is typed.
        let cursor = block.cursor();
        let cursor =
            cursor.map(|(row, col, is_seen)| (row.saturating_sub(truncated), col, is_seen));
        let types_here = has_focus && self.types_into_session();

        let place_in_window = Rc::new(Cell::new(Bounds::default()));
        let measured = Rc::clone(&place_in_window);

        let has_output = !block.collapsed && !visible_lines.is_empty();
        let output = (is_running || has_output).then(|| {
            let earlier = (truncated > 0).then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .pb_1p5()
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(format!("前面还有 {truncated} 行"))
                    .when(!is_expanded_large, |row| {
                        row.child(ui::row_action(
                            theme,
                            format!("expand-large-blk-{}", block_id.0),
                            "显示",
                            cx.listener(move |this, _, _, cx| {
                                if let Some(t) = this.active_tab_mut() {
                                    t.expanded_large_blocks.insert(block_id);
                                }
                                cx.notify();
                            }),
                        ))
                    })
            });
            let rows = cursor.map_or(0, |(row, ..)| row + 1);
            let seen = cursor.filter(|(.., is_seen)| *is_seen && has_focus);
            let typing = cursor.filter(|_| types_here);
            let typing =
                typing.map(|(row, col, _)| self.render_typing((row, col), (cell_w, line_h), cx));
            let grid = div()
                .relative()
                .w_full()
                // It has room for the line that is still empty.
                .min_h(px(rows as f32 * line_h))
                .child(render_selectable_gpu_grid(
                    self.selectable(pane, OutputSelectionSource::Block(block_id), truncated),
                    visible_lines,
                    theme,
                    mono_font.clone(),
                    font_size,
                    cell_w,
                    line_h,
                    seen.map(|(row, col, _)| self.grid_cursor(row, col)),
                    output_highlights,
                    cx,
                ))
                .children(typing);
            div()
                .flex()
                .flex_col()
                .w_full()
                .pt(px(6.0))
                .children(earlier)
                .child(grid)
        });

        div()
            .relative()
            .group(group_name)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .w_full()
            .px(px(16.0))
            .py(px(BLOCK_PY))
            .border_t_1()
            .border_color(theme.border_subtle)
            .bg(ground)
            .hover(move |s| s.bg(hovered))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    this.open_block_menu(block_id, place_in_window.get(), ev, cx);
                }),
            )
            .child(
                canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            // A click into it is one into the input, as long as it has the place of that.
            .when(is_running, |el| {
                el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.filter_active = false;
                        }
                    }),
                )
            })
            .children(edge.map(|color| {
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.5))
                    .bg(color)
            }))
            .child(
                PinnedHead::new(head, theme.border_strong)
                    .short(short_head)
                    .tools(actions)
                    .body(output)
                    .padding(BLOCK_PY)
                    .scrolled_by(pane.scroll_handle.clone()),
            )
    }

    /// Font and height of the items in the line above the input.
    fn context_metrics(&self) -> (f32, f32) {
        let font = (self.settings.font_size - 1.5).clamp(11.0, 20.0);
        (font, (font * 1.25 + 8.5).round().max(24.0))
    }

    /// Height of the input dock when `lines` lines have been typed.
    pub(crate) fn dock_height(&self, lines: usize, line_h: f32) -> f32 {
        let lines = lines.max(1) as f32;
        let input = (lines * (line_h + 6.0) + (lines - 1.0) * INPUT_LINE_GAP).max(INPUT_MIN_H);
        1.0 + DOCK_TOP + self.context_metrics().1 + DOCK_GAP + input + DOCK_BOTTOM
    }

    /// Where the session is, and below it the input line. As long as nothing is seen of the command
    /// that was `sent`, it stays there.
    fn render_editor_dock(
        &self,
        pane: &TerminalPane,
        sent: Option<String>,
        cell_w: f32,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mono_font = self.settings.font_family.clone();
        let (item_font, item_h) = self.context_metrics();
        let item_icon = (item_font - 0.5).clamp(11.0, 18.0);
        let is_ssh = pane.session.is_ssh();
        // Instead of the strip above the output there is a red line above the input.
        let is_marked = pane.is_production && self.windows_at_side();
        let (host_bg, host_color) = match is_marked {
            true => (theme.err_chip_bg, theme.accent_red),
            false => (theme.chosen_bg, theme.chosen_text),
        };
        let has_remote_host = pane.has_remote_host();
        let has_sftp = pane.session.has_sftp();
        let host = pane.session.host();
        let user = pane.session.user();
        let cwd = pane.session.cwd();
        let git = pane.prompt_context.clone();
        let branch = git.git_branch.clone().or_else(|| pane.session.git_branch());
        let git_changes = git.has_git_changes().then(|| {
            let part = |text: String, color| div().text_color(color).child(text);
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(part(git.git_changed_files.to_string(), theme.text_muted))
                .child(part(format!("+{}", git.git_insertions), theme.accent_green))
                .child(part(format!("-{}", git.git_deletions), theme.accent_red))
        });
        let environment = [
            (
                "prompt-python",
                git.python_env.map(|v| format!("py {v}")),
                theme.accent_yellow,
            ),
            (
                "prompt-node",
                git.node_version.map(|v| format!("node {v}")),
                theme.accent_green,
            ),
            (
                "prompt-k8s",
                git.k8s_context.map(|v| format!("k8s {v}")),
                theme.accent_blue,
            ),
        ];
        let git_open = pane.git_popover_open;
        let dir_open = pane.dir_popover.open;
        let vim_enabled = pane.editor.vim_enabled;
        let vim_mode = pane.editor.vim_mode;
        // When space runs out the host gives way first, then the path, down to ~6 characters.
        let cwd_label = short_path(&cwd, &pane.session.completion_env().home_dir());
        let readable = cwd_label.chars().count().min(6) as f32;
        let path_min_w = 56.0 + readable * cell_w * item_font / self.settings.font_size;

        let item = |id: &'static str| {
            popover::context_item(theme, id, px(item_h))
                .bg(theme.prompt_chip_bg)
                .font_family(mono_font.clone())
                .text_size(px(item_font))
        };
        let opens = |el: Stateful<Div>, open: bool| {
            let el = el.cursor_pointer();
            if open {
                el.bg(theme.chosen_bg).border_color(theme.accent_warp)
            } else {
                el.hover(move |s| s.bg(theme.hover_bg).border_color(theme.accent_warp))
            }
        };

        let has_focus = self.has_focus(pane);
        let faint = |el: Div| el.when(!has_focus, |el| el.opacity(UNFOCUSED));
        let place = opens(item("prompt-dir-chip"), dir_open)
            .min_w(px(path_min_w))
            .flex_shrink(1.0)
            .text_color(theme.prompt_chip_text)
            .tooltip(make_tooltip("切换目录", theme))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                    if this.dismissed_by_click.take() != Some(ev.position) {
                        this.toggle_dir_switcher_popover(cx);
                    }
                }),
            )
            .child(icon(Icons::FOLDER, px(item_icon), theme.prompt_chip_text))
            .child(ui::tail_text(cwd_label))
            .child(icon(
                if dir_open {
                    Icons::CHEVRON_UP
                } else {
                    Icons::CHEVRON_DOWN
                },
                px((item_icon - 2.0).max(9.5)),
                theme.text_muted,
            ));

        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .w_full()
            .px(px(16.0))
            .pt(px(DOCK_TOP))
            .pb(px(DOCK_BOTTOM))
            .gap(px(DOCK_GAP))
            .bg(theme.app_bg)
            .border_t_1()
            .border_color(theme.border_subtle)
            .relative()
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_input_menu))
            .when(is_marked, |el| {
                let line = div().absolute().top(px(-1.0)).left_0().right_0();
                el.child(line.h(px(2.0)).bg(self.theme.accent_red))
            })
            .child(
                div()
                    .map(faint)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .when(is_ssh, |el| {
                                el.child(
                                    item("prompt-host")
                                        .min_w(px(48.0))
                                        .flex_shrink(6.0)
                                        .bg(host_bg)
                                        .border_color(theme.border_subtle)
                                        .text_color(host_color)
                                        .child(icon(Icons::SERVER, px(item_icon), host_color))
                                        .child(div().min_w_0().truncate().child(
                                            match user.is_empty() {
                                                true => host,
                                                false => format!("{user}@{host}"),
                                            },
                                        )),
                                )
                            })
                            .child(place)
                            .when_some(branch, |el, branch| {
                                el.child(
                                    opens(item("prompt-git"), git_open)
                                        .tooltip(make_tooltip("查看改动、切换分支", theme))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                |this, ev: &gpui::MouseDownEvent, _, cx| {
                                                    if this.dismissed_by_click.take()
                                                        == Some(ev.position)
                                                    {
                                                        return;
                                                    }
                                                    if let Some(t) = this.active_tab_mut() {
                                                        t.dir_popover = DirPopover::default();
                                                        t.git_popover_open = !t.git_popover_open;
                                                        let (id, is_open) =
                                                            (t.id, t.git_popover_open);
                                                        if is_open {
                                                            this.look_up_prompt_context(id);
                                                        }
                                                    }
                                                    cx.notify();
                                                },
                                            ),
                                        )
                                        .child(icon(
                                            Icons::GIT_BRANCH,
                                            px(item_icon),
                                            theme.accent_green,
                                        ))
                                        .text_color(theme.accent_green)
                                        .child(div().max_w(px(260.0)).truncate().child(branch))
                                        .children(git_changes),
                                )
                            })
                            .children(environment.into_iter().filter_map(|(id, label, color)| {
                                Some(item(id).text_color(color).child(label?))
                            }))
                            .when(has_remote_host && !self.panel_layout().sftp, |el| {
                                el.child(
                                    ui::secondary_icon_btn(
                                        theme,
                                        "prompt-open-sftp",
                                        Icons::FOLDER,
                                        match has_sftp {
                                            true => "SFTP 文件",
                                            false => "启用 SFTP",
                                        },
                                        cx.listener(|this, _, _, cx| {
                                            this.toggle_side_panel(SidePanel::Sftp, cx);
                                        }),
                                    )
                                    .h(px(item_h))
                                    .map(|btn| only_with(has_focus, btn)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(vim_enabled, |el| {
                                let cn_mode = match vim_mode {
                                    VimMode::Insert => "VIM 插入",
                                    VimMode::Normal => "VIM 正常",
                                    VimMode::Visual => "VIM 可视",
                                    VimMode::VisualLine => "VIM 行选",
                                };
                                el.child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.vim_mode_color(vim_mode))
                                        .child(cn_mode),
                                )
                            })
                            .children(
                                self.render_send_btn(cx)
                                    .map(|btn| only_with(has_focus, btn)),
                            ),
                    ),
            )
            .child(
                self.render_editor_surface(pane, sent, line_h, cx)
                    .map(faint),
            )
    }

    fn render_editor_surface(
        &self,
        pane: &TerminalPane,
        sent: Option<String>,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let mono_font = self.settings.font_family.clone();
        let font_size = self.settings.font_size;
        let cursor_style = self.settings.cursor_style;
        let has_focus = self.has_focus(pane);
        let show_inline = self.settings.inline_suggestions && has_focus;
        let show_validation = self.settings.command_validation;
        let sent = sent.filter(|_| pane.editor.is_empty()).map(|command| {
            let mut editor = pane.editor.clone();
            editor.try_out(command, usize::MAX);
            editor
        });
        let editor = sent.as_ref().unwrap_or(&pane.editor);
        let text = editor.text();
        let cursor = editor.cursor();
        let sel = editor.selection_range();
        let dialect = pane.session.dialect();
        let spans = editor.syntax_spans(dialect.escape_sign());
        let ghost = if show_inline {
            editor.ghost_suffix().map(ToOwned::to_owned)
        } else {
            None
        };
        // The arrow that opens the list is not needed while it is open.
        let menu_open = pane.completion.is_open();
        let has_completions = show_inline && !pane.completion.is_empty() && !menu_open;
        // A candidate is only being tried out until Space or Enter settles it.
        let trial = pane.completion.filled_range(cursor);
        let knows_commands = pane.session.completion_env().knows_commands();
        let invalid_ranges = if show_validation && knows_commands {
            self.completer.find_invalid_command_ranges(text, dialect)
        } else {
            Vec::new()
        };
        let vim_normal = editor.vim_enabled && editor.vim_mode != VimMode::Insert;

        let has_keys = has_focus && self.types_into_session();
        let editor_owns_ime = has_keys && !vim_normal;
        let ime_marked = if editor_owns_ime {
            self.ime_marked_text.clone()
        } else {
            None
        };
        // While something else takes the keys, only a faint mark shows where typing will go on. A pane
        // without the focus does without it, unless it stands between two letters: its room alone would
        // look like a blank there.
        let is_bar = cursor_style == CursorStyleSetting::Bar && !vim_normal;
        let caret_color = match (has_keys, vim_normal) {
            _ if !has_focus && is_bar => transparent_black(),
            (false, _) => theme.border_strong,
            (true, true) => theme.accent_yellow,
            (true, false) => theme.accent_warp,
        };
        let view = cx.entity();
        let caret = || {
            render_caret_with_ime(
                theme,
                render_caret(caret_color, vim_normal, cursor_style, font_size),
                ime_marked.clone(),
                editor_owns_ime.then(|| self.ime_anchor(view.clone())),
            )
        };

        let mut line_rows = Vec::new();
        let mut line_start = 0usize;
        let total_lines = editor.line_count();
        let is_held = pane.held_in_input != Held::No;

        for line_idx in 0..total_lines {
            let line_end = text[line_start..]
                .find('\n')
                .map_or(text.len(), |rel| line_start + rel);
            let is_last_line = line_idx + 1 == total_lines;
            // Filled below, and looked at when the mouse is used.
            let pieces = DrawnPieces::default();
            let pressed_on = Rc::clone(&pieces);
            let moved_over = Rc::clone(&pieces);

            let mut row = div()
                .id(("editor-line", line_idx))
                .relative()
                .flex()
                .items_center()
                .min_h(px(line_h + 6.0))
                .w_full()
                .cursor_text()
                .font_family(mono_font.clone())
                .text_size(px(font_size + 0.5))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                        let at = pointed_in(&pressed_on, line_end, ev.position.x);
                        if let Some(tab) = this.active_tab_mut() {
                            tab.filter_active = false;
                            tab.output_selection = None;
                            tab.editor.press(at, ev.click_count, ev.modifiers.shift);
                            tab.held_in_input = Held::Down(ev.position);
                        }
                        cx.notify();
                    }),
                )
                .when(is_held, |row| {
                    row.child(follow_mouse(cx, move |this, ev, seen, cx| {
                        // Above and below all lines it is the first or the last one.
                        let (y, gap) = (ev.position.y, px(INPUT_LINE_GAP));
                        let is_here = (line_idx == 0 || y >= seen.top())
                            && (is_last_line || y < seen.bottom() + gap);
                        if is_here
                            && let Some(tab) = this.active_tab_mut()
                            && tab.held_in_input.moved(ev)
                        {
                            let at = pointed_in(&moved_over, line_end, ev.position.x);
                            tab.editor.drag(at);
                            cx.notify();
                        }
                    }))
                });

            if text.is_empty() && line_idx == 0 {
                row = row.child(caret());
            } else {
                for span in &spans {
                    let s = span.range.start.max(line_start);
                    let e = span.range.end.min(line_end);
                    if s >= e {
                        continue;
                    }
                    let mut i = s;
                    while i < e {
                        if cursor == i {
                            row = row.child(caret());
                        }
                        let mut next_stop = e;
                        if cursor > i && cursor < next_stop {
                            next_stop = cursor;
                        }
                        if let Some(sr) = &sel {
                            if sr.start > i && sr.start < next_stop {
                                next_stop = sr.start;
                            }
                            if sr.end > i && sr.end < next_stop {
                                next_stop = sr.end;
                            }
                        }
                        for range in invalid_ranges.iter().chain(&trial) {
                            if range.start > i && range.start < next_stop {
                                next_stop = range.start;
                            }
                            if range.end > i && range.end < next_stop {
                                next_stop = range.end;
                            }
                        }
                        let on_trial = trial.as_ref().is_some_and(|r| r.contains(&i));
                        let in_sel = sel.as_ref().is_some_and(|sr| i >= sr.start && i < sr.end);
                        let is_invalid_cmd =
                            invalid_ranges.iter().any(|r| i >= r.start && i < r.end);
                        let color = if is_invalid_cmd {
                            theme.text_primary
                        } else {
                            theme.syntax_color(span.kind)
                        };
                        let piece = StyledText::new(text[i..next_stop].to_string());
                        pieces.borrow_mut().push((i, piece.layout().clone()));
                        let mut piece_div = div()
                            .whitespace_nowrap()
                            .pb(px(2.0))
                            .border_b_2()
                            .border_color(if is_invalid_cmd {
                                theme.accent_red
                            } else {
                                transparent_black()
                            })
                            .text_color(color)
                            .child(piece);
                        if is_invalid_cmd {
                            piece_div = piece_div.border_dashed();
                        }
                        if in_sel {
                            piece_div = piece_div.bg(theme.selection_bg);
                        } else if on_trial {
                            piece_div = piece_div.bg(theme.popup_selected_bg);
                        }
                        row = row.child(piece_div);
                        i = next_stop;
                    }
                }
                if cursor == line_end {
                    row = row.child(caret());
                }
                if is_last_line && cursor == text.len() && !text.is_empty() {
                    let has_ghost = ghost.is_some();
                    if let Some(suffix) = &ghost {
                        row = row.child(
                            div()
                                .whitespace_nowrap()
                                .pb(px(2.0))
                                .border_b_2()
                                .border_color(transparent_black())
                                .text_color(theme.ghost_text)
                                .child(suffix.clone()),
                        );
                    }
                    // Take what is suggested in grey, or see what else there is.
                    if (has_ghost || has_completions) && !menu_open {
                        row = row.child(
                            div()
                                .ml(px(8.0))
                                .mb(px(3.0))
                                .flex()
                                .items_center()
                                .h(px(21.0))
                                .when(has_ghost, |pill| {
                                    pill.child(
                                        div()
                                            .id("accept-ghost-pill")
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .h_full()
                                            .pl(px(6.0))
                                            .pr(px(3.0))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(theme.hover_bg))
                                            .tooltip(make_tooltip("采用 (→)", theme))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.accept_inline_autosuggestion(cx);
                                                }),
                                            )
                                            .child(icon(
                                                Icons::ARROW_RIGHT,
                                                px(12.5),
                                                theme.text_muted,
                                            )),
                                    )
                                })
                                .child(
                                    div()
                                        .id("toggle-comp-pill")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .h_full()
                                        .pl(if has_ghost { px(2.0) } else { px(6.0) })
                                        .pr(px(5.5))
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(theme.hover_bg))
                                        .tooltip(make_tooltip("列出全部候选", theme))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.with_completion(cx, |menu, editor| {
                                                    menu.toggle(editor)
                                                });
                                            }),
                                        )
                                        .child(icon(Icons::CARET_DOWN, px(9.5), theme.text_muted)),
                                ),
                        );
                    }
                }
            }

            line_rows.push(row);
            line_start = (line_end + 1).min(text.len());
        }

        div()
            .flex()
            .flex_col()
            .w_full()
            .min_h(px(INPUT_MIN_H))
            .gap(px(INPUT_LINE_GAP))
            .children(line_rows)
    }

    /// Typed characters arrive through this, and macOS puts the choices of an input method next to it.
    fn ime_anchor(&self, view: Entity<Self>) -> ImeAnchorElement {
        ImeAnchorElement::new(
            self.focus_handle.clone(),
            view,
            Rc::clone(&self.ime_anchor_bounds),
            px(self.settings.line_height_px()),
        )
    }

    /// Lies at the cursor of a grid: what is being composed there, in line with the text around it.
    fn render_typing(
        &self,
        (row, col): (usize, usize),
        (cell_w, line_h): (f32, f32),
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let marked = self.ime_marked_text.clone().map(|marked| {
            div().bg(theme.app_bg_solid).child(
                div()
                    .h(px(line_h))
                    .line_height(px(line_h))
                    .whitespace_nowrap()
                    .border_b_2()
                    .border_color(theme.accent_warp)
                    .bg(theme.selection_bg)
                    .text_color(theme.text_command)
                    .child(marked),
            )
        });
        div()
            .absolute()
            .left(px(col as f32 * cell_w))
            .top(px(row as f32 * line_h))
            .flex()
            .font_family(self.settings.font_family.clone())
            .text_size(px(self.settings.font_size))
            .children(marked)
            .child(self.ime_anchor(cx.entity()))
    }

    fn grid_cursor(&self, row: usize, col: usize) -> GridCursor {
        GridCursor {
            row,
            col,
            style: self.settings.cursor_style,
            has_keys: self.types_into_session(),
        }
    }

    /// Width of `text` in the input line, whose font is half a point larger than the grid's.
    fn input_text_width(&self, text: &str, cell_w: f32) -> f32 {
        let font = self.settings.font_size;
        let narrow = cell_w * (font + 0.5) / font;
        text.chars()
            // Chinese, Japanese and Korean characters fill a square.
            .map(|ch| if ch >= '\u{1100}' { font + 0.5 } else { narrow })
            .sum()
    }

    /// The completion list, floating above the input. Its names line up with the word being
    /// completed, which starts at `word_x`.
    fn render_completion_popup(
        &self,
        menu: &CompletionMenu,
        (word_x, center_w, bottom, max_h): (f32, f32, f32, f32),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        /// From the edge of the popup to the names in it.
        const NAME_INSET: f32 = 36.0;

        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let count = menu.items().len();
        let filled = menu.filled();
        let shown = popover::fit_rows(menu.visible_rows(), filled, max_h - popover::FOOTER_H);
        let width = popover::WIDTH.min((center_w - 24.0).max(280.0));
        let left = (16.0 + word_x - NAME_INSET).clamp(16.0, (center_w - width - 16.0).max(16.0));

        let rows = menu.items()[shown.clone()]
            .iter()
            .enumerate()
            .map(|(row, item)| {
                let idx = shown.start + row;
                popover::row(theme, ("comp-item", idx), filled == Some(idx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.with_completion(cx, |menu, editor| menu.pick(idx, editor));
                        }),
                    )
                    .child(icon(
                        Icons::for_completion(item.kind),
                        px(13.0),
                        theme.completion_color(item.kind),
                    ))
                    .child(
                        popover::row_name(theme, mono.clone()).child(ui::matched_text(
                            theme,
                            &item.label,
                            &item.matched_indices,
                        )),
                    )
                    .child(
                        popover::row_note(theme)
                            .max_w(relative(0.5))
                            .child(item.description.clone()),
                    )
            })
            .collect::<Vec<_>>();

        let keys: &[_] = match menu.filled_item() {
            None => &[("Tab", "补全"), ("Esc", "关闭")],
            Some(item) if item.is_dir() => &[
                ("Tab", "切换"),
                ("空格", "选中"),
                ("→", "进入"),
                ("Esc", "还原"),
            ],
            Some(_) => &[("Tab", "切换"), ("空格", "选中"), ("Esc", "还原")],
        };

        popover::frame(theme, "completion-popover", left, bottom, width)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if let Some(tab) = this.active_tab_mut() {
                    tab.completion.hide();
                }
                cx.notify();
            }))
            .on_scroll(cx.listener(|this, ev, _, cx| {
                cx.stop_propagation();
                if let Some(tab) = this.active_tab_mut()
                    && tab.completion.scroll(popover::wheel_rows(ev))
                {
                    cx.notify();
                }
            }))
            .child(popover::list(theme, count, shown, rows))
            .child(popover::footer(
                theme,
                popover::position(filled, count),
                keys,
            ))
    }

    fn render_alt_screen(
        &self,
        pane: &TerminalPane,
        cell_w: f32,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let (lines, (crow, ccol, cvis)) = pane.session.alt_screen_snapshot();
        let cursor = (cvis && self.has_focus(pane)).then(|| self.grid_cursor(crow, ccol));

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(SCREEN_PADDING))
            .bg(theme.app_bg)
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_output_menu))
            .child(render_selectable_gpu_grid(
                self.selectable(pane, OutputSelectionSource::AltScreen, 0),
                Arc::new(lines),
                theme,
                self.settings.font_family.clone(),
                self.settings.font_size,
                cell_w,
                line_h,
                cursor,
                pane.classic_highlights(),
                cx,
            ))
    }

    /// Offers to send to several sessions while there are some, and that is not on already.
    fn render_send_btn(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.can_send_to_several() || self.sends_to_group() {
            return None;
        }
        let shortcuts = &self.settings.shortcuts;
        let keys = shortcuts.tooltip_suffix(ShortcutAction::ToggleBroadcast);
        let btn = ui::secondary_icon_btn(
            self.theme,
            "send-to-several",
            Icons::LAYERS,
            "同时发送",
            cx.listener(|this, _, _, cx| this.toggle_send_group(cx)),
        )
        .h(px(self.context_metrics().1));
        Some(btn.tooltip(make_tooltip(
            format!("把命令同时发送到多个窗口{keys}"),
            self.theme,
        )))
    }

    fn render_classic_mode(
        &self,
        pane: &TerminalPane,
        cell_w: f32,
        line_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let has_focus = self.has_focus(pane);
        let (lines, (crow, ccol, cvis)) = pane.session.classic_snapshot();
        pane.follow_output();
        let is_hooked = pane.session.is_hooked();
        let cursor = (cvis && has_focus).then(|| self.grid_cursor(crow, ccol));
        let types_here = has_focus && self.types_into_session();
        let typing = types_here.then(|| self.render_typing((crow, ccol), (cell_w, line_h), cx));
        let classic_highlights = pane.classic_highlights();
        let show_find = pane.filter_active || !pane.block_filter.is_empty();
        let screen = div()
            .id("classic-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&pane.scroll_handle)
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_output_menu))
            .p_4()
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .w_full()
                    .child(render_selectable_gpu_grid(
                        self.selectable(pane, OutputSelectionSource::Classic, 0),
                        Arc::new(lines),
                        theme,
                        self.settings.font_family.clone(),
                        self.settings.font_size,
                        cell_w,
                        line_h,
                        cursor,
                        classic_highlights,
                        cx,
                    ))
                    .children(typing),
            );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(show_find, |el| {
                el.child(self.render_terminal_find_bar(pane, false, line_h, cx))
            })
            .child(
                pane_strip(theme, false)
                    .child(div().flex_1().min_w_0().truncate().child(
                        match (is_hooked, pane.awaits_blocks()) {
                            (false, true) if pane.session.is_in_menu() => {
                                "经典模式，选好资产后自动分命令块"
                            }
                            (false, _) if pane.is_starting() => "正在启用命令块…",
                            (false, true) => "经典模式，远端要用 bash 或 zsh 才能分命令块",
                            _ => "经典模式",
                        },
                    ))
                    .children(
                        self.render_send_btn(cx)
                            .map(|btn| only_with(has_focus, btn)),
                    )
                    .child(only_with(
                        has_focus,
                        ui::row_action(
                            theme,
                            "warpify-btn",
                            "切换成命令块",
                            cx.listener(|this, _, _, cx| {
                                if let Some(t) = this.active_tab() {
                                    t.session.set_force_classic(false);
                                    if !t.session.is_hooked() {
                                        this.request_blocks(cx);
                                    }
                                }
                                cx.notify();
                            }),
                        ),
                    )),
            )
            .child(self.render_output(pane, screen.into_any_element(), 0.0))
    }
}

/// The `lines` of an output that are drawn. Their text can be selected with the mouse.
#[allow(clippy::too_many_arguments)]
fn render_selectable_gpu_grid(
    text: Selectable,
    lines: Arc<Vec<TermLine>>,
    theme: Theme,
    font_family: String,
    font_size: f32,
    cell_w: f32,
    line_h: f32,
    cursor: Option<GridCursor>,
    search_highlights: Vec<(usize, usize, usize, bool)>,
    cx: &mut Context<WorkspaceView>,
) -> impl IntoElement + use<> {
    let bounds_slot = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let (down_bounds, move_bounds) = (Rc::clone(&bounds_slot), Rc::clone(&bounds_slot));
    let (pressed_lines, dragged_lines) = (Arc::clone(&lines), Arc::clone(&lines));
    let max_row = lines.len().saturating_sub(1);

    let hit_cell = move |pos: gpui::Point<Pixels>, b: Bounds<Pixels>| -> Place {
        let rel_x = (f32::from(pos.x) - f32::from(b.origin.x)).max(0.0);
        let rel_y = (f32::from(pos.y) - f32::from(b.origin.y)).max(0.0);
        let row = ((rel_y / line_h).floor() as usize).min(max_row);
        let col = (rel_x / cell_w).floor() as usize;
        (row, col)
    };

    div()
        .relative()
        .flex_shrink_0()
        .w_full()
        .cursor_text()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                let (row, col) = hit_cell(ev.position, down_bounds.get());
                let is_windows = this.active_tab().is_some_and(|tab| {
                    !tab.session.is_ssh() && is_windows_path(&tab.session.cwd())
                });
                if ev.modifiers.secondary(cx)
                    && let Some(line) = pressed_lines.get(row)
                    && let Some(link) = crate::links::detect_link_at_cell(line, col, is_windows)
                {
                    cx.stop_propagation();
                    this.open_detected_link(link, cx);
                    return;
                }
                this.press_output(text, &pressed_lines, (row, col), ev, cx);
            }),
        )
        .child(
            TerminalGridElement::new(
                lines,
                theme,
                font_family,
                font_size,
                line_h,
                cursor,
                text.selection,
                Some(bounds_slot),
            )
            .with_cell_width(cell_w)
            .with_search_highlights(search_highlights),
        )
        .when(text.is_held, |el| {
            el.child(follow_mouse(cx, move |this, ev, seen, cx| {
                // What is out of sight is not selected.
                let mut mouse = ev.position;
                mouse.y = mouse.y.min(seen.bottom() - px(1.0)).max(seen.top());
                let at = hit_cell(mouse, move_bounds.get());
                this.drag_output(text, &dragged_lines, at, ev, cx);
            }))
        })
}

/// A button that is only of use where the focus is. Without it there is just the room for it.
fn only_with(has_focus: bool, btn: Stateful<Div>) -> Stateful<Div> {
    btn.when(!has_focus, |btn| btn.invisible())
}

/// What a line of the input is drawn in, and where in the text each piece begins.
type DrawnPieces = Rc<RefCell<Vec<(usize, TextLayout)>>>;

/// The place in the text of the input that is at `x`, in the line that ends at `line_end`.
fn pointed_in(pieces: &DrawnPieces, line_end: usize, x: Pixels) -> Pointed {
    let pieces = pieces.borrow();
    let piece = pieces.iter().find(|(_, it)| x < it.bounds().right());
    let at = piece.and_then(|(start, it)| {
        let line = it.line_layouts().into_iter().next()?;
        let at = pointed_at(&line.unwrapped_layout, &it.text(), x - it.bounds().left());
        Some(Pointed {
            gap: start + at.gap,
            on: start + at.on,
        })
    });
    at.unwrap_or(Pointed {
        gap: line_end,
        on: line_end,
    })
}

#[allow(clippy::too_many_arguments)]
fn render_caret_with_ime(
    theme: Theme,
    caret: Div,
    marked_text: Option<String>,
    ime_anchor: Option<ImeAnchorElement>,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .when_some(marked_text, |el, marked| {
            el.child(
                div()
                    .whitespace_nowrap()
                    .pb(px(2.0))
                    .border_b_2()
                    .border_color(theme.accent_warp)
                    .bg(theme.selection_bg)
                    .text_color(theme.text_command)
                    .child(marked),
            )
        })
        .child(caret)
        .children(ime_anchor)
}

fn render_caret(color: Hsla, vim_normal: bool, style: CursorStyleSetting, font_size: f32) -> Div {
    let h_px = (font_size + 3.5).round();
    if vim_normal || style == CursorStyleSetting::Block {
        div()
            .w(px((font_size * 0.56).round()))
            .h(px(h_px))
            .mb(px(3.0))
            .rounded(px(1.5))
            .bg(color)
            .flex_shrink_0()
    } else if style == CursorStyleSetting::Underline {
        div()
            .w(px((font_size * 0.56).round()))
            .h(px(2.0))
            .mt(px((h_px - 5.0).max(2.0)))
            .rounded(px(1.0))
            .bg(color)
            .flex_shrink_0()
    } else {
        div()
            .w(px(CARET_W))
            .h(px(h_px))
            .mb(px(3.0))
            // The text after it stays where it is, wherever the caret goes.
            .mx(px(-CARET_W / 2.0))
            .rounded(px(1.0))
            .bg(color)
            .flex_shrink_0()
    }
}

/// A part of a command in one colour.
#[derive(Debug, PartialEq)]
struct CommandPart {
    range: Range<usize>,
    kind: TokenKind,
    /// It is what is being looked for, and whether it is the match that is looked at.
    is_match: Option<bool>,
}

/// The lines of `cmd` in parts of one colour. `matches` are what was found in it, see
/// [`TerminalPane::block_command_highlights`], and `escape` is what [`highlight_shell`] goes by.
fn command_lines(
    cmd: &str,
    escape: char,
    matches: &[(usize, usize, bool)],
) -> Vec<Vec<CommandPart>> {
    let mut lines = vec![Vec::new()];
    for span in highlight_shell(cmd, escape) {
        let mut at = span.range.start;
        while at < span.range.end {
            if cmd[at..].starts_with('\n') {
                lines.push(Vec::new());
                at += 1;
                continue;
            }
            let line_end = cmd[at..span.range.end].find('\n').map(|len| at + len);
            let end = matches
                .iter()
                .flat_map(|(from, to, _)| [*from, *to])
                .chain(line_end)
                .filter(|edge| *edge > at && cmd.is_char_boundary(*edge))
                .fold(span.range.end, usize::min);
            let is_match = matches
                .iter()
                .find(|(from, to, _)| (*from..*to).contains(&at))
                .map(|(_, _, is_current)| *is_current);
            if let Some(line) = lines.last_mut() {
                line.push(CommandPart {
                    range: at..end,
                    kind: span.kind,
                    is_match,
                });
            }
            at = end;
        }
    }
    lines
}

/// The first `limit` lines of `cmd` that have something in them, and whether there are more.
fn first_lines(
    cmd: &str,
    escape: char,
    matches: &[(usize, usize, bool)],
    limit: usize,
) -> (Vec<Vec<CommandPart>>, bool) {
    let mut lines = command_lines(cmd, escape, matches);
    if lines.len() <= limit {
        return (lines, false);
    }
    lines.retain(|line| {
        line.iter()
            .any(|part| !cmd[part.range.clone()].trim().is_empty())
    });
    let goes_on = lines.len() > limit;
    lines.truncate(limit);
    (lines, goes_on)
}

/// A command as it was typed, line by line, but no more than `limit` of them. What is being looked
/// for in it is set off.
fn render_command_text(
    cmd: &str,
    escape: char,
    matches: &[(usize, usize, bool)],
    limit: usize,
    theme: Theme,
) -> impl IntoElement + use<> {
    let found: Hsla = match theme.is_light() {
        true => rgba(0xf5b80066).into(),
        false => rgba(0xf5c54252).into(),
    };
    let part = |part: CommandPart| {
        let color = match part.kind {
            TokenKind::Command | TokenKind::Plain => theme.text_command,
            other => theme.syntax_color(other),
        };
        div()
            .whitespace_nowrap()
            .text_color(color)
            .map(|el| match part.is_match {
                Some(true) => el
                    .rounded(px(2.5))
                    .bg(rgb(0xff9f1c))
                    .text_color(rgb(0x111318)),
                Some(false) => el.rounded(px(2.5)).bg(found),
                None => el,
            })
            .child(cmd[part.range].to_string())
    };
    let (lines, goes_on) = first_lines(cmd, escape, matches, limit);
    let last = lines.len().saturating_sub(1);
    let lines = lines.into_iter().enumerate().map(|(i, parts)| {
        let is_empty = parts.is_empty();
        div()
            .flex()
            .flex_wrap()
            .children(parts.into_iter().map(part))
            .when(is_empty, |line| line.child(" "))
            .when(goes_on && i == last, |line| line.child(" …"))
    });
    div().flex().flex_col().children(lines)
}

/// Who ran a command on a host, and which one that was.
fn login_of(block: &Block) -> String {
    match block.user.as_str() {
        "" => block.host.clone(),
        user => format!("{user}@{}", block.host),
    }
}

/// The same for as long as nothing has been said about it, or when it is another one than `before`.
fn host_if_changed(block: &Block, before: Option<&Block>) -> Option<String> {
    let login = |block: &Block| block.is_remote.then(|| login_of(block));
    let (now, before) = (login(block), before.map(login));
    match before {
        None => now,
        Some(before) if before == now => None,
        Some(_) => Some(now.unwrap_or_else(|| "本机".to_string())),
    }
}

/// Rows of text in one of `stacked` panes, one on top of the other, that have `h` together without
/// the input of one of them. `above` is what stands above the text in this one.
///
/// It is what is left above the input, or less if a program that has the screen to itself could not
/// show its last line otherwise.
fn rows_in(h: f32, stacked: usize, above: f32, line_h: f32) -> usize {
    let count = stacked as f32;
    let whole = (h + ONE_LINE_DOCK_H - (count - 1.0) * DIVIDER_W) / count;
    let room = (h / count).min(whole - above - 2.0 * SCREEN_PADDING);
    ((room / line_h).floor() as usize).clamp(FEWEST_ROWS, 120)
}

/// A line above the terminal that says something about the session.
fn pane_strip(theme: Theme, is_bad: bool) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py_1p5()
        .border_b_1()
        .text_size(px(12.0))
        .map(|el| match is_bad {
            true => el
                .bg(theme.err_chip_bg)
                .border_color(theme.accent_red)
                .text_color(theme.accent_red),
            false => el
                .bg(theme.sidebar_bg)
                .border_color(theme.border_subtle)
                .text_color(theme.text_secondary),
        })
}

fn format_warp_duration(ms: u64) -> String {
    if ms < 10_000 {
        format!("{:.3}s", ms as f64 / 1000.0)
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m{}s", secs / 60, secs % 60)
    }
}

/// `path` with `~` for the home directory on this computer.
pub(crate) fn shorten_path(path: &str) -> String {
    let home = dirs::home_dir().unwrap_or_default();
    short_path(path, &home.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_line_of_a_program_is_not_cut_off() {
        let line_h = 24.0;
        // What stands above a single window fits where the input is left out.
        assert_eq!(rows_in(696.0, 1, 0.0, line_h), 29);
        assert_eq!(rows_in(696.0, 1, PRODUCTION_H, line_h), 29);
        assert_eq!(rows_in(696.0, 1, PANE_TITLE_H + PRODUCTION_H, line_h), 29);
        // Panes on top of each other have less to spare.
        assert_eq!(rows_in(696.0, 2, PANE_TITLE_H, line_h), 14);
        assert_eq!(rows_in(696.0, 2, PANE_TITLE_H + PRODUCTION_H, line_h), 12);

        for stacked in 1..=3 {
            for h in 500..1200 {
                for above in [0.0, PRODUCTION_H, NOTICE_H, PRODUCTION_H + NOTICE_H] {
                    let title_h = if stacked > 1 { PANE_TITLE_H } else { 0.0 };
                    let (h, above) = (h as f32, title_h + above);
                    let rows = rows_in(h, stacked, above, line_h);
                    let dividers = (stacked - 1) as f32 * DIVIDER_W;
                    let pane_h = (h + ONE_LINE_DOCK_H - dividers) / stacked as f32;
                    let used = above + rows as f32 * line_h + 2.0 * SCREEN_PADDING;
                    let fits = used <= pane_h || rows == FEWEST_ROWS;
                    assert!(fits, "{stacked} panes in {h}, {above} above");
                }
            }
        }
    }

    #[test]
    fn a_host_is_named_where_it_changes() {
        let block = |host: &str| {
            let (is_remote, host, user) = (!host.is_empty(), host.to_string(), "root".to_string());
            let (id, folder) = (term_core::BlockId(1), "/".to_string());
            Block::new(id, "ls".into(), folder, user, host, None, is_remote, 80, 24)
        };
        let (own, web, db) = (block(""), block("web"), block("db"));
        assert_eq!(host_if_changed(&web, None).as_deref(), Some("root@web"));
        assert_eq!(host_if_changed(&own, None), None);
        assert_eq!(host_if_changed(&web, Some(&web)), None);
        assert_eq!(host_if_changed(&db, Some(&web)).as_deref(), Some("root@db"));
        assert_eq!(host_if_changed(&own, Some(&web)).as_deref(), Some("本机"));
    }

    fn texts<'a>(cmd: &'a str, lines: &[Vec<CommandPart>]) -> Vec<Vec<&'a str>> {
        let text = |part: &CommandPart| &cmd[part.range.clone()];
        lines
            .iter()
            .map(|line| line.iter().map(text).collect())
            .collect()
    }

    #[test]
    fn a_command_of_several_lines_is_taken_apart_without_losing_any_of_it() {
        for cmd in [
            "",
            "ls",
            "echo \"一 二\" | grep 二\n",
            "for f in *.rs; do\n\n  wc -l \"$f\"\ndone",
            "cat <<'EOF'\n第一行\n\nEOF\n",
        ] {
            let lines = command_lines(cmd, '\\', &[]);
            let joined = texts(cmd, &lines).into_iter().map(|line| line.concat());
            assert_eq!(joined.collect::<Vec<_>>().join("\n"), cmd);
        }
    }

    #[test]
    fn what_is_looked_for_is_set_off_within_a_command() {
        let cmd = "grep 错误 log\ngrep x";
        let matches = [(5, 11, false), (16, 20, true)];
        let lines = command_lines(cmd, '\\', &matches);
        let found = lines
            .iter()
            .flatten()
            .filter_map(|part| Some((&cmd[part.range.clone()], part.is_match?)));
        assert_eq!(found.collect::<Vec<_>>(), [("错误", false), ("grep", true)]);
        // A match that ends within a character must not take the program down.
        let lines = command_lines(cmd, '\\', &[(5, 6, false)]);
        assert_eq!(texts(cmd, &lines).concat().concat(), cmd.replace('\n', ""));
    }

    #[test]
    fn the_beginning_of_a_command_has_no_empty_lines() {
        let cmd = "cat <<EOF\n\none\n  \ntwo\nEOF";
        let (lines, goes_on) = first_lines(cmd, '\\', &[], 3);
        assert!(goes_on);
        let shown = texts(cmd, &lines).into_iter().map(|line| line.concat());
        assert_eq!(shown.collect::<Vec<_>>(), ["cat <<EOF", "one", "two"]);

        let (lines, goes_on) = first_lines("a\n\nb", '\\', &[], 3);
        assert_eq!((lines.len(), goes_on), (3, false));
        let (lines, goes_on) = first_lines("a\n\n\nb", '\\', &[], 3);
        assert_eq!((lines.len(), goes_on), (2, false), "all of it is there");
    }
}
