//! The small picture of how the connected host is doing. A click unfolds the rest, and it can be
//! dragged to another place.

use std::time::Duration;

use gpui::{
    Context, Div, FontWeight, Hsla, IntoElement, MouseButton, MouseDownEvent, Render, SharedString,
    Stateful, WeakEntity, Window, div, prelude::*, px,
};
use term_ssh::{RemoteMetrics, format_rate_bps};

use super::monitor_data::{
    MonitorData, UNKNOWN, cpu_color, disk_color, figure, memory_color, percent,
};
use super::plot::plot;
use crate::icons::{Icons, icon, make_tooltip};
use crate::settings::MonitorFigure;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

/// How much of the past fits into it at most.
const SPAN: Duration = Duration::from_secs(120);

/// What it looks like, which depends on where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureShape {
    /// In the sidebar, or on a corner of the terminal. The rest unfolds above it or below.
    Card { opens_up: bool },
    /// Above the terminal, as wide as that.
    Strip,
    /// Among the buttons of the tab bar.
    Pill { is_open: bool },
}

pub struct MonitorPicture {
    parent: WeakEntity<WorkspaceView>,
    pub theme: Theme,
    pub font: SharedString,
    pub data: MonitorData,
    pub figures: Vec<MonitorFigure>,
    pub shape: PictureShape,
    pub is_dragged: bool,
}

impl MonitorPicture {
    pub fn new(parent: WeakEntity<WorkspaceView>, theme: Theme) -> Self {
        Self {
            parent,
            theme,
            font: SharedString::default(),
            data: MonitorData::default(),
            figures: Vec::new(),
            shape: PictureShape::Card { opens_up: true },
            is_dragged: false,
        }
    }

    fn shows(&self, figure: MonitorFigure) -> bool {
        self.figures.contains(&figure)
    }

    /// The line of the CPU, which is the only one that says more than its last value.
    fn cpu_line(&self, color: Hsla) -> impl IntoElement + use<> {
        let span = self.data.span(SPAN);
        let (places, gap) = self.data.places(span, 100.0, |sample| sample.cpu);
        plot(places, gap, color, 1.5)
    }

    fn traffic(m: &RemoteMetrics) -> [String; 2] {
        [
            format!("↓ {}", format_rate_bps(m.net_rx_bps)),
            format!("↑ {}", format_rate_bps(m.net_tx_bps)),
        ]
    }

