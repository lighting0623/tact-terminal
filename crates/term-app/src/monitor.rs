//! How the connected host is doing, and where in the window that is shown: a small picture of it in
//! one of five places, and all of it after a click, or for good at the right edge.

use gpui::{
    AnyElement, Context, Div, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels,
    Point, Stateful, div, prelude::*, px,
};
use term_core::ViewportMode;

use crate::modals::WorkspacePage;
use crate::render_blocks::PANE_TITLE_H;
use crate::render_panels::TABBAR_H;
use crate::settings::MonitorPlace;
use crate::side_panels::{MONITOR_PANEL_W, SidePanel};
use crate::tab::{SplitLayout, TerminalPane, TerminalTab};
use crate::ui;
use crate::views::{MonitorData, PictureShape};
use crate::workspace::WorkspaceView;

/// The small picture where it lies on the terminal.
const CARD_W: f32 = 276.0;
const CARD_H: f32 = 112.0;
/// And where it is a strip above it.
pub const STRIP_H: f32 = 33.0;
/// Around the small picture in the sidebar.
const SIDEBAR_PADDING: f32 = 10.0;
/// Between what lies on the terminal and its edges.
const MARGIN: f32 = 13.0;
const DETAILS_W: f32 = 384.0;
/// What is above the hosts in the sidebar stays in view, and so does the search box above the windows.
const HOSTS_HEADER_H: f32 = 107.0;
const WINDOWS_HEADER_H: f32 = 48.0;
/// The pointer has to go this far before a click becomes a drag.
const DRAG_FROM: f32 = 6.0;

/// The small picture under the pointer that has pressed it.
#[derive(Clone, Copy, Debug)]
pub struct PictureDrag {
    from: Point<Pixels>,
    at: Point<Pixels>,
    is_moving: bool,
    /// The click has just folded what it would unfold.
    has_folded: bool,
}

/// Left, top, width and height in the window.
type Area = (f32, f32, f32, f32);

impl WorkspaceView {
    fn has_host_in_front(&self) -> bool {
        self.page == WorkspacePage::Terminal
            && self.active_tab().is_some_and(|tab| tab.has_remote_host())
    }

    /// Where the small picture is to be seen now.
    pub fn picture_place(&self) -> Option<MonitorPlace> {
        let panels = self.panel_layout();
        let is_wanted = self.settings.show_ssh_telemetry && !panels.monitor;
        if !is_wanted || !self.has_host_in_front() {
            return None;
        }
        let place = match self.settings.monitor_place {
            MonitorPlace::Sidebar if !panels.left => MonitorPlace::TopRight,
            place => place,
        };
        let tab = self.active_tab()?;
        if tab.session.is_recorded() {
            // It takes figures all the time, whether anybody looks at it or not.
            return None;
        }
        let is_in_the_way = pane_below(place, tab).is_some_and(|pane| {
            let is_asked =
                place == MonitorPlace::BottomRight && self.question_for(pane.id).is_some();
            is_asked || pane.session.viewport_mode() == ViewportMode::AltScreen
        });
        (!is_in_the_way).then_some(place)
    }

    /// Height of the line above each pane of a split window.
    fn pane_title_h(&self) -> f32 {
        match self.active_tab().is_some_and(|tab| tab.is_split()) {
            true => PANE_TITLE_H,
            false => 0.0,
        }
    }

    /// How far the picture reaches into the terminal from above and from below, on the right, when
    /// it floats there.
    pub(crate) fn picture_reach(&self) -> (f32, f32) {
        let reach = 2.0 * MARGIN + CARD_H;
        match self.picture_place() {
            Some(MonitorPlace::TopRight) => (reach, 0.0),
            Some(MonitorPlace::BottomRight) => (0.0, reach),
            _ => (0.0, 0.0),
        }
    }

    fn details_shown(&self) -> bool {
        self.panel_layout().monitor || self.monitor_open && self.has_host_in_front()
    }

    /// Whether the host in front has to be measured, and if so, whether down to its processes.
    pub fn samples_wanted(&self) -> Option<bool> {
        let details = self.details_shown();
        (details || self.picture_place().is_some()).then_some(details)
    }

