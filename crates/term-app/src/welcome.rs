//! What is shown at the first start, and later from the settings: what there is, the keys that are
//! worth knowing, how it should look, and what the windows are like.

use gpui::{
    Context, Div, FontWeight, IntoElement, MouseButton, SharedString, Window, WindowControlArea,
    div, prelude::*, px, rgb,
};

use crate::icons::{Icons, app_logo, icon};
use crate::modals::WorkspacePage;
use crate::settings::ThemePreference;
use crate::shortcuts::ShortcutAction;
use crate::theme::{Theme, ThemeSpec};
use crate::ui;
use crate::workspace::WorkspaceView;

const STEPS: usize = 4;

impl WorkspaceView {
    pub fn complete_welcome(&mut self, cx: &mut Context<Self>) {
        self.welcome_step = 0;
        self.page = WorkspacePage::Terminal;
        if !self.settings.onboarding_completed {
            self.update_settings(|s| s.onboarding_completed = true, cx);
        } else {
            cx.notify();
        }
    }

    pub fn open_welcome_page(&mut self, cx: &mut Context<Self>) {
        self.tools_menu_open = false;
        self.space_popover_open = false;
        self.recording_shortcut = None;
        self.welcome_step = 0;
        self.page = WorkspacePage::Welcome;
        cx.notify();
    }

    /// Goes on, and into the terminal after the last step.
    pub fn next_welcome_step(&mut self, cx: &mut Context<Self>) {
        match self.welcome_step + 1 < STEPS {
            true => self.show_welcome_step(self.welcome_step + 1, cx),
            false => self.complete_welcome(cx),
        }
    }

    pub fn previous_welcome_step(&mut self, cx: &mut Context<Self>) {
        self.show_welcome_step(self.welcome_step.saturating_sub(1), cx);
    }

    fn show_welcome_step(&mut self, step: usize, cx: &mut Context<Self>) {
        self.welcome_step = step;
        cx.notify();
    }