    fn render_card(&self, el: Stateful<Div>, opens_up: bool) -> Stateful<Div> {
        let theme = self.theme;
        let uptime = self.data.metrics.as_ref().map(|m| m.uptime_text.clone());
        let uptime = uptime.filter(|text| !text.is_empty());
        let state = match self.data.is_lost {
            true => Some("已断开".to_string()),
            false => uptime.map(|text| format!("已运行 {text}")),
        };
        let header = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(11.0))
            .line_height(px(16.0))
            .text_color(theme.text_muted)
            .child(ui::dot(6.0, self.data.state_color(theme)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_command)
                    .child(self.data.host.clone()),
            )
            .children(state.map(|text| div().flex_shrink_0().child(text)))
            .child(icon(
                match opens_up {
                    true => Icons::CHEVRON_UP,
                    false => Icons::CHEVRON_DOWN,
                },
                px(12.0),
                theme.text_muted,
            ));
        let el = el
            .flex()
            .flex_col()
            .w_full()
            .px(px(11.0))
            .pt(px(8.0))
            .pb(px(9.0))
            .rounded(px(9.0))
            .bg(theme.popup_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .shadow(theme.card_shadow())
            .hover(move |s| s.border_color(theme.accent_warp))
            .child(header);
        let Some(m) = &self.data.metrics else {
            return el.child(
                div()
                    .pt(px(6.0))
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child("正在读取…"),
            );
        };

        let cell = |label: &'static str, value: Option<f32>, color: Hsla| {
            div().flex_1().min_w_0().child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.0))
                    .text_color(theme.text_secondary)
                    .child(label)
                    .child(figure(&self.font, percent(value), color)),
            )
        };
        let note = |text: String| {
            div()
                .pt(px(3.0))
                .truncate()
                .font_family(self.font.clone())
                .text_size(px(9.5))
                .line_height(px(12.0))
                .text_color(theme.text_muted)
                .child(text)
        };
        let bar = |value: Option<f32>, color: Hsla| {
            div()
                .pt(px(5.0))
                .child(ui::meter(value.unwrap_or(0.0), 5.0, color))
        };
        let mut cells = Vec::new();
        if self.shows(MonitorFigure::Cpu) {
            let value = self.data.cpu();
            let color = cpu_color(theme, value.unwrap_or(0.0));
            cells.push(
                cell("CPU", value, color)
                    .child(div().pt(px(2.0)).h(px(24.0)).child(self.cpu_line(color))),
            );
        }
        if self.shows(MonitorFigure::Memory) {
            let value = self.data.memory();
            let color = memory_color(theme, value.unwrap_or(0.0));
            cells.push(
                cell("内存", value, color)
                    .child(bar(value, color))
                    .child(note(m.mem_human())),
            );
        }
        if self.shows(MonitorFigure::Disk) {
            let disk = self.data.fullest_disk();
            let value = disk.map(|disk| disk.used_pct as f32);
            let color = disk_color(theme, value.unwrap_or(0.0), theme.accent_warp);
            let mount = disk.map_or(UNKNOWN.to_string(), |disk| disk.mount.clone());
            cells.push(
                cell("磁盘", value, color)
                    .child(bar(value, color))
                    .child(note(mount)),
            );
        }
        let traffic = self.shows(MonitorFigure::Network).then(|| Self::traffic(m));
        let load = self
            .shows(MonitorFigure::Load)
            .then(|| format!("负载 {:.2}", m.load_1m));
        let has_footer = traffic.is_some() || load.is_some();
        let has_cells = !cells.is_empty();
        el.when(has_cells, |el| {
            el.child(div().flex().gap_3().pt(px(4.0)).children(cells))
        })
        .when(has_footer, |el| {
            el.child(
                div()
                    .flex()
                    .gap_3()
                    .mt(px(6.0))
                    .pt(px(6.0))
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .font_family(self.font.clone())
                    .text_size(px(10.5))
                    .line_height(px(14.0))
                    .text_color(theme.text_secondary)
                    .whitespace_nowrap()
                    .children(traffic.into_iter().flatten())
                    .child(div().flex_1())
                    .children(load),
            )
        })
    }

    fn render_strip(&self, el: Stateful<Div>) -> Stateful<Div> {
        let theme = self.theme;
        let line = || {
            div()
                .flex_shrink_0()
                .w(px(1.0))
                .h(px(14.0))
                .mx(px(5.0))
                .bg(theme.border_strong)
        };
        let part = |label: &'static str, value: Option<f32>, color: Hsla, picture: Div| {
            [
                line(),
                div().flex_shrink_0().child(label),
                div().flex_shrink_0().w(px(64.0)).child(picture),
                figure(&self.font, percent(value), color),
            ]
        };
        let mut parts: Vec<Div> = Vec::new();
        if let Some(m) = &self.data.metrics {
            if self.shows(MonitorFigure::Cpu) {
                let value = self.data.cpu();
                let color = cpu_color(theme, value.unwrap_or(0.0));
                let picture = div().h(px(16.0)).child(self.cpu_line(color));
                parts.extend(part("CPU", value, color, picture));
            }
            if self.shows(MonitorFigure::Memory) {
                let value = self.data.memory();
                let color = memory_color(theme, value.unwrap_or(0.0));
                let picture = ui::meter(value.unwrap_or(0.0), 4.0, color);
                parts.extend(part("内存", value, color, picture));
            }
            if self.shows(MonitorFigure::Disk) {
                let value = self.data.fullest_disk().map(|disk| disk.used_pct as f32);
                let color = disk_color(theme, value.unwrap_or(0.0), theme.accent_warp);
                let picture = ui::meter(value.unwrap_or(0.0), 4.0, color);
                parts.extend(part("磁盘", value, color, picture));
            }
            let small = |text: String| {
                div()
                    .flex_shrink_0()
                    .font_family(self.font.clone())
                    .text_size(px(11.0))
                    .child(text)
            };
            if self.shows(MonitorFigure::Network) {
                parts.push(line());
                parts.extend(Self::traffic(m).map(small));
            }
            if self.shows(MonitorFigure::Load) {
                parts.push(line());
                parts.push(small(format!("负载 {:.2}", m.load_1m)));
            }
        }
        el.flex()
            .items_center()
            .gap_2()
            .w_full()
            .h_full()
            .px(px(14.0))
            .overflow_hidden()
            .bg(theme.sidebar_bg)
            .border_b_1()
            .border_color(theme.border_subtle)
            .hover(move |s| s.bg(theme.hover_bg))
            .text_size(px(12.0))
            .text_color(theme.text_secondary)
            .child(ui::dot(6.0, self.data.state_color(theme)))
            .child(
                div()
                    .max_w(px(180.0))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_command)
                    .child(self.data.host.clone()),
            )
            .children(parts)
            .child(div().flex_1())
            .child(icon(Icons::CHEVRON_DOWN, px(12.0), theme.text_muted))
    }

    fn render_pill(&self, el: Stateful<Div>, is_open: bool) -> Stateful<Div> {
        let theme = self.theme;
        let (cpu, memory) = (self.data.cpu(), self.data.memory());
        let cpu_tone = cpu_color(theme, cpu.unwrap_or(0.0));
        let memory_tone = memory_color(theme, memory.unwrap_or(0.0));
        el.flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .h(px(28.0))
            .px(px(9.0))
            .mx(px(3.0))
            .rounded(ui::CONTROL_RADIUS)
            .bg(theme.active_tab_bg)
            .border_1()
            .border_color(match is_open {
                true => theme.accent_warp,
                false => theme.border_subtle,
            })
            .hover(move |s| s.border_color(theme.accent_warp))
            .text_size(px(11.0))
            .text_color(theme.text_secondary)
            .child("CPU")
            .child(div().w(px(40.0)).h(px(16.0)).child(self.cpu_line(cpu_tone)))
            .child(figure(&self.font, percent(cpu), cpu_tone))
            .child(div().w(px(1.0)).h(px(14.0)).bg(theme.border_strong))
            .child("内存")
            .child(figure(&self.font, percent(memory), memory_tone))
    }
}

impl Render for MonitorPicture {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (parent, released) = (self.parent.clone(), self.parent.clone());
        let el = div()
            .id("monitor-picture")
            .cursor_pointer()
            .opacity(if self.is_dragged { 0.35 } else { 1.0 })
            .when(!self.is_dragged, |el| {
                el.tooltip(make_tooltip("点开看详情，按住可以拖到别的位置", self.theme))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let at = ev.position;
                    let _ = parent.update(cx, |view, cx| view.press_monitor_picture(at, cx));
                }),
            )
            // A tap on a trackpad is over before anything else can be drawn to catch its end.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |_, _, _, cx| {
                    let _ = released.update(cx, |view, cx| view.release_monitor_picture(cx));
                }),
            );
        match self.shape {
            PictureShape::Card { opens_up } => self.render_card(el, opens_up),
            PictureShape::Strip => self.render_strip(el),
            PictureShape::Pill { is_open } => self.render_pill(el, is_open),
        }
    }
}