    /// Unfold all there is to say, or fold it again.
    pub fn toggle_monitor(&mut self, cx: &mut Context<Self>) {
        if self.panel_layout().monitor {
            self.fold_monitor(cx);
        } else if self.has_host_in_front() {
            self.monitor_open = !self.monitor_open;
            self.trigger_telemetry_poll();
            cx.notify();
        } else {
            self.show_toast("连接 SSH 之后才有监控", cx);
        }
    }

    /// Measure the host in front from now on, although it keeps a record of it.
    pub fn measure_anyway(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut() {
            tab.measures_anyway = true;
        }
        self.trigger_telemetry_poll();
        cx.notify();
    }

    pub fn fold_monitor(&mut self, cx: &mut Context<Self>) {
        self.monitor_open = false;
        if self.panel_layout().monitor {
            self.toggle_side_panel(SidePanel::Monitor, cx);
        }
        cx.notify();
    }

    /// Fix it to the right edge of the window, or let it fold up again.
    pub fn toggle_monitor_dock(&mut self, cx: &mut Context<Self>) {
        self.toggle_side_panel(SidePanel::Monitor, cx);
        self.monitor_open = !self.panel_layout().monitor;
    }

    // ---------------------------------------------------------------------------------------------
    // Dragging
    // ---------------------------------------------------------------------------------------------

    pub fn press_monitor_picture(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.picture_drag = Some(PictureDrag {
            from: at,
            at,
            is_moving: false,
            has_folded: self.dismissed_by_click.take() == Some(at),
        });
        cx.notify();
    }

    fn drag_monitor_picture(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(drag) = &mut self.picture_drag {
            drag.at = at;
            drag.is_moving |= (at - drag.from).magnitude() as f32 > DRAG_FROM;
            cx.notify();
        }
    }

    pub fn release_monitor_picture(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.picture_drag.take() else {
            return;
        };
        if drag.is_moving {
            self.monitor_open = false;
            self.settings.monitor_place = self.place_near(drag.at);
            self.settings.save();
        } else if !drag.has_folded {
            self.toggle_monitor(cx);
        }
        cx.notify();
    }

    /// The terminal in the window.
    fn terminal_area(&self) -> Area {
        let left = self.left_w();
        let sftp_w = if self.panel_layout().sftp {
            self.sftp_panel_w()
        } else {
            0.0
        };
        let width = (self.window_w - left - sftp_w).max(1.0);
        (left, TABBAR_H, width, (self.window_h - TABBAR_H).max(1.0))
    }

    /// The place that is meant with the pointer at `at`.
    fn place_near(&self, at: Point<Pixels>) -> MonitorPlace {
        let (left, top, width, height) = self.terminal_area();
        let half = height / 2.0;
        let mut zones = vec![
            (MonitorPlace::Top, (left, top, width * 0.6, 88.0)),
            (
                MonitorPlace::TopRight,
                (left + width * 0.6, top, width * 0.4, half),
            ),
            (
                MonitorPlace::BottomRight,
                (left + width * 0.4, top + half, width * 0.6, half),
            ),
            (
                MonitorPlace::TabBar,
                (self.window_w * 0.5, 0.0, self.window_w * 0.5, TABBAR_H),
            ),
        ];
        if left > 0.0 {
            zones.push((MonitorPlace::Sidebar, (0.0, top + half, left, half)));
        }
        nearest(&zones, (f32::from(at.x), f32::from(at.y)))
    }

    /// Where the picture will stand there.
    fn area_of(&self, place: MonitorPlace) -> Area {
        let (left, top, width, height) = self.terminal_area();
        let card_left = left + width - MARGIN - CARD_W;
        match place {
            MonitorPlace::Sidebar => (
                SIDEBAR_PADDING,
                self.window_h - SIDEBAR_PADDING - CARD_H,
                self.left_panel_w() - 2.0 * SIDEBAR_PADDING,
                CARD_H,
            ),
            MonitorPlace::TopRight => {
                let top = top + self.pane_title_h() + MARGIN;
                (card_left, top, CARD_W, CARD_H)
            }
            MonitorPlace::BottomRight => (
                card_left,
                top + height - self.below_terminal() - MARGIN - CARD_H,
                CARD_W,
                CARD_H,
            ),
            MonitorPlace::Top => (left, top, width, STRIP_H),
            MonitorPlace::TabBar => {
                let right = if self.windows_at_side() { 105.0 } else { 140.0 };
                (self.window_w - right - 190.0, 7.0, 190.0, 28.0)
            }
        }
    }

