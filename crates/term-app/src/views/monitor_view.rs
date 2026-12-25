//! All there is to say about how the connected host is doing. It unfolds from the small picture of
//! it, or stands at the right edge of the window.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, Div, FontWeight, Hsla, IntoElement, MouseButton,
    MouseMoveEvent, Pixels, Render, SharedString, Stateful, WeakEntity, Window, canvas, div,
    prelude::*, px, relative,
};
use term_ssh::{
    DiskMountInfo, GpuMetrics, RemoteMetrics, TopProcInfo, format_io_rate_bps, format_rate_bps,
    format_storage_gb,
};

use super::monitor_data::{
    Access, MonitorData, cpu_color, disk_color, figure, heat_color, memory_color, percent,
    process_color,
};
use super::plot::{depth_of, plot};
use crate::icons::{Icons, icon, make_tooltip};
use crate::settings::MonitorSection;
use crate::tab::{SAMPLES_KEPT_FOR, Sample};
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

/// Below this width a few things that can be done without are left out.
const TIGHT_W: f32 = 330.0;

/// A curve that can be read with the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Curve {
    Cpu,
    Down,
    Up,
}

/// It is a view of its own, so that the figures that come in every few seconds redraw only this and
/// not the whole window.
pub struct SshMonitorView {
    parent: WeakEntity<WorkspaceView>,
    pub theme: Theme,
    pub font: SharedString,
    pub data: MonitorData,
    pub order: Vec<MonitorSection>,
    pub width: f32,
    /// It stands at the right edge of the window.
    pub is_docked: bool,
    /// It is folded up by going down.
    pub folds_down: bool,
    by_memory: bool,
    shows_all_procs: bool,
    copied_pid: Option<u32>,
    /// The curve under the pointer, and how far from its left edge that is, from 0 to 1.
    pointed_at: Option<(Curve, f32)>,
    /// Where the curves are on screen.
    areas: [Rc<Cell<Bounds<Pixels>>>; 3],
}

impl SshMonitorView {
    pub fn new(parent: WeakEntity<WorkspaceView>, theme: Theme) -> Self {
        Self {
            parent,
            theme,
            font: SharedString::default(),
            data: MonitorData::default(),
            order: MonitorSection::ALL.to_vec(),
            width: 0.0,
            is_docked: false,
            folds_down: false,
            by_memory: false,
            shows_all_procs: false,
            copied_pid: None,
            pointed_at: None,
            areas: Default::default(),
        }
    }

    /// Turn to another host, or to new figures of the same.
    pub fn show(&mut self, data: MonitorData) {
        if self.data.host != data.host {
            self.copied_pid = None;
            self.pointed_at = None;
        }
        self.data = data;
    }

    fn is_tight(&self) -> bool {
        self.width < TIGHT_W
    }