    pub fn render_welcome_page(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let step = self.welcome_step;
        let is_mac = cfg!(target_os = "macos");
        let content = match step {
            0 => self.render_welcome_intro(),
            1 => self.render_welcome_keys(),
            2 => self.render_welcome_looks(cx),
            _ => self.render_welcome_windows(cx),
        };
        let dots = (0..STEPS).map(|i| {
            let is_shown = i == step;
            div()
                .id(("welcome-dot", i))
                .h(px(6.0))
                .w(px(if is_shown { 20.0 } else { 6.0 }))
                .rounded_full()
                .cursor_pointer()
                .bg(match is_shown {
                    true => theme.accent_fill,
                    false => theme.border_strong,
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| this.show_welcome_step(i, cx)),
                )
        });

        div()
            .id("welcome-page")
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.app_bg)
            .child(
                div()
                    .id("welcome-titlebar")
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_end()
                    .h(px(48.0))
                    .w_full()
                    .when(is_mac, |el| el.pr(px(20.0)))
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |ev, window, _| {
                        if ev.click_count == 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    })
                    .child(
                        div()
                            .id("welcome-skip-btn")
                            .px_3()
                            .py_1()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .text_color(theme.text_muted)
                            .hover(move |s| s.bg(theme.hover_bg).text_color(theme.text_primary))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.complete_welcome(cx);
                                }),
                            )
                            .child("跳过"),
                    )
                    .when(!is_mac && !window.is_fullscreen(), |el| {
                        el.child(crate::render_panels::windows_caption_controls(
                            theme,
                            window.is_maximized(),
                        ))
                    }),
            )
            .child(
                div()
                    .id("welcome-stage")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .overflow_y_scroll()
                    .px_8()
                    .pb_10()
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .flex_col()
                            // Centers while there is room, scrolls from the top when there is not.
                            .my_auto()
                            .w_full()
                            .max_w(px(580.0))
                            .gap_7()
                            .child(content)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .pt_2()
                                    .children(dots)
                                    .child(div().flex_1())
                                    .when(step > 0, |el| {
                                        el.child(ui::secondary_btn(
                                            theme,
                                            "welcome-prev-btn",
                                            "上一步",
                                            cx.listener(|this, _, _, cx| {
                                                this.previous_welcome_step(cx);
                                            }),
                                        ))
                                    })
                                    .child(ui::primary_btn(
                                        theme,
                                        "welcome-next-btn",
                                        match step + 1 < STEPS {
                                            true => "继续",
                                            false => "开始使用",
                                        },
                                        cx.listener(|this, _, _, cx| this.next_welcome_step(cx)),
                                    )),
                            ),
                    ),
            )
    }

    fn render_welcome_intro(&self) -> Div {
        const ROWS: [(&[u8], &str, &str); 3] = [
            (
                Icons::TERMINAL,
                "块状命令与编辑器",
                "每条命令与输出独立成块，支持多行输入、行内补全与内容查找",
            ),
            (
                Icons::SPACES_GRID,
                "窗口与工作区",
                "打开的窗口都列在左边，各自在忙什么一眼看见；按项目或环境分到不同工作区",
            ),
            (
                Icons::SERVER,
                "远程主机与运维工具",
                "内置 SSH / 堡垒机管理、SFTP 文件传输、资源监控与本地 MCP 服务",
            ),
        ];
        let theme = self.theme;
        let system = match () {
            _ if cfg!(target_os = "macos") => "面向日常开发与远程运维的原生 macOS 块状终端",
            _ if cfg!(windows) => "面向日常开发与远程运维的原生 Windows 块状终端",
            _ => "面向日常开发与远程运维的原生块状终端",
        };
        let rows = ROWS.into_iter().map(|(svg, title, about)| {
            table_row(theme)
                .py_4()
                .gap(px(14.0))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .size(px(30.0))
                        .rounded(px(7.0))
                        .bg(theme.app_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .child(icon(svg, px(15.0), theme.accent_warp)),
                )
                .child(two_lines(theme, title, about))
        });
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(app_logo(theme, px(76.0)))
                    .child(
                        div()
                            .mt_1()
                            .text_size(px(23.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child("欢迎使用 Tact"),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.text_secondary)
                            .child(system),
                    ),
            )
            .child(table(theme, rows))
    }

    fn render_welcome_keys(&self) -> Div {
        let theme = self.theme;
        let rows = [
            (
                "命令面板",
                "找窗口和主机，或者输入地址直接连接",
                vec![ShortcutAction::QuickConnect],
            ),
            (
                "切换窗口",
                "在当前工作区打开的窗口之间切换",
                vec![ShortcutAction::PrevTab, ShortcutAction::NextTab],
            ),
            (
                "工作区全景",
                "按住循环预览，松开直接进入",
                vec![ShortcutAction::ToggleSpacesOverview],
            ),
            (
                "左右分屏",
                "在同一个窗口里并排看几个终端",
                vec![ShortcutAction::SplitHorizontal],
            ),
            (
                "主机管理",
                "维护 SSH / RDP 主机与分组",
                vec![ShortcutAction::OpenSshManager],
            ),
            (
                "偏好设置",
                "外观主题、字体、MCP 与自定义键位",
                vec![ShortcutAction::OpenSettings],
            ),
        ];
        let rows = rows.into_iter().map(|(title, about, actions)| {
            let mut keys: Vec<String> = actions
                .into_iter()
                .filter_map(|action| Some(self.settings.shortcuts.get(action)?.compact_label()))
                .collect();
            if keys.is_empty() {
                keys.push("未绑定".to_string());
            }
            table_row(theme)
                .py_3()
                .gap_4()
                .child(two_lines(theme, title, about))
                .children(keys.into_iter().map(|key| {
                    div()
                        .flex()
                        .flex_shrink_0()
                        .justify_center()
                        .min_w(px(46.0))
                        .px(px(10.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(theme.app_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child(key)
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(heading(
                theme,
                "顺手的键盘操作",
                "常用操作都可以用键盘完成，所有键位都能在设置里按习惯调整。",
            ))
            .child(table(theme, rows))
    }

    fn render_welcome_looks(&self, cx: &mut Context<Self>) -> Div {
        const FEATURED: [&str; 4] = ["Solarized", "Catppuccin", "One (Atom)", "Flexoki"];
        let theme = self.theme;
        let s = &self.settings;
        let mode = s.theme_mode;
        let modes = ThemePreference::ALL.map(|pref| {
            let svg = match pref {
                ThemePreference::System => Icons::LAYERS,
                ThemePreference::Light => Icons::SUN,
                ThemePreference::Dark => Icons::MOON,
            };
            ui::tile(
                theme,
                ("welcome-mode", pref as usize),
                Some(svg),
                pref.label(),
                mode == pref,
                cx.listener(move |this, _, _, cx| this.set_theme_mode(pref, cx)),
            )
        });
        let specs = self.theme_store.all_themes();
        let spec_of = |family: &str, is_light: bool| {
            let mut specs = specs.iter().filter(|spec| spec.builtin);
            specs.find(|spec| spec.family == family && spec.is_light == is_light)
        };
        let pairs = FEATURED
            .into_iter()
            .filter_map(|family| Some((family, spec_of(family, true)?, spec_of(family, false)?)))
            .enumerate()
            .map(|(i, (family, light, dark))| {
                let is_chosen = s.light_theme == light.id && s.dark_theme == dark.id;
                let (light_id, dark_id) = (light.id.clone(), dark.id.clone());
                div()
                    .id(("welcome-theme", i))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .p(px(14.0))
                    .rounded(px(10.0))
                    .cursor_pointer()
                    .bg(theme.card_bg)
                    .border_1()
                    .border_color(match is_chosen {
                        true => theme.accent_warp,
                        false => theme.border_subtle,
                    })
                    .hover(move |s| s.border_color(theme.accent_warp))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            let (light, dark) = (light_id.clone(), dark_id.clone());
                            this.update_settings(
                                |s| (s.light_theme, s.dark_theme) = (light, dark),
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .h(px(34.0))
                            .w_full()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(theme.border_subtle)
                            .child(half(light, dark.bg).rounded_l(px(5.0)))
                            .child(half(dark, light.bg).rounded_r(px(5.0))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_command)
                            .child(family)
                            .when(is_chosen, |el| el.child(ui::check_mark(theme))),
                    )
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(heading(
                theme,
                "选择外观与配色",
                "点击就能看到效果，更多主题与字体可以随时在偏好设置里调整。",
            ))
            .child(ui::tiles().children(modes))
            .child(div().grid().grid_cols(2).gap_3().children(pairs))
    }

    fn render_welcome_windows(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let part = |title: &'static str, note: &'static str, tiles: Div| {
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_command)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.text_muted)
                                .child(note),
                        ),
                )
                .child(tiles)
        };
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(heading(
                theme,
                "选择窗口与首页",
                "打开的窗口排在哪里，新开的窗口先显示什么。以后可以随时在偏好设置里调整。",
            ))
            .child(part("打开的窗口", "", self.render_window_list_tiles(cx)))
            .child(part(
                "新窗口首页",
                self.start_page_note(),
                self.render_start_part_tiles(4, cx),
            ))
    }
}

fn heading(theme: Theme, title: &'static str, about: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_size(px(21.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_command)
                .child(title),
        )
        .child(
            div()
                .text_size(px(13.0))
                .text_color(theme.text_secondary)
                .child(about),
        )
}

/// A box with [`table_row`]s in it, and a line between them.
fn table(theme: Theme, rows: impl Iterator<Item = Div>) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(12.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .shadow(theme.card_shadow())
        .children(rows.enumerate().map(|(i, row)| {
            row.when(i > 0, |el| {
                el.border_t_1().border_color(theme.border_subtle)
            })
        }))
}

fn table_row(theme: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .px_5()
        .text_color(theme.text_command)
}

fn two_lines(theme: Theme, title: &'static str, about: &'static str) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(theme.text_secondary)
                .child(SharedString::from(about)),
        )
}

/// One of the two themes of a family in small: its ground, and two bars on that.
fn half(spec: &ThemeSpec, other_ground: u32) -> Div {
    let bar = |width: f32| div().w(px(width)).h(px(4.0)).rounded_full();
    div()
        .flex()
        .flex_1()
        .items_center()
        .gap_1()
        .h_full()
        .px(px(10.0))
        .bg(rgb(spec.bg))
        .child(bar(14.0).bg(rgb(spec.accent)))
        .child(bar(22.0).bg(rgb(other_ground)).opacity(0.3))
}