    /// Catches the pointer everywhere in the window while something is dragged, and shows where it
    /// will go.
    pub fn render_drag_layer(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let theme = self.theme;
        let layer = || div().id("drag-layer").absolute().inset_0().occlude();
        if let Some(edge) = self.dragging_edge {
            let release = |this: &mut Self, cx: &mut Context<Self>| {
                this.dragging_edge = None;
                this.settings.save();
                cx.notify();
            };
            return Some(
                layer()
                    .cursor_col_resize()
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                        if ev.pressed_button != Some(MouseButton::Left) {
                            return release(this, cx);
                        }
                        this.drag_edge(edge, f32::from(ev.position.x).round());
                        cx.notify();
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| release(this, cx)),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| release(this, cx)),
                    ),
            );
        }
        let drag = self.picture_drag?;
        let target = drag.is_moving.then(|| {
            let place = self.place_near(drag.at);
            let (left, top, width, height) = self.area_of(place);
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(width))
                .h(px(height))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.0))
                .border_2()
                .border_dashed()
                .border_color(theme.accent_warp)
                .bg(theme.chosen_bg)
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.chosen_text)
                .child(place.label())
        });
        Some(
            layer()
                .cursor_pointer()
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                    match ev.pressed_button {
                        Some(MouseButton::Left) => this.drag_monitor_picture(ev.position, cx),
                        _ => this.release_monitor_picture(cx),
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.release_monitor_picture(cx)),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.release_monitor_picture(cx)),
                )
                .children(target),
        )
    }

    // ---------------------------------------------------------------------------------------------
    // On screen
    // ---------------------------------------------------------------------------------------------

    pub(crate) fn monitor_data_of(pane: &TerminalPane) -> MonitorData {
        MonitorData {
            host: pane.session.title_label().into(),
            is_production: pane.is_production,
            access: pane.access(),
            is_lost: pane.disconnected_msg.is_some(),
            metrics: pane.remote_metrics.clone(),
            samples: pane.samples.iter().copied().collect(),
        }
    }

    /// Hand the views of the monitor what they need for the next frame.
    /// Skips cloning `RemoteMetrics` & mutating child entities when nothing monitor-related changed.
    pub(crate) fn sync_monitor(&mut self, cx: &mut Context<Self>) {
        if !self.has_host_in_front() {
            self.monitor_open = false;
            self.monitor_sync_sig = None;
            return;
        }
        let Some((tab_id, metrics_rev)) = self.active_tab().map(|tab| (tab.id, tab.metrics_rev))
        else {
            return;
        };
        let theme = self.theme;
        let place = self.picture_place();
        let is_dragged = self.picture_drag.is_some_and(|drag| drag.is_moving);
        let is_docked = self.panel_layout().monitor;
        let in_sidebar = !is_docked && place == Some(MonitorPlace::Sidebar);
        let width = match (is_docked, in_sidebar) {
            (true, _) => MONITOR_PANEL_W,
            (_, true) => self.left_panel_w() - 2.0 * SIDEBAR_PADDING,
            _ => DETAILS_W,
        };
        let place_code: u8 = match place {
            None => 0,
            Some(MonitorPlace::Sidebar) => 1,
            Some(MonitorPlace::TopRight) => 2,
            Some(MonitorPlace::BottomRight) => 3,
            Some(MonitorPlace::Top) => 4,
            Some(MonitorPlace::TabBar) => 5,
        };
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.settings.font_family.hash(&mut h);
        self.settings.monitor_figures.len().hash(&mut h);
        for f in &self.settings.monitor_figures {
            std::mem::discriminant(f).hash(&mut h);
        }
        for s in &self.settings.monitor_order {
            std::mem::discriminant(s).hash(&mut h);
        }
        theme.app_bg_solid.h.to_bits().hash(&mut h);
        theme.app_bg_solid.l.to_bits().hash(&mut h);
        theme.accent_warp.h.to_bits().hash(&mut h);
        let style_hash = h.finish() ^ (metrics_rev.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let sig = (
            tab_id,
            style_hash,
            theme.is_light,
            place_code,
            self.monitor_open,
            is_dragged || is_docked,
            width.to_bits(),
        );
        if self.monitor_sync_sig == Some(sig) {
            return;
        }
        self.monitor_sync_sig = Some(sig);

        let Some(data) = self.active_tab().map(|tab| Self::monitor_data_of(tab)) else {
            return;
        };
        let font = gpui::SharedString::from(self.settings.font_family.clone());
        let figures = self.settings.monitor_figures.clone();
        let shape = match place {
            Some(MonitorPlace::Top) => PictureShape::Strip,
            Some(MonitorPlace::TabBar) => PictureShape::Pill {
                is_open: self.monitor_open,
            },
            _ => PictureShape::Card {
                opens_up: place != Some(MonitorPlace::TopRight),
            },
        };
        self.monitor_picture.update(cx, |view, _| {
            view.theme = theme;
            view.font = font.clone();
            view.data = data.clone();
            view.figures = figures;
            view.shape = shape;
            view.is_dragged = is_dragged;
        });
        let order = self.settings.monitor_order.clone();
        self.monitor_view.update(cx, |view, _| {
            view.theme = theme;
            view.font = font;
            view.order = order;
            view.width = width;
            view.is_docked = is_docked;
            view.folds_down = in_sidebar || place == Some(MonitorPlace::BottomRight);
            view.show(data);
        });
    }

    /// New figures for the host in front. Only the views of the monitor are drawn anew.
    pub(crate) fn update_monitor(&mut self, data: MonitorData, cx: &mut Context<Self>) {
        if self.details_shown() {
            let data = data.clone();
            self.monitor_view.update(cx, |view, cx| {
                view.show(data);
                cx.notify();
            });
        }
        if self.picture_place().is_some() {
            self.monitor_picture.update(cx, |view, cx| {
                view.data = data;
                cx.notify();
            });
        }
    }

    /// The small picture below the list at the left edge.
    pub(crate) fn picture_in_sidebar(&self) -> Option<AnyElement> {
        (self.picture_place() == Some(MonitorPlace::Sidebar))
            .then(|| self.monitor_picture.clone().into_any_element())
    }

    /// The details on top of the list at the left edge, rising from the small picture.
    pub(crate) fn render_monitor_sheet(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let is_open = self.monitor_open && self.picture_place() == Some(MonitorPlace::Sidebar);
        is_open.then(|| {
            let header_h = match self.lists_windows() {
                true => WINDOWS_HEADER_H,
                false => HOSTS_HEADER_H,
            };
            let height = self.window_h - TABBAR_H - header_h - SIDEBAR_PADDING;
            self.details_box(height, cx)
                .left(px(SIDEBAR_PADDING))
                .right(px(SIDEBAR_PADDING))
                .bottom(px(SIDEBAR_PADDING))
        })
    }

    /// The small picture, if it lies on the output of this pane. At the bottom it keeps `below` clear.
    pub(crate) fn render_picture_on(&self, pane: &TerminalPane, below: f32) -> Option<Div> {
        let place = self.picture_place()?;
        let is_open = self.monitor_open && !self.panel_layout().monitor;
        let is_here = pane_below(place, self.active_tab()?).is_some_and(|it| it.id == pane.id);
        (is_here && !is_open).then(|| {
            div()
                .absolute()
                .right(px(MARGIN))
                .w(px(CARD_W))
                .map(|el| match place {
                    MonitorPlace::BottomRight => el.bottom(px(MARGIN + below)),
                    _ => el.top(px(MARGIN)),
                })
                .occlude()
                .child(self.monitor_picture.clone())
        })
    }

    /// The details on top of the terminal, where the small picture was.
    pub(crate) fn render_monitor_on_terminal(&self, cx: &mut Context<Self>) -> Option<Div> {
        let place = self.picture_place()?;
        let below = MARGIN + self.below_terminal() - self.send_bar_h();
        let (top, bottom) = match place {
            MonitorPlace::Top => (MARGIN - 4.0, MARGIN),
            MonitorPlace::TopRight => (self.pane_title_h() + MARGIN, MARGIN),
            MonitorPlace::BottomRight => (MARGIN, below),
            _ => return None,
        };
        (self.monitor_open && !self.panel_layout().monitor).then(|| {
            div()
                .absolute()
                .right(px(MARGIN))
                .top(px(top))
                .bottom(px(bottom))
                .w(px(DETAILS_W))
                .child(
                    self.details_box(0.0, cx)
                        .max_h_full()
                        .w_full()
                        .map(|el| match place {
                            MonitorPlace::BottomRight => el.bottom_0(),
                            _ => el.top_0(),
                        }),
                )
        })
    }

    /// The details below their button in the title bar, which they come from when there is no picture
    /// on the terminal or in the sidebar.
    pub(crate) fn render_monitor_below_tabs(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let place = self.picture_place();
        let is_here = matches!(place, None | Some(MonitorPlace::TabBar));
        let is_open = self.monitor_open && !self.panel_layout().monitor;
        (is_open && is_here && self.has_host_in_front()).then(|| {
            self.details_box(self.window_h - TABBAR_H - 20.0, cx)
                .top(px(8.0))
                .right(px(if self.windows_at_side() { 60.0 } else { 96.0 }))
                .w(px(DETAILS_W))
        })
    }

    /// Around the details where they do not stand at the edge of the window.
    fn details_box(&self, max_h: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = self.theme;
        div()
            .id("monitor-details")
            .absolute()
            .flex()
            .flex_col()
            .max_h(px(max_h.max(160.0)))
            .overflow_hidden()
            .rounded(ui::POPOVER_RADIUS)
            .bg(theme.popup_bg)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.popover_shadows())
            .occlude()
            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                // The picture under the pointer must not unfold it again.
                this.dismissed_by_click = Some(ev.position);
                this.monitor_open = false;
                cx.notify();
            }))
            .child(self.monitor_view.clone())
    }
}