    /// Below the surface of what lies on it.
    fn ground(&self) -> Hsla {
        match self.is_docked {
            true => self.theme.sidebar_bg,
            false => self.theme.popup_bg,
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        type OnClick = fn(&mut WorkspaceView, &mut Context<WorkspaceView>);
        let theme = self.theme;
        let button = |id: &'static str, svg, tooltip: &'static str, active, on_click: OnClick| {
            let parent = self.parent.clone();
            ui::icon_btn(
                theme,
                id,
                svg,
                tooltip,
                active,
                cx.listener(move |_, _, _, cx| {
                    let _ = parent.update(cx, on_click);
                }),
            )
        };
        let (pin, fold) = match (self.is_docked, self.folds_down) {
            (true, _) => ("不再固定在右侧", Icons::CLOSE),
            (false, true) => ("固定在窗口右侧", Icons::CHEVRON_DOWN),
            (false, false) => ("固定在窗口右侧", Icons::CHEVRON_UP),
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(7.0))
            .h(px(42.0))
            .pl(px(14.0))
            .pr_2()
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(ui::dot(6.0, self.data.state_color(theme)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_command)
                    .child(self.data.host.clone()),
            )
            .when(self.data.is_production, |el| {
                el.child(ui::production_tag(theme))
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .child(button(
                        "monitor-htop",
                        Icons::TERMINAL,
                        "在终端里运行 htop",
                        false,
                        |view, cx| view.run_remote_top_command(cx),
                    ))
                    .child(button(
                        "monitor-export",
                        Icons::FILE_TEXT,
                        "导出成 Markdown",
                        false,
                        |view, cx| view.export_active_blocks_markdown(cx),
                    ))
                    .child(button(
                        "monitor-dock",
                        Icons::PIN,
                        pin,
                        self.is_docked,
                        |view, cx| view.toggle_monitor_dock(cx),
                    ))
                    .child(button("monitor-fold", fold, "收起", false, |view, cx| {
                        view.fold_monitor(cx)
                    })),
            )
    }

    fn render_section(
        &self,
        section: MonitorSection,
        m: &RemoteMetrics,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(match section {
            MonitorSection::Cpu => self.render_cpu(m, cx).into_any_element(),
            MonitorSection::Memory => self.render_memory(m).into_any_element(),
            MonitorSection::Network => self.render_network(m, cx).into_any_element(),
            MonitorSection::Disk => self.render_disks(m).into_any_element(),
            MonitorSection::Processes => self.render_processes(&m.top_procs, cx).into_any_element(),
            MonitorSection::Gpu if m.gpus.is_empty() => return None,
            MonitorSection::Gpu => self.render_gpus(&m.gpus).into_any_element(),
        })
    }

    /// The frame of a section: an icon, what it is about, and a few words more.
    fn section(
        &self,
        svg: &'static [u8],
        color: Hsla,
        title: &'static str,
        about: impl Into<SharedString>,
        figures: impl IntoElement,
    ) -> Div {
        let theme = self.theme;
        let padding = if self.is_tight() { 12.0 } else { 14.0 };
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .px(px(padding))
            .pt(px(11.0))
            .pb(px(12.0))
            .border_t_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(20.0))
                    .mb(px(7.0))
                    .child(icon(svg, px(14.0), color))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(title),
                    )
                    .child(
                        self.note()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(about.into()),
                    )
                    .child(figures),
            )
    }

    /// The time that the curves cover.
    fn span(&self) -> Duration {
        self.data.span(SAMPLES_KEPT_FOR)
    }

    fn span_label(&self) -> String {
        match self.span().as_secs() {
            seconds if seconds < 60 => format!("最近 {seconds} 秒"),
            // The first sample of the last five minutes is seldom exactly that old.
            seconds => format!("最近 {} 分钟", (seconds + 6) / 60),
        }
    }

    fn note(&self) -> Div {
        div()
            .text_size(px(11.0))
            .line_height(px(16.0))
            .text_color(self.theme.text_muted)
    }

    fn mono(&self, size: f32) -> Div {
        div()
            .font_family(self.font.clone())
            .text_size(px(size))
            .whitespace_nowrap()
    }

    /// `value` of the samples out of `most`. The pointer tells what it was, in the words of `say`.
    #[allow(clippy::too_many_arguments)]
    fn curve(
        &self,
        which: Curve,
        height: f32,
        most: f32,
        color: Hsla,
        value: fn(&Sample) -> f32,
        say: fn(f32) -> String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let (places, gap) = self.data.places(self.span(), most, value);
        let rule = |top: f32| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(top))
                .h(px(1.0))
                .bg(theme.border_subtle)
        };
        let now = places.last().map(|&(_, value)| {
            ui::dot(8.0, color)
                .absolute()
                .right(px(-4.0))
                .top(px(depth_of(value, height) - 4.0))
        });
        // The sample next to the pointer.
        let near = self
            .pointed_at
            .filter(|(curve, _)| *curve == which)
            .and_then(|(_, at)| {
                let distance = |x: f32| (x - at).abs();
                let nearest =
                    |a: &(usize, f32), b: &(usize, f32)| distance(a.1).total_cmp(&distance(b.1));
                let xs = places.iter().map(|&(x, _)| x).enumerate();
                let (i, x) = xs.min_by(nearest)?;
                let skipped = self.data.samples.len() - places.len();
                Some((self.data.samples[skipped + i], x))
            });
        let reading = near.map(|(sample, x)| {
            let words = format!(
                "{} · {}",
                say(value(&sample)),
                ago(sample.at.elapsed().as_secs())
            );
            let label = div()
                .absolute()
                .top(px(-3.0))
                .px(px(7.0))
                .rounded(px(5.0))
                .bg(theme.text_command)
                .text_size(px(10.5))
                .line_height(px(17.0))
                .whitespace_nowrap()
                .text_color(theme.app_bg_solid)
                .map(|el| match x > 0.55 {
                    true => el.right(px(7.0)),
                    false => el.left(px(7.0)),
                })
                .child(words);
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(x))
                .w(px(1.0))
                .bg(theme.text_muted)
                .child(label)
        });
        let area = Rc::clone(&self.areas[which as usize]);
        let measured = Rc::clone(&area);
        div()
            .id(("monitor-curve", which as usize))
            .relative()
            .w_full()
            .h(px(height))
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                let area = area.get();
                let at = (ev.position.x - area.left()) / area.size.width.max(px(1.0));
                this.pointed_at = Some((which, at.clamp(0.0, 1.0)));
                cx.notify();
            }))
            .on_hover(cx.listener(move |this, is_over: &bool, _, cx| {
                if !is_over && this.pointed_at.is_some_and(|(curve, _)| curve == which) {
                    this.pointed_at = None;
                    cx.notify();
                }
            }))
            .child(rule(0.0))
            .child(rule(height / 2.0))
            .child(plot(places, gap, color, 1.8))
            .child(
                canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            // A gap around it sets it off from the line.
            .children(now.map(|dot| dot.border_1().border_color(self.ground())))
            .children(reading)
    }

    fn render_cpu(&self, m: &RemoteMetrics, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let value = self.data.cpu();
        let color = cpu_color(theme, value.unwrap_or(0.0));
        let mut about = Vec::new();
        if m.cpu_cores > 0 {
            about.push(format!("{} 核", m.cpu_cores));
        }
        if !m.uptime_text.is_empty() {
            about.push(format!("已运行 {}", m.uptime_text));
        }
        let text = value.map_or(percent(None), |v| format!("{v:.1}%"));
        let loads = [m.load_1m, m.load_5m, m.load_15m].map(|load| {
            self.mono(10.5)
                .text_color(theme.text_secondary)
                .child(format!("{load:.2}"))
        });
        self.section(
            Icons::CPU,
            theme.accent_green,
            "CPU",
            about.join(" · "),
            figure(&self.font, text, color).text_size(px(13.0)),
        )
        .when(value.is_some(), |el| {
            el.child(self.curve(
                Curve::Cpu,
                46.0,
                100.0,
                color,
                |sample| sample.cpu,
                |value| format!("{value:.1}%"),
                cx,
            ))
        })
        .child(
            self.note()
                .flex()
                .items_center()
                .gap(px(10.0))
                .pt(px(6.0))
                .child(
                    div()
                        .id("monitor-load")
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .tooltip(make_tooltip("最近 1、5、15 分钟的平均负载", theme))
                        .child("负载")
                        .children(loads),
                )
                .child(div().flex_1())
                .child(self.span_label()),
        )
    }

    fn render_memory(&self, m: &RemoteMetrics) -> Div {
        let theme = self.theme;
        let value = self.data.memory();
        let color = memory_color(theme, value.unwrap_or(0.0));
        self.section(
            Icons::MEMORY,
            theme.accent_warp,
            "内存",
            value.map_or(String::new(), |_| m.mem_human()),
            figure(&self.font, percent(value), color).text_size(px(13.0)),
        )
        .child(ui::meter(value.unwrap_or(0.0), 6.0, color))
        .when(m.swap_total_mb > 0, |el| {
            el.child(
                self.note()
                    .flex()
                    .gap(px(6.0))
                    .pt(px(6.0))
                    .child("交换空间")
                    .child(
                        self.mono(10.5)
                            .text_color(theme.text_secondary)
                            .child(m.swap_human()),
                    ),
            )
        })
    }

    fn render_network(&self, m: &RemoteMetrics, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let color = theme.accent_cyan;
        // One of its own for each way: two lines in one would need two colours to tell them apart.
        let mut way = |which: Curve, label: &'static str, now: u64, value: fn(&Sample) -> f32| {
            let most = self.data.samples.iter().map(value).fold(0.0, f32::max);
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .pb(px(4.0))
                        .text_size(px(11.0))
                        .text_color(theme.text_secondary)
                        .child(label)
                        .child(
                            figure(&self.font, format_rate_bps(now), theme.text_command)
                                .text_size(px(11.5)),
                        ),
                )
                .child(self.curve(
                    which,
                    30.0,
                    most,
                    color,
                    value,
                    |value| format_rate_bps(value as u64),
                    cx,
                ))
                .child(
                    self.note()
                        .text_size(px(10.5))
                        .pt(px(3.0))
                        .child(format!("最高 {}", format_rate_bps(most as u64))),
                )
        };
        let down = way(Curve::Down, "↓ 下载", m.net_rx_bps, |s| s.down as f32);
        let up = way(Curve::Up, "↑ 上传", m.net_tx_bps, |s| s.up as f32);
        self.section(
            Icons::NETWORK,
            color,
            "网络",
            "",
            self.note().child(self.span_label()),
        )
        .child(
            div()
                .flex()
                .gap(px(if self.is_tight() { 14.0 } else { 18.0 }))
                .child(down)
                .child(up),
        )
    }

    fn render_disks(&self, m: &RemoteMetrics) -> Div {
        let theme = self.theme;
        let rates = self
            .mono(11.0)
            .flex()
            .gap_2()
            .text_color(theme.text_primary)
            .child(format!("读 {}/s", format_io_rate_bps(m.disk_read_bps)))
            .child(format!("写 {}/s", format_io_rate_bps(m.disk_write_bps)));
        let mut disks: Vec<&DiskMountInfo> = m.disks.iter().collect();
        disks.sort_by_key(|disk| std::cmp::Reverse(disk.used_pct));
        let (name_w, left_w) = if self.is_tight() {
            (90.0, 58.0)
        } else {
            (104.0, 66.0)
        };
        let rows = disks.into_iter().enumerate().map(|(i, disk)| {
            let used = disk.used_pct as f32;
            let about = format!(
                "{}：共 {}，已用 {}",
                disk.mount,
                format_storage_gb(disk.total_gb),
                format_storage_gb(disk.used_gb)
            );
            div()
                .id(("monitor-disk", i))
                .flex()
                .items_center()
                .gap(px(8.0))
                .h(px(24.0))
                .tooltip(make_tooltip(about, theme))
                .child(
                    self.mono(11.0)
                        .flex_shrink_0()
                        .w(px(name_w))
                        .truncate()
                        .text_color(theme.text_primary)
                        .child(disk.mount.clone()),
                )
                .child(div().flex_1().min_w_0().child(ui::meter(
                    used,
                    5.0,
                    disk_color(theme, used, theme.accent_warp),
                )))
                .child(
                    self.note()
                        .flex_shrink_0()
                        .w(px(left_w))
                        .text_right()
                        .child(format!("剩 {}", format_storage_gb(disk.avail_gb))),
                )
                .child(
                    figure(
                        &self.font,
                        format!("{}%", disk.used_pct),
                        disk_color(theme, used, theme.text_secondary),
                    )
                    .w(px(34.0))
                    .text_right()
                    .text_size(px(11.5)),
                )
        });
        self.section(Icons::HARD_DRIVE, theme.text_secondary, "磁盘", "", rates)
            .children(rows.collect::<Vec<_>>())
    }

    /// The busiest processes, or those that take the most memory. A click copies the PID.
    fn render_processes(&self, procs: &[TopProcInfo], cx: &mut Context<Self>) -> Div {
        const FEW: usize = 5;
        const MANY: usize = 15;
        const PID_W: f32 = 46.0;
        const PERCENT_W: f32 = 48.0;
        let theme = self.theme;
        let shows_pid = !self.is_tight();
        let mut procs: Vec<TopProcInfo> = procs.to_vec();
        procs.sort_by(|a, b| match self.by_memory {
            true => b.mem_pct.total_cmp(&a.mem_pct),
            false => b.cpu_pct.total_cmp(&a.cpu_pct),
        });
        let has_more = procs.len() > FEW;
        procs.truncate(if self.shows_all_procs { MANY } else { FEW });
        let is_empty = procs.is_empty();

        let rows = procs.into_iter().enumerate().map(|(i, p)| {
            let pid = p.pid;
            self.mono(11.0)
                .id(("monitor-proc", i))
                .flex()
                .items_center()
                .gap_2()
                .h(px(24.0))
                .mx(px(-6.0))
                .px(px(6.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .text_color(theme.text_primary)
                .hover(move |s| s.bg(theme.hover_bg))
                .tooltip(make_tooltip(
                    format!("点击复制 PID {pid}\n{}", p.name),
                    theme,
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(pid.to_string()));
                        this.copied_pid = Some(pid);
                        cx.notify();
                    }),
                )
                .child(div().flex_1().min_w_0().truncate().child(p.name))
                .when(shows_pid, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .w(px(PID_W))
                            .text_right()
                            .text_color(theme.text_muted)
                            .child(pid.to_string()),
                    )
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(PERCENT_W))
                        .text_right()
                        .text_color(process_color(theme, p.cpu_pct))
                        .child(format!("{:.1}%", p.cpu_pct)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(PERCENT_W))
                        .text_right()
                        .child(format!("{:.1}%", p.mem_pct)),
                )
        });
        let rows = rows.collect::<Vec<_>>();
        let order = |id: &'static str, label: &'static str, by_memory: bool| {
            let is_chosen = self.by_memory == by_memory;
            div()
                .id(id)
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_end()
                .gap(px(2.0))
                .w(px(PERCENT_W))
                .cursor_pointer()
                .when(is_chosen, |el| {
                    el.font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.accent_warp)
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.by_memory = by_memory;
                        cx.notify();
                    }),
                )
                .child(label)
                .when(is_chosen, |el| {
                    el.child(icon(Icons::CHEVRON_DOWN, px(10.0), theme.accent_warp))
                })
        };
        let head = self
            .note()
            .flex()
            .items_center()
            .gap_2()
            .h(px(22.0))
            .mb(px(3.0))
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(div().flex_1().child("命令"))
            .when(shows_pid, |el| {
                el.child(div().flex_shrink_0().w(px(PID_W)).text_right().child("PID"))
            })
            .child(order("monitor-by-cpu", "CPU", false))
            .child(order("monitor-by-memory", "内存", true));
        let all = has_more.then(|| {
            let label = match self.shows_all_procs {
                true => "收起",
                false => "查看全部",
            };
            ui::row_action(
                theme,
                "monitor-all-procs",
                label,
                cx.listener(|this, _, _, cx| {
                    this.shows_all_procs = !this.shows_all_procs;
                    cx.notify();
                }),
            )
        });
        let copied = self.copied_pid.map(|pid| format!("已复制 {pid}"));
        self.section(
            Icons::ACTIVITY,
            theme.accent_green,
            "进程",
            copied.unwrap_or_default(),
            div().children(all),
        )
        .child(head)
        .children(rows)
        .when(is_empty, |el| {
            el.child(self.note().pt(px(4.0)).child("正在读取…"))
        })
    }

    fn render_gpus(&self, gpus: &[GpuMetrics]) -> Div {
        let theme = self.theme;
        let hottest = gpus.iter().map(|gpu| gpu.temp_c).max().unwrap_or(0) as f32;
        let gpus = gpus.iter().map(|gpu| {
            let memory = gpu.mem_pct();
            let color = match memory {
                m if m >= 92.0 => theme.accent_red,
                m if m >= 80.0 => theme.accent_yellow,
                _ => theme.accent_purple,
            };
            let power = match gpu.power_limit_w > 0.5 {
                true => format!("{:.0}/{:.0} W", gpu.power_w, gpu.power_limit_w),
                false => format!("{:.0} W", gpu.power_w),
            };
            let fact = |label: &'static str, text: String, color: Hsla| {
                self.note()
                    .flex()
                    .gap_1()
                    .child(label)
                    .child(self.mono(10.5).text_color(color).child(text))
            };
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(11.5))
                        .text_color(theme.text_primary)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("{} {}", gpu.index, gpu.name)),
                        )
                        .child(figure(&self.font, format!("{memory:.0}%"), color)),
                )
                .child(ui::meter(memory, 5.0, color))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(fact("显存", gpu.mem_human(), theme.text_secondary))
                        .child(fact(
                            "使用",
                            format!("{}%", gpu.util_pct),
                            theme.text_secondary,
                        ))
                        .child(fact("功耗", power, theme.text_secondary)),
                )
        });
        self.section(
            Icons::BOX,
            theme.accent_purple,
            "GPU",
            "",
            figure(
                &self.font,
                format!("{hottest:.0} °C"),
                heat_color(theme, hottest),
            ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .children(gpus.collect::<Vec<_>>()),
        )
    }
}

impl SshMonitorView {
    fn render_offer(&self, cx: &mut Context<Self>) -> Div {
        let parent = self.parent.clone();
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(11.0))
            .p(px(14.0))
            .child(
                self.note()
                    .child("监控每 4 秒读一次，JumpServer 每次都会记一条审计。"),
            )
            .child(ui::secondary_btn(
                self.theme,
                "monitor-start",
                "开始监控",
                cx.listener(move |_, _, _, cx| {
                    let _ = parent.update(cx, |view, cx| view.measure_anyway(cx));
                }),
            ))
    }
}

impl Render for SshMonitorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.data.metrics.clone() {
            _ if self.data.access == Access::Closed => self
                .note()
                .p(px(14.0))
                .child("从菜单进的窗口读不到监控，给主机填上目标资产再连。")
                .into_any_element(),
            None if self.data.is_lost => self
                .note()
                .p(px(14.0))
                .child("连接断了，重新连上才有监控。")
                .into_any_element(),
            _ if self.data.access == Access::OnRequest => self.render_offer(cx).into_any_element(),
            None => self
                .note()
                .p(px(14.0))
                .child("正在读取…")
                .into_any_element(),
            Some(m) => {
                let order = self.order.clone().into_iter();
                let sections = order
                    .filter_map(|section| self.render_section(section, &m, cx))
                    .collect::<Vec<_>>();
                div()
                    .id("monitor-sections")
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .flex_shrink(1.0)
                    .overflow_y_scroll()
                    // The header has a line of its own.
                    .child(div().mt(px(-1.0)).children(sections))
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .w_full()
            .when(self.is_docked, |el| el.h_full())
            .child(self.render_header(cx))
            .child(content)
    }
}

fn ago(seconds: u64) -> String {
    match (seconds / 60, seconds % 60) {
        (0, 0..=3) => "现在".to_string(),
        (0, s) => format!("{s} 秒前"),
        (m, s) => format!("{m} 分 {s} 秒前"),
    }
}