/// The pane that the picture lies on. That does not depend on which one has the focus, so that it
/// stays where it is when another one is clicked.
fn pane_below(place: MonitorPlace, tab: &TerminalTab) -> Option<&TerminalPane> {
    match place {
        MonitorPlace::TopRight if tab.split_layout == SplitLayout::Vertical => tab.panes.first(),
        MonitorPlace::TopRight | MonitorPlace::BottomRight => tab.panes.last(),
        MonitorPlace::Top | MonitorPlace::TabBar | MonitorPlace::Sidebar => None,
    }
}

/// Which of the `zones` the point lies in or comes closest to.
fn nearest(zones: &[(MonitorPlace, Area)], (x, y): (f32, f32)) -> MonitorPlace {
    let distance = |&(left, top, width, height): &Area| {
        let across = (left - x).max(x - left - width).max(0.0);
        let down = (top - y).max(y - top - height).max(0.0);
        across.hypot(down)
    };
    let closest = zones
        .iter()
        .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)));
    closest.map_or(MonitorPlace::default(), |&(place, _)| place)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_goes_where_the_pointer_is_or_next_to_it() {
        let zones = [
            (MonitorPlace::TabBar, (700.0, 0.0, 700.0, 42.0)),
            (MonitorPlace::TopRight, (900.0, 42.0, 500.0, 400.0)),
            (MonitorPlace::BottomRight, (700.0, 442.0, 700.0, 400.0)),
            (MonitorPlace::Sidebar, (0.0, 442.0, 300.0, 400.0)),
        ];
        assert_eq!(nearest(&zones, (1300.0, 100.0)), MonitorPlace::TopRight);
        assert_eq!(nearest(&zones, (1300.0, 20.0)), MonitorPlace::TabBar);
        assert_eq!(nearest(&zones, (150.0, 800.0)), MonitorPlace::Sidebar);
        // In between.
        assert_eq!(nearest(&zones, (360.0, 700.0)), MonitorPlace::Sidebar);
        assert_eq!(nearest(&zones, (660.0, 700.0)), MonitorPlace::BottomRight);
        // The pointer has left the window.
        assert_eq!(nearest(&zones, (2000.0, 1000.0)), MonitorPlace::BottomRight);
    }
}
