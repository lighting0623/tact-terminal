//! The settings. Every page of them is made of cards, one for each thing that can be set.

use std::sync::Arc;

use gpui::{
    Context, Div, FontWeight, Hsla, IntoElement, MouseButton, SharedString, Stateful, div,
    prelude::*, px, rgb,
};
use term_core::{Cell, CellFlags, TermColor, TermLine};
use term_mcp::{McpAuditStatus, McpSecurityPolicy};
use term_ssh::{ManagedSshKey, VaultStatus, vault_counts, vault_path, vault_status};

use crate::gpu_grid::{GridCursor, TerminalGridElement};
use crate::icons::{Icons, app_logo, icon, make_tooltip};
use crate::modals::{ConfirmState, SettingsCategory, VaultModalKind};
use crate::render_blocks::shorten_path;
use crate::render_panels::DragGhost;
use crate::settings::{
    CursorStyleSetting, FontOption, MonitorFigure, MonitorPlace, MonitorSection, ThemePreference,
    toggle,
};
use crate::shortcuts::{ShortcutAction, ShortcutGroup};
use crate::text_field::Field;
use crate::theme::{Theme, ThemeSpec};
use crate::ui;
use crate::wallpaper::{BackgroundMode, GRADIENT_PRESETS, WallpaperFit, WallpaperScope};
use crate::window_choices::{picture_tile, tiles_max_w, window_with_picture};
use crate::workspace::WorkspaceView;

/// Widest the settings grow. Any wider and what can be set and how it is set drift too far apart to
/// read as one line.
const SETTINGS_MAX_W: f32 = 1156.0;
const NAV_W: f32 = 220.0;

/// The place in the order of the monitor that a part is dragged from.
struct DraggedSection(usize);

impl WorkspaceView {
    pub fn render_settings_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let current = self.settings_category;
        let nav_w = self.page_rail_w(NAV_W);
        let page_px = if self.is_narrow() { 20.0 } else { 32.0 };
        let width = (self.page_w() - f32::from(nav_w) - 2.0 * page_px).min(SETTINGS_MAX_W);

        let nav = SettingsCategory::ALL.map(|item| {
            let is_current = current == item;
            let color = match is_current {
                true => theme.accent_warp,
                false => theme.text_secondary,
            };
            div()
                .id(("settings-nav", item as usize))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.0))
                .h(px(37.0))
                .px_3()
                .rounded(px(8.0))
                .cursor_pointer()
                .border_1()
                .border_color(gpui::transparent_black())
                .text_size(px(12.0))
                .text_color(theme.text_secondary)
                .map(|el| match is_current {
                    true => el
                        .bg(theme.active_tab_bg)
                        .border_color(theme.border_subtle)
                        .shadow(theme.card_shadow())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_command),
                    false => el.hover(move |s| s.bg(theme.hover_bg)),
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| this.show_settings(item, cx)),
                )
                .child(icon(item.icon(), px(15.0), color))
                .child(div().flex_1().min_w_0().truncate().child(item.label()))
                .when(
                    item == SettingsCategory::Updates && self.update_state.has_new_version(),
                    |el| el.child(ui::dot(6.5, theme.accent_green)),
                )
        });
        let content = match current {
            SettingsCategory::Appearance => self
                .render_appearance_settings(width, cx)
                .into_any_element(),
            SettingsCategory::Windows => self.render_window_settings(width, cx).into_any_element(),
            SettingsCategory::Terminal => self.render_terminal_settings(cx).into_any_element(),
            SettingsCategory::SshSftp => self.render_ssh_settings(cx).into_any_element(),
            SettingsCategory::Monitor => self.render_monitor_settings(width, cx).into_any_element(),
            SettingsCategory::Keys => self.render_keys_settings(cx).into_any_element(),
            SettingsCategory::Mcp => self.render_mcp_settings(cx).into_any_element(),
            SettingsCategory::Shortcuts => self.render_shortcuts_settings(cx).into_any_element(),
            SettingsCategory::Audit => self.render_audit_settings(cx).into_any_element(),
            SettingsCategory::Updates => self.render_updates_settings(cx).into_any_element(),
        };

        div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(theme.app_bg)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(nav_w)
                    .flex_shrink_0()
                    .h_full()
                    .pb(px(6.0))
                    .bg(theme.sidebar_bg)
                    .border_r_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .id("settings-nav-list")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .gap_1()
                            .px_3()
                            .py_3()
                            .overflow_y_scroll()
                            .children(nav),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .h(px(44.0))
                            .mx_3()
                            .px(px(4.0))
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .child(app_logo(theme, px(20.0)))
                            .child(div().flex_1().child("Tact"))
                            .child(
                                div()
                                    .id("settings-open-welcome")
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .hover(move |s| s.text_color(theme.accent_warp))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| this.open_welcome_page(cx)),
                                    )
                                    .child("欢迎引导"),
                            ),
                    ),
            )
            .child(
                div()
                    .id("settings-content-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_scroll_handle)
                    .px(px(page_px))
                    .py(px(24.0))
                    .child(
                        // In the middle of what a wide window has left over.
                        div()
                            .flex_shrink_0()
                            .w_full()
                            .max_w(px(width))
                            .mx_auto()
                            .child(content),
                    ),
            )
    }

    /// Turn to a part of the settings, at its beginning.
    pub fn show_settings(&mut self, category: SettingsCategory, cx: &mut Context<Self>) {
        self.recording_shortcut = None;
        self.mcp_port_focused = false;
        self.ssh_agent_socket_focused = false;
        self.audit_search_focused = false;
        self.settings_category = category;
        self.settings_scroll_handle
            .set_offset(gpui::point(px(0.0), px(0.0)));
        if category == SettingsCategory::Keys {
            self.ssh_agent_socket_draft = self.settings.ssh_agent_socket.clone();
            self.refresh_ssh_agent_and_keys(cx);
        } else if category == SettingsCategory::Audit {
            self.audit_entries = term_core::search_audit_entries(&self.audit_search, 120);
        }
        cx.notify();
    }

    // ---------------------------------------------------------------------------------------------
    // Looks
    // ---------------------------------------------------------------------------------------------

    fn render_appearance_settings(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        page()
            .child(self.render_preview())
            .child(self.render_theme_settings(width, cx))
            .child(self.render_theme_library(cx))
            .child(self.render_font_settings(width, cx))
            .child(self.render_type_settings(cx))
            .child(self.render_wallpaper_settings(cx))
    }

    /// A few lines as they look in the terminal with the font, the theme and the background.
    fn render_preview(&self) -> impl IntoElement + use<> {
        let theme = self.theme;
        let s = &self.settings;
        let backdrop = s
            .background
            .has_visual_background(theme.is_light)
            .then(|| self.render_wallpaper_backdrop())
            .flatten();
        let is_mac = cfg!(target_os = "macos");
        let light = |color: u32| ui::dot(9.0, rgb(color));
        let win_controls = || {
            let color = theme.text_muted;
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(9.0))
                .pl(px(8.0))
                .child(icon(Icons::WIN_MIN, px(10.0), color))
                .child(icon(Icons::WIN_MAX, px(9.0), color))
                .child(icon(Icons::WIN_CLOSE, px(10.0), color))
        };
        let about = format!(
            "{} ({}) · {} {}px",
            self.active_theme_name(),
            s.theme_mode.label(),
            s.font_family,
            s.font_size
        );
        card(theme, "实时预览").child(
            div()
                .rounded(px(9.0))
                .border_1()
                .border_color(theme.border_strong)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(28.0))
                        .px_3()
                        // Its corners would stick out of the round ones around it.
                        .rounded_t(px(8.0))
                        .bg(theme.tabbar_bg)
                        .border_b_1()
                        .border_color(theme.border_subtle)
                        .when(is_mac, |el| {
                            el.child(light(0xff5f57))
                                .child(light(0xfebc2e))
                                .child(light(0x28c840))
                        })
                        .when(!is_mac, |el| el.child(app_logo(theme, px(14.0))))
                        .child(
                            div()
                                .when(is_mac, |el| el.pl(px(8.0)))
                                .when(!is_mac, |el| el.flex_1())
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(theme.text_secondary)
                                .child(about),
                        )
                        .when(!is_mac, |el| el.child(win_controls())),
                )
                .child(
                    div()
                        .relative()
                        .rounded_b(px(8.0))
                        .bg(theme.app_bg_solid)
                        .overflow_hidden()
                        .children(backdrop)
                        .child(div().px_4().py_3().child(TerminalGridElement::new(
                            Arc::new(sample_lines()),
                            theme,
                            s.font_family.clone(),
                            s.font_size,
                            s.line_height_px(),
                            Some(GridCursor {
                                row: 2,
                                col: 25,
                                style: s.cursor_style,
                                has_keys: true,
                            }),
                            None,
                            None,
                        ))),
                ),
        )
    }

    fn active_theme_name(&self) -> String {
        let id = self.settings.resolve_theme_id(self.system_is_dark);
        let themes = self.theme_store.all_themes();
        let active = themes.into_iter().find(|spec| spec.id == id);
        active.map_or_else(|| id.to_string(), |spec| spec.name)
    }

    fn render_theme_settings(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let s = &self.settings;
        let mode = s.theme_mode;
        let (light, dark): (Vec<ThemeSpec>, Vec<ThemeSpec>) = self
            .theme_store
            .all_themes()
            .into_iter()
            .partition(|spec| spec.is_light);
        let columns = columns_for(width, 5, 190.0);

        let modes = ThemePreference::ALL.map(|pref| {
            let svg = match pref {
                ThemePreference::System => Icons::LAYERS,
                ThemePreference::Light => Icons::SUN,
                ThemePreference::Dark => Icons::MOON,
            };
            ui::tile(
                theme,
                ("theme-mode", pref as usize),
                Some(svg),
                pref.label(),
                mode == pref,
                cx.listener(move |this, _, _, cx| this.set_theme_mode(pref, cx)),
            )
        });
        // The theme for each of the two looks, and which of them is on.
        let slot = |title: &'static str, svg: &'static [u8], specs: &[ThemeSpec], id: &str| {
            let spec = specs.iter().find(|spec| spec.id == id);
            let is_on = spec.is_some_and(|spec| spec.is_light == theme.is_light);
            let name = spec.map_or_else(|| id.to_string(), |spec| spec.name.clone());
            let colors = spec.map_or((0x888888, 0x888888), |spec| (spec.bg, spec.accent));
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(9.0))
                .h(px(54.0))
                .px_3()
                .rounded(px(8.0))
                .bg(theme.app_bg)
                .border_1()
                .border_color(match is_on {
                    true => theme.accent_warp,
                    false => theme.border_subtle,
                })
                .child(swatch(theme, colors, 22.0, 7.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .text_size(px(10.5))
                                .text_color(theme.text_muted)
                                .child(icon(svg, px(11.0), theme.text_muted))
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_command)
                                .child(name),
                        ),
                )
                .when(is_on, |el| {
                    el.child(
                        ui::tag("生效中", theme.chosen_bg, theme.chosen_text)
                            .text_size(px(11.0))
                            .px(px(7.0))
                            .py(px(1.0)),
                    )
                })
        };
        let slots = div()
            .flex()
            .gap_3()
            .child(slot("浅色外观", Icons::SUN, &light, &s.light_theme))
            .child(slot("深色外观", Icons::MOON, &dark, &s.dark_theme));

        // The families that come with the app have one theme for each look.
        let pairs = light
            .iter()
            .filter(|spec| spec.builtin)
            .filter_map(|spec| {
                let other = dark.iter().find(|d| d.builtin && d.family == spec.family)?;
                Some((spec.clone(), other.clone()))
            })
            .enumerate()
            .map(|(i, (light, dark))| {
                let is_chosen = s.light_theme == light.id && s.dark_theme == dark.id;
                let (light_id, dark_id) = (light.id.clone(), dark.id.clone());
                ui::chip(theme, ("theme-pair", i), is_chosen)
                    .w_full()
                    .min_w_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            let (light, dark) = (light_id.clone(), dark_id.clone());
                            this.update_settings(
                                |st| (st.light_theme, st.dark_theme) = (light, dark),
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .w(px(18.0))
                            .h(px(12.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(theme.border_strong)
                            .child(div().flex_1().h_full().rounded_l(px(2.0)).bg(rgb(dark.bg)))
                            .child(div().flex_1().h_full().rounded_r(px(2.0)).bg(rgb(light.bg))),
                    )
                    .child(div().min_w_0().truncate().child(light.family.clone()))
            })
            .collect::<Vec<_>>();
        let system = match self.system_is_dark {
            true => "系统当前：深色",
            false => "系统当前：浅色",
        };

        ui::card(theme)
            .child(
                ui::card_title(theme, "外观模式与明暗搭配").child(small_note(theme).child(system)),
            )
            .child(ui::tiles().children(modes))
            .child(slots)
            .child(theme_heading(
                theme,
                Icons::SUN,
                theme.accent_yellow,
                "浅色主题",
            ))
            .child(self.render_theme_grid(light, &s.light_theme, columns, cx))
            .child(theme_heading(
                theme,
                Icons::MOON,
                theme.accent_warp,
                "深色主题",
            ))
            .child(self.render_theme_grid(dark, &s.dark_theme, columns, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(small_note(theme).child("同系列一键配对"))
                    .child(div().grid().grid_cols(columns).gap(px(6.0)).children(pairs)),
            )
    }

    fn render_theme_grid(
        &self,
        specs: Vec<ThemeSpec>,
        chosen: &str,
        columns: u16,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let tile = |spec: ThemeSpec| {
            let is_chosen = chosen == spec.id;
            let hover: SharedString = format!("theme-tile-{}", spec.id).into();
            let (id, name, is_light) = (spec.id.clone(), spec.name.clone(), spec.is_light);
            let (export_id, delete_id) = (spec.id.clone(), spec.id.clone());
            let actions = div()
                .absolute()
                .right(px(5.0))
                .flex()
                .rounded(px(6.0))
                .bg(theme.popup_bg)
                .opacity(0.0)
                .group_hover(hover.clone(), |s| s.opacity(1.0))
                .child(ui::icon_btn(
                    theme,
                    format!("export-{}", spec.id),
                    Icons::UPLOAD,
                    "导出",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.prompt_export_theme(export_id.clone(), cx);
                    }),
                ))
                .when(!spec.builtin, |el| {
                    el.child(ui::icon_btn(
                        theme,
                        format!("delete-{}", spec.id),
                        Icons::TRASH,
                        "删除",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_custom_theme(&delete_id, cx);
                        }),
                    ))
                });
            wide_choice(
                theme,
                SharedString::from(format!("pick-{}", spec.id)),
                is_chosen,
            )
            .group(hover)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| match is_light {
                    true => this.select_light_theme(&id, &name, cx),
                    false => this.select_dark_theme(&id, &name, cx),
                }),
            )
            .child(swatch(theme, (spec.bg, spec.accent), 14.0, 5.0))
            .child(div().flex_1().min_w_0().truncate().child(spec.name))
            .when(is_chosen, |el| el.child(ui::check_mark(theme)))
            .child(actions)
        };
        div()
            .grid()
            .grid_cols(columns)
            .gap_2()
            .children(specs.into_iter().map(tile))
    }

    fn render_theme_library(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let has_custom = self
            .theme_store
            .all_themes()
            .iter()
            .any(|spec| !spec.builtin);
        card(theme, "主题库管理")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(ui::primary_icon_btn(
                        theme,
                        "theme-import-online",
                        Icons::DOWNLOAD,
                        "iTerm2 在线导入",
                        cx.listener(|this, _, _, cx| this.open_online_theme_import_modal(cx)),
                    ))
                    .child(ui::secondary_icon_btn(
                        theme,
                        "theme-import-local",
                        Icons::FOLDER,
                        "本地导入",
                        cx.listener(|this, _, _, cx| this.prompt_import_local_themes(cx)),
                    ))
                    .when(has_custom, |el| {
                        el.child(ui::secondary_icon_btn(
                            theme,
                            "theme-export-all-custom",
                            Icons::UPLOAD,
                            "导出自定义包",
                            cx.listener(|this, _, _, cx| this.prompt_export_all_custom_themes(cx)),
                        ))
                    }),
            )
            .when(!has_custom, |el| {
                el.child(
                    small_note(theme)
                        .child("还没有导入过主题。支持 .itermcolors、JSON、YAML 和 TOML 配色。"),
                )
            })
            .when_some(self.theme_notice.clone(), |el, (msg, is_err)| {
                el.child(notice(theme, "theme", msg, is_err).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.theme_notice = None;
                        cx.notify();
                    }),
                ))
            })
    }

    fn render_font_settings(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let current = self.settings.font_family.clone();
        let fonts = self.mono_font_options.clone().into_iter().enumerate();
        let fonts = fonts
            .map(|(i, font)| {
                let is_chosen = font.family.eq_ignore_ascii_case(&current)
                    || font.label.eq_ignore_ascii_case(&current);
                self.render_font_tile(i, font, is_chosen, cx)
            })
            .collect::<Vec<_>>();
        ui::card(theme)
            .child(ui::card_title(theme, "等宽字体").child(ui::row_action(
                theme,
                "refresh-fonts-btn",
                "重新扫描系统字体",
                cx.listener(|this, _, window, cx| this.refresh_mono_fonts(window, cx)),
            )))
            .child(
                div()
                    .grid()
                    .grid_cols(columns_for(width, 3, 250.0))
                    .gap_2()
                    .children(fonts),
            )
    }

    fn render_font_tile(
        &self,
        i: usize,
        font: FontOption,
        is_chosen: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let (family, label, installed) = (font.family.clone(), font.label.clone(), font.installed);
        let cask = font.brew_cask.filter(|_| cfg!(target_os = "macos"));
        let state = match (installed, cask) {
            (true, _) => None,
            (false, Some(cask)) => Some(
                ui::row_action(
                    theme,
                    format!("copy-brew-font-{i}"),
                    "复制安装命令",
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.copy_text(
                            format!("brew install --cask {cask}"),
                            "已复制安装命令，装好后点「重新扫描系统字体」",
                            cx,
                        );
                    }),
                )
                .into_any_element(),
            ),
            (false, None) => Some(small_note(theme).child("未安装").into_any_element()),
        };
        wide_choice(theme, ("font-choice", i), is_chosen)
            .h(px(36.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    // The terminal would fall back to a font that is not monospaced.
                    if installed {
                        this.update_settings(|s| s.font_family = family.clone(), cx);
                        return;
                    }
                    let hint = match cask {
                        Some(cask) => format!(
                            "还没有安装 {label}。运行 brew install --cask {cask}，再点「重新扫描系统字体」"
                        ),
                        None => format!("还没有安装 {label}，装好后点「重新扫描系统字体」"),
                    };
                    this.show_toast(hint, cx);
                }),
            )
            .when(!installed, |el| el.text_color(theme.text_muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(installed, |el| el.font_family(font.family.clone()))
                    .child(font.label),
            )
            .children(state)
            .when(is_chosen, |el| el.child(ui::check_mark(theme)))
    }

    fn render_type_settings(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let s = &self.settings;
        let line_heights = [
            (1.30f32, "紧凑 1.3×"),
            (1.48, "标准 1.48×"),
            (1.65, "宽松 1.65×"),
            (1.80, "舒展 1.8×"),
        ];
        let line_heights = line_heights
            .into_iter()
            .enumerate()
            .map(|(i, (ratio, label))| {
                option(
                    theme,
                    ("line-height", i),
                    label,
                    (s.line_height_ratio - ratio).abs() < 0.05,
                    cx.listener(move |this, _, _, cx| {
                        this.update_settings(|s| s.line_height_ratio = ratio, cx);
                    }),
                )
            });
        card(theme, "字号与行高")
            .child(line(
                theme,
                "字体大小",
                None,
                ui::stepper(
                    theme,
                    "font-size",
                    format!("{} px", s.font_size),
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(|s| s.font_size -= 0.5, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(|s| s.font_size += 0.5, cx);
                    }),
                ),
            ))
            .child(line(
                theme,
                "行高倍率",
                None,
                options().children(line_heights.collect::<Vec<_>>()),
            ))
            .when(cfg!(target_os = "macos"), |el| {
                el.child(switch_line(
                    theme,
                    "opt-crisp-font",
                    "高清锐利字体渲染",
                    Some("关闭 macOS 的字体平滑，笔画更细更锐利，重新启动后生效"),
                    s.crisp_font_rendering,
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(
                            |st| st.crisp_font_rendering = !st.crisp_font_rendering,
                            cx,
                        );
                    }),
                ))
            })
    }

    fn render_wallpaper_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let bg = &self.settings.background;
        let (mode, scope) = (bg.mode, bg.scope);
        let file = |path: &str| match path.trim() {
            "" => None,
            path => Some(short_file_name(path)),
        };
        let percent = |ratio: f32| format!("{:.0}%", ratio * 100.0);

        let mut part =
            card(theme, "背景与壁纸").child(ui::tiles().children(BackgroundMode::ALL.map(|m| {
                ui::tile(
                    theme,
                    ("bg-mode", m as usize),
                    None,
                    m.label(),
                    mode == m,
                    cx.listener(move |this, _, _, cx| {
                        this.update_settings(|st| st.background.mode = m, cx);
                    }),
                )
            })));

        if mode == BackgroundMode::Image {
            // The number says which of the images it is: for both looks, light, dark.
            let images = match bg.separate_by_appearance {
                false => vec![("图片", 0u8, file(&bg.image_path))],
                true => vec![
                    ("浅色时的图片", 1, file(&bg.light_image_path)),
                    ("深色时的图片", 2, file(&bg.dark_image_path)),
                ],
            };
            for (title, which, name) in images {
                let has_image = name.is_some();
                let note = match (self.wallpaper_loading, name) {
                    (true, _) => "正在读取…".to_string(),
                    (false, Some(name)) => name,
                    (false, None) => "未选择".to_string(),
                };
                part = part.child(line(
                    theme,
                    title,
                    None,
                    div()
                        .flex()
                        .items_center()
                        .min_w_0()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .max_w(px(220.0))
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(note),
                        )
                        .when(has_image, |el| {
                            el.child(ui::secondary_btn(
                                theme,
                                format!("wp-clear-{which}"),
                                "清除",
                                cx.listener(move |this, _, _, cx| {
                                    this.clear_wallpaper_image(which, cx);
                                }),
                            ))
                        })
                        .child(ui::secondary_btn(
                            theme,
                            format!("wp-pick-{which}"),
                            "选择…",
                            cx.listener(move |this, _, _, cx| {
                                this.prompt_choose_wallpaper_image(which, cx);
                            }),
                        )),
                ));
            }
            part = part
                .when_some(self.wallpaper_error.clone(), |el, err| {
                    el.child(ui::error_strip(theme, err))
                })
                .child(switch_line(
                    theme,
                    "wp-separate-appearance",
                    "浅色和深色用不同的图片",
                    None,
                    bg.separate_by_appearance,
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(
                            |st| {
                                st.background.separate_by_appearance =
                                    !st.background.separate_by_appearance
                            },
                            cx,
                        );
                    }),
                ))
                .child(line(
                    theme,
                    "填充方式",
                    None,
                    options().children(WallpaperFit::ALL.map(|fit| {
                        option(
                            theme,
                            ("wp-fit", fit as usize),
                            fit.label(),
                            bg.fit == fit,
                            cx.listener(move |this, _, _, cx| {
                                this.update_settings(|st| st.background.fit = fit, cx);
                            }),
                        )
                    })),
                ))
                .child(line(
                    theme,
                    "模糊",
                    None,
                    ui::stepper(
                        theme,
                        "wp-blur",
                        format!("{}", bg.blur_radius),
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| {
                                    st.background.blur_radius =
                                        st.background.blur_radius.saturating_sub(2)
                                },
                                cx,
                            );
                        }),
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| {
                                    st.background.blur_radius =
                                        (st.background.blur_radius + 2).min(28)
                                },
                                cx,
                            );
                        }),
                    ),
                ));
        } else if mode == BackgroundMode::Gradient {
            let presets = GRADIENT_PRESETS.iter().enumerate().map(|(idx, preset)| {
                let is_chosen = bg.gradient_preset == preset.id;
                let stops = match theme.is_light {
                    true => preset.light_stops,
                    false => preset.dark_stops,
                };
                let id = preset.id;
                wide_choice(theme, ("wp-grad", idx), is_chosen)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.update_settings(
                                |st| st.background.gradient_preset = id.to_string(),
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .w(px(30.0))
                            .h(px(14.0))
                            .rounded(px(3.0))
                            .overflow_hidden()
                            .border_1()
                            .border_color(theme.border_subtle)
                            .children([0, 1, 2].map(|i| {
                                let (r, g, b) = stops[i];
                                let color = (r as u32) << 16 | (g as u32) << 8 | b as u32;
                                div().flex_1().h_full().bg(rgb(color))
                            })),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(preset.name))
            });
            part = part.child(div().grid().grid_cols(4).gap_2().children(presets));
        }

        if mode == BackgroundMode::Solid {
            return part;
        }
        part.child(line(
            theme,
            "背景可见度",
            None,
            ui::stepper(
                theme,
                "wp-opacity",
                percent(bg.opacity),
                cx.listener(|this, _, _, cx| {
                    this.update_settings(
                        |st| {
                            st.background.opacity = (st.background.opacity - 0.05).clamp(0.10, 0.90)
                        },
                        cx,
                    );
                }),
                cx.listener(|this, _, _, cx| {
                    this.update_settings(
                        |st| {
                            st.background.opacity = (st.background.opacity + 0.05).clamp(0.10, 0.90)
                        },
                        cx,
                    );
                }),
            ),
        ))
        .child(line(
            theme,
            "作用范围",
            None,
            options().children(WallpaperScope::ALL.map(|sc| {
                option(
                    theme,
                    ("wp-scope", sc as usize),
                    sc.label(),
                    scope == sc,
                    cx.listener(move |this, _, _, cx| {
                        this.update_settings(|st| st.background.scope = sc, cx);
                    }),
                )
            })),
        ))
        .when(scope == WallpaperScope::FullWindow, |el| {
            el.child(line(
                theme,
                "侧栏和面板的不透明度",
                None,
                ui::stepper(
                    theme,
                    "wp-panel",
                    percent(bg.panel_opacity),
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(
                            |st| {
                                st.background.panel_opacity =
                                    (st.background.panel_opacity - 0.05).clamp(0.50, 0.95)
                            },
                            cx,
                        );
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(
                            |st| {
                                st.background.panel_opacity =
                                    (st.background.panel_opacity + 0.05).clamp(0.50, 0.95)
                            },
                            cx,
                        );
                    }),
                ),
            ))
        })
    }

    // ---------------------------------------------------------------------------------------------
    // Windows, terminal, SSH and monitor
    // ---------------------------------------------------------------------------------------------

    fn render_window_settings(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let columns = match columns_for(width, 4, 135.0) {
            4 => 4,
            _ => 2,
        };
        let note = small_note(theme).child(self.start_page_note());
        let places = self.render_window_list_tiles(cx);
        let parts = self.render_start_part_tiles(columns, cx);
        page()
            .child(card(theme, "打开的窗口").child(places.max_w(px(tiles_max_w(2)))))
            .child(
                ui::card(theme)
                    .child(ui::card_title(theme, "新窗口首页").child(note))
                    .child(parts.max_w(px(tiles_max_w(4)))),
            )
    }

    fn render_terminal_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let s = &self.settings;
        let shells = self
            .available_shells
            .iter()
            .map(|sh| (sh.label.clone(), sh.path.clone()));
        let shells = std::iter::once(("自动检测".into(), String::new())).chain(shells);
        let shells = shells
            .enumerate()
            .map(|(i, (label, path))| {
                option(
                    theme,
                    ("shell", i),
                    label,
                    s.default_shell.trim() == path,
                    cx.listener(move |this, _, _, cx| {
                        this.update_settings(|st| st.default_shell = path.clone(), cx);
                    }),
                )
            })
            .collect::<Vec<_>>();
        let cursors = CursorStyleSetting::ALL.map(|style| {
            option(
                theme,
                ("cursor-style", style as usize),
                style.label(),
                s.cursor_style == style,
                cx.listener(move |this, _, _, cx| {
                    this.update_settings(|st| st.cursor_style = style, cx);
                }),
            )
        });
        let notices = [0u64, 10, 15, 30].map(|secs| {
            option(
                theme,
                ("notify-after", secs as usize),
                match secs {
                    0 => "关闭".to_string(),
                    secs => format!("≥ {secs} 秒"),
                },
                s.notify_long_command_secs == secs,
                cx.listener(move |this, _, _, cx| {
                    this.update_settings(|st| st.notify_long_command_secs = secs, cx);
                }),
            )
        });

        page()
            .child(
                card(theme, "终端")
                    .child(line(theme, "默认 Shell", None, options().children(shells)))
                    .child(line(
                        theme,
                        "终端光标样式",
                        None,
                        options().children(cursors),
                    ))
                    .child(line(
                        theme,
                        "后台长命令完成桌面通知",
                        Some("只在窗口不在前面、并且命令跑得够久时".into()),
                        options().children(notices),
                    )),
            )
            .child(
                card(theme, "编辑与补全")
                    .child(switch_line(
                        theme,
                        "opt-default-classic",
                        "新窗口默认使用经典模式",
                        Some("不分命令块，连续输出"),
                        s.default_classic_mode,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.default_classic_mode = !st.default_classic_mode,
                                cx,
                            );
                        }),
                    ))
                    .child(switch_line(
                        theme,
                        "opt-vim-mode",
                        "启用编辑器 Vim 模式",
                        None,
                        self.vim_mode_global,
                        cx.listener(|this, _, _, cx| this.toggle_vim_mode(cx)),
                    ))
                    .child(switch_line(
                        theme,
                        "opt-inline-sugg",
                        "行内灰色补全建议",
                        Some("按 → 采用"),
                        s.inline_suggestions,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.inline_suggestions = !st.inline_suggestions,
                                cx,
                            );
                        }),
                    ))
                    .child(switch_line(
                        theme,
                        "opt-cmd-valid",
                        "命令拼写检测（红虚线下划线）",
                        None,
                        s.command_validation,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.command_validation = !st.command_validation,
                                cx,
                            );
                        }),
                    ))
                    .child(switch_line(
                        theme,
                        "opt-block-dur",
                        "块标题栏显示命令耗时",
                        None,
                        s.show_block_duration,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.show_block_duration = !st.show_block_duration,
                                cx,
                            );
                        }),
                    )),
            )
    }

    fn render_ssh_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let s = &self.settings;
        let (passwords, totp) = vault_counts();
        let path = shorten_path(&vault_path().display().to_string());
        let (state, color, vault_buttons) = match vault_status() {
            VaultStatus::Unprotected => (
                "尚未设置主密码（当前本机默认加密保存）",
                theme.accent_warp,
                vec![ui::primary_icon_btn(
                    theme,
                    "vault-set-master-btn",
                    Icons::KEY,
                    "设置主密码",
                    cx.listener(|this, _, _, cx| {
                        this.open_vault_modal(VaultModalKind::SetMasterPassword, cx);
                    }),
                )],
            ),
            VaultStatus::Unlocked => (
                "主密码已启用 · 当前已解锁",
                theme.accent_green,
                vec![
                    ui::secondary_icon_btn(
                        theme,
                        "vault-change-master-btn",
                        Icons::KEY,
                        "修改主密码",
                        cx.listener(|this, _, _, cx| {
                            this.open_vault_modal(VaultModalKind::ChangeMasterPassword, cx);
                        }),
                    ),
                    ui::secondary_icon_btn(
                        theme,
                        "vault-lock-now-btn",
                        Icons::LOCK,
                        "立即锁定",
                        cx.listener(|this, _, _, cx| this.lock_local_vault(cx)),
                    ),
                ],
            ),
            VaultStatus::Locked => (
                "主密码已启用 · 当前已锁定",
                theme.accent_yellow,
                vec![ui::primary_icon_btn(
                    theme,
                    "vault-unlock-btn",
                    Icons::LOCK,
                    "输入主密码解锁",
                    cx.listener(|this, _, _, cx| {
                        let kind = VaultModalKind::Unlock {
                            pending_connect: None,
                            hint: None,
                        };
                        this.open_vault_modal(kind, cx);
                    }),
                )],
            ),
        };

        page()
            .child(
                card(theme, "密码保险库")
                    .child(status_box(
                        theme,
                        color,
                        theme.border_subtle,
                        state,
                        format!("已存 {passwords} 条密码 · {totp} 条 TOTP · {path}"),
                        buttons(vault_buttons),
                    ))
                    .child(line(
                        theme,
                        "加密备份 (.mtvault.json)",
                        Some("主机、分组和密码，加密保存成一个文件".into()),
                        buttons(vec![
                            ui::secondary_icon_btn(
                                theme,
                                "settings-vault-import",
                                Icons::DOWNLOAD,
                                "导入加密备份",
                                cx.listener(|this, _, _, cx| this.prompt_import_ssh_hosts(cx)),
                            ),
                            ui::primary_icon_btn(
                                theme,
                                "settings-vault-export",
                                Icons::UPLOAD,
                                "导出加密备份 (含密码)",
                                cx.listener(|this, _, _, cx| {
                                    this.prompt_export_encrypted_backup(cx);
                                }),
                            ),
                        ]),
                    ))
                    .when_some(self.vault_notice.clone(), |el, (msg, is_err)| {
                        el.child(notice(theme, "vault", msg, is_err).on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.vault_notice = None;
                                cx.notify();
                            }),
                        ))
                    }),
            )
            .child(
                card(theme, "SSH 与 SFTP")
                    .child(switch_line(
                        theme,
                        "opt-ssh-warpify",
                        "SSH 自动启用远程块模式 (Auto-Warpify)",
                        Some("同时开启远程补全，需要 bash 或 zsh"),
                        s.ssh_auto_warpify,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.ssh_auto_warpify = !st.ssh_auto_warpify,
                                cx,
                            );
                        }),
                    ))
                    .child(switch_line(
                        theme,
                        "opt-sftp-on-connect",
                        "连接后自动打开 SFTP 面板",
                        None,
                        s.sftp_open_on_connect,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.sftp_open_on_connect = !st.sftp_open_on_connect,
                                cx,
                            );
                        }),
                    ))
                    .child(switch_line(
                        theme,
                        "opt-sftp-follow",
                        "SFTP 文件浏览器自动跟随终端 cd",
                        None,
                        s.sftp_follow_cwd,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(|st| st.sftp_follow_cwd = !st.sftp_follow_cwd, cx);
                        }),
                    ))
                    .child(switch_line(
                        theme,
                        "auto-reconn-toggle",
                        "断线后持续保活并自动重新连接（回到原目录）",
                        Some("双层心跳巡检；合盖、换网络或长时断网后持续自动重连"),
                        s.ssh_auto_reconnect,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.ssh_auto_reconnect = !st.ssh_auto_reconnect,
                                cx,
                            );
                        }),
                    ))
                    .child(switch_line(
                        theme,
                        "opt-prod-guard",
                        "生产分组高危命令二次确认",
                        Some("rm -rf 这类命令和上传文件；同时发送到多台时，只读命令以外都会确认"),
                        s.prod_safety_guard,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.prod_safety_guard = !st.prod_safety_guard,
                                cx,
                            );
                        }),
                    )),
            )
            .child(
                card(theme, "快捷入口").child(
                    div()
                        .flex()
                        .gap_2()
                        .child(ui::primary_icon_btn(
                            theme,
                            "settings-open-hosts",
                            Icons::SERVER,
                            "SSH 主机管理",
                            cx.listener(|this, _, _, cx| this.open_ssh_manager_page(None, cx)),
                        ))
                        .child(ui::secondary_icon_btn(
                            theme,
                            "settings-open-keys",
                            Icons::KEY,
                            "密钥与 Agent 管理",
                            cx.listener(|this, _, _, cx| {
                                this.show_settings(SettingsCategory::Keys, cx);
                            }),
                        )),
                ),
            )
    }

    fn render_monitor_settings(
        &self,
        width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let s = &self.settings;
        let is_on = s.show_ssh_telemetry;
        // The five places stand in one line and get narrow along with the window.
        let has_room = width - 2.0 * ui::CARD_PADDING >= 700.0;
        let places = MonitorPlace::ALL.map(|place| {
            let is_chosen = s.monitor_place == place;
            let label = match has_room && place == MonitorPlace::default() {
                true => format!("{}（默认）", place.label()),
                false => place.label().to_string(),
            };
            picture_tile(
                theme,
                ("monitor-place", place as usize),
                is_chosen,
                window_with_picture(theme, s.window_list, place),
                label,
                cx.listener(move |this, _, _, cx| {
                    this.update_settings(
                        |st| {
                            st.monitor_place = place;
                            st.show_ssh_telemetry = true;
                        },
                        cx,
                    );
                }),
            )
        });
        let figures = MonitorFigure::ALL.map(|figure| {
            let is_shown = s.monitor_figures.contains(&figure);
            ui::chip(theme, ("monitor-figure", figure as usize), is_shown)
                .h(px(29.0))
                .px(px(11.0))
                .text_size(px(12.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.update_settings(|st| toggle(&mut st.monitor_figures, figure), cx);
                    }),
                )
                .when(is_shown, |el| {
                    el.child(icon(Icons::CHECK, px(11.0), theme.accent_warp))
                })
                .child(figure.label())
        });
        let ways = [
            (false, Icons::LAYERS, "在缩略图原地展开，点别处收起"),
            (true, Icons::PIN, "固定在窗口右侧"),
        ];
        let ways = ways.map(|(is_docked, svg, label)| {
            ui::tile(
                theme,
                ("monitor-dock", is_docked as usize),
                Some(svg),
                label,
                s.monitor_docked == is_docked,
                cx.listener(move |this, _, _, cx| {
                    this.update_settings(|st| st.monitor_docked = is_docked, cx);
                }),
            )
            .h(px(33.0))
        });

        page()
            .child(
                ui::card(theme)
                    .child(
                        ui::card_title(theme, "监控缩略图")
                            .child(small_note(theme).child("连接 SSH 后自动出现"))
                            .child(ui::toggle_switch(
                                theme,
                                "monitor-picture-toggle",
                                is_on,
                                cx.listener(|this, _, _, cx| {
                                    this.update_settings(
                                        |st| st.show_ssh_telemetry = !st.show_ssh_telemetry,
                                        cx,
                                    );
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(9.0))
                            .opacity(if is_on { 1.0 } else { 0.45 })
                            .children(places),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .child("也可以直接按住缩略图，拖到别的位置"),
                    )
                    .child(labeled_chips(theme, "缩略图里显示").children(figures)),
            )
            .child(
                card(theme, "点开后的详情")
                    .child(ui::tiles().children(ways))
                    .child(self.render_monitor_order(cx)),
            )
    }

    /// The parts of the details in their order, to be dragged.
    fn render_monitor_order(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let order = self.settings.monitor_order.clone();
        let is_default = order == MonitorSection::ALL;
        let sections = order.into_iter().enumerate().map(|(at, section)| {
            ui::chip(theme, ("monitor-section", at), false)
                .h(px(29.0))
                .px(px(11.0))
                .text_size(px(12.0))
                .cursor_grab()
                .on_drag(DraggedSection(at), move |_, _, _, cx| {
                    cx.new(|_| DragGhost::new(section.label(), theme))
                })
                .drag_over::<DraggedSection>(move |style, _, _, _| {
                    style.bg(theme.chosen_bg).border_color(theme.accent_warp)
                })
                .on_drop(cx.listener(move |this, from: &DraggedSection, _, cx| {
                    this.move_monitor_section(from.0, at, cx);
                }))
                .child(icon(Icons::GRIP, px(12.0), theme.text_muted))
                .child(section.label())
        });
        labeled_chips(theme, "内容和顺序")
            .children(sections.collect::<Vec<_>>())
            .child(
                small_note(theme)
                    .pl_1()
                    .child("拖动调整先后，没有 GPU 的主机不显示那一项"),
            )
            .when(!is_default, |el| {
                el.child(ui::row_action(
                    theme,
                    "monitor-order-reset",
                    "恢复默认",
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(
                            |st| st.monitor_order = MonitorSection::ALL.to_vec(),
                            cx,
                        );
                    }),
                ))
            })
    }

    fn move_monitor_section(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        self.update_settings(
            |st| {
                if from < st.monitor_order.len() && to < st.monitor_order.len() {
                    let section = st.monitor_order.remove(from);
                    st.monitor_order.insert(to, section);
                }
            },
            cx,
        );
    }

    // ---------------------------------------------------------------------------------------------
    // Keys, programs, shortcuts and records
    // ---------------------------------------------------------------------------------------------

    fn render_keys_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let agent = &self.ssh_agent_snapshot;
        let chosen_socket = self.settings.ssh_agent_socket.trim();
        let hosts = self.host_store.read().all_hosts();

        let state = if self.ssh_agent_loading {
            "正在检测 SSH Agent…".to_string()
        } else if agent.connected {
            format!("SSH Agent 已连接 · {} 把密钥", agent.keys.len())
        } else {
            "SSH Agent 未连接".to_string()
        };
        let socket = agent.socket_path.clone().or_else(|| agent.error.clone());
        let sockets = self.known_agent_sockets.clone().into_iter().enumerate();
        let sockets = sockets
            .map(|(i, socket)| {
                let is_chosen = chosen_socket == socket.path;
                let path = socket.path.clone();
                wide_choice(theme, ("agent-preset", i), is_chosen)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.ssh_agent_socket_focused = false;
                            this.apply_ssh_agent_socket(path.clone(), cx);
                        }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(socket.label))
                    .when(!socket.available, |el| {
                        el.child(small_note(theme).child("没有运行"))
                    })
                    .when(is_chosen, |el| el.child(ui::check_mark(theme)))
            })
            .collect::<Vec<_>>();
        let loaded = agent
            .keys
            .iter()
            .enumerate()
            .map(|(i, key)| {
                let (copy, unload) = (
                    key.public_key_openssh.clone(),
                    key.public_key_openssh.clone(),
                );
                let name = match key.comment.is_empty() {
                    true => "未命名".to_string(),
                    false => key.comment.clone(),
                };
                boxed_row(theme)
                    .child(icon(Icons::KEY, px(13.0), theme.chosen_text))
                    .child(named(
                        theme,
                        name,
                        format!("{} · {}", key.algorithm, key.fingerprint),
                    ))
                    .child(ui::row_action(
                        theme,
                        format!("agent-copy-pub-{i}"),
                        "复制公钥",
                        cx.listener(move |this, _, _, cx| {
                            this.copy_text(copy.clone(), "已复制公钥", cx);
                        }),
                    ))
                    .child(ui::row_action(
                        theme,
                        format!("agent-rm-{i}"),
                        "移除",
                        cx.listener(move |this, _, _, cx| {
                            this.agent_unload_key(unload.clone(), cx)
                        }),
                    ))
            })
            .collect::<Vec<_>>();

        let keys = self.managed_ssh_keys.clone();
        let no_keys = keys.is_empty();
        let keys = keys
            .into_iter()
            .enumerate()
            .map(|(i, key)| {
                let used_by = hosts
                    .iter()
                    .filter_map(|host| host.identity_file.as_deref())
                    .filter(|path| term_ssh::expand_tilde_path(path) == key.private_path)
                    .count();
                self.render_key_row(i, key, used_by, cx)
            })
            .collect::<Vec<_>>();

        let (state_color, state_edge) = match agent.connected {
            true => (theme.accent_green, theme.accent_green),
            false => (theme.text_muted, theme.border_subtle),
        };
        let count = self.managed_ssh_keys.len();

        page()
            .when_some(self.keys_notice.clone(), |el, (msg, is_err)| {
                el.child(notice(theme, "keys", msg, is_err).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.keys_notice = None;
                        cx.notify();
                    }),
                ))
            })
            .child(
                card(theme, "SSH Agent")
                    .child(status_box(
                        theme,
                        state_color,
                        state_edge,
                        state,
                        socket.unwrap_or_else(|| {
                            if cfg!(windows) {
                                "未检测到 OpenSSH Agent 或 Pageant"
                            } else {
                                "没有找到 SSH_AUTH_SOCK"
                            }
                            .to_string()
                        }),
                        buttons(
                            [
                                (agent.connected && !agent.keys.is_empty()).then(|| {
                                    ui::secondary_icon_btn(
                                        theme,
                                        "agent-clear-all-btn",
                                        Icons::TRASH,
                                        "清空 Agent",
                                        cx.listener(|this, _, _, cx| this.agent_clear_all_keys(cx)),
                                    )
                                }),
                                Some(ui::secondary_icon_btn(
                                    theme,
                                    "agent-refresh-btn",
                                    Icons::REFRESH,
                                    "刷新",
                                    cx.listener(|this, _, _, cx| {
                                        this.refresh_ssh_agent_and_keys(cx);
                                    }),
                                )),
                            ]
                            .into_iter()
                            .flatten()
                            .collect(),
                        ),
                    ))
                    .children(loaded)
                    .child(ui::caption(theme, "使用哪个 Agent"))
                    .child(
                        div()
                            .grid()
                            .grid_cols(2)
                            .gap_2()
                            .mt(px(-6.0))
                            .children(sockets),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                ui::input_box(theme, self.ssh_agent_socket_focused)
                                    .id("agent-sock-input")
                                    .flex_1()
                                    .font_family(mono)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.mcp_port_focused = false;
                                            this.ssh_agent_socket_focused = true;
                                            this.ssh_manager.search_focused = false;
                                            cx.notify();
                                        }),
                                    )
                                    .child(self.render_field(
                                        Field::AgentSocket,
                                        &self.ssh_agent_socket_draft,
                                        if cfg!(windows) {
                                            "自定义命名管道路径（留空自动检测 OpenSSH Agent / Pageant）"
                                        } else {
                                            "自定义 Agent Socket 路径（留空使用 SSH_AUTH_SOCK）"
                                        },
                                        14.0,
                                        cx,
                                    )),
                            )
                            .child(ui::secondary_icon_btn(
                                theme,
                                "agent-sock-apply",
                                Icons::CHECK,
                                "应用",
                                cx.listener(|this, _, _, cx| {
                                    let path = this.ssh_agent_socket_draft.clone();
                                    this.ssh_agent_socket_focused = false;
                                    this.apply_ssh_agent_socket(path, cx);
                                }),
                            )),
                    )
                    .child(switch_line(
                        theme,
                        "opt-forward-agent-default",
                        "SSH 连接默认开启 Agent 转发 (ForwardAgent / -A)",
                        None,
                        self.settings.ssh_forward_agent_default,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |st| st.ssh_forward_agent_default = !st.ssh_forward_agent_default,
                                cx,
                            );
                        }),
                    )),
            )
            .child(
                card(theme, "SSH 密钥管理")
                    .child(line(
                        theme,
                        "~/.ssh",
                        Some(format!("共 {count} 把密钥").into()),
                        buttons(vec![
                            ui::secondary_icon_btn(
                                theme,
                                "keys-import-file",
                                Icons::DOWNLOAD,
                                "导入文件",
                                cx.listener(|this, _, _, cx| this.prompt_import_key_file(cx)),
                            ),
                            ui::secondary_icon_btn(
                                theme,
                                "keys-import-pem",
                                Icons::CLIPBOARD_TEXT,
                                "粘贴私钥",
                                cx.listener(|this, _, _, cx| this.open_import_key_pem_modal(cx)),
                            ),
                            ui::primary_icon_btn(
                                theme,
                                "keys-generate-btn",
                                Icons::PLUS,
                                "生成密钥",
                                cx.listener(|this, _, _, cx| this.open_generate_key_modal(cx)),
                            ),
                        ]),
                    ))
                    .when(!no_keys, |el| {
                        el.child(div().flex().flex_col().gap_2().children(keys))
                    })
                    .when(no_keys, |el| {
                        el.child(
                            small_note(theme).child(
                                "~/.ssh 中没有找到私钥，可以点上方「生成密钥」或「导入文件」。",
                            ),
                        )
                    }),
            )
    }

    fn render_key_row(
        &self,
        i: usize,
        key: ManagedSshKey,
        used_by: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mut facts = vec![key.algorithm.clone()];
        if key.encrypted {
            facts.push(match key.has_saved_passphrase {
                true => "口令已保存".into(),
                false => "有口令".into(),
            });
        }
        if key.loaded_in_agent {
            facts.push("在 Agent 中".into());
        }
        if used_by > 0 {
            facts.push(format!("{used_by} 台主机在用"));
        }
        facts.push(match key.fingerprint.is_empty() {
            true => key.display_path(),
            false => key.fingerprint.clone(),
        });

        let has_public = !key.public_key_openssh.is_empty();
        let (copy, unload) = (
            key.public_key_openssh.clone(),
            key.public_key_openssh.clone(),
        );
        let (load_name, load_path) = (key.name.clone(), key.private_path.clone());
        let (is_encrypted, has_passphrase) = (key.encrypted, key.has_saved_passphrase);
        let (delete_name, delete_path) = (key.name.clone(), key.private_path.clone());
        let deployed = key.clone();
        boxed_row(theme)
            .child(icon(Icons::KEY, px(13.0), theme.chosen_text))
            .child(named(theme, key.name.clone(), facts.join(" · ")))
            .when(!key.loaded_in_agent, |el| {
                el.child(ui::row_action(
                    theme,
                    format!("key-agent-add-{i}"),
                    "加载到 Agent",
                    cx.listener(move |this, _, _, cx| {
                        this.agent_load_key(
                            load_name.clone(),
                            load_path.clone(),
                            is_encrypted,
                            has_passphrase,
                            cx,
                        );
                    }),
                ))
            })
            .when(key.loaded_in_agent && has_public, |el| {
                el.child(ui::row_action(
                    theme,
                    format!("key-agent-rm-{i}"),
                    "从 Agent 移除",
                    cx.listener(move |this, _, _, cx| this.agent_unload_key(unload.clone(), cx)),
                ))
            })
            .when(has_public, |el| {
                el.child(ui::row_action(
                    theme,
                    format!("key-copy-pub-{i}"),
                    "复制公钥",
                    cx.listener(move |this, _, _, cx| {
                        this.copy_text(copy.clone(), "已复制公钥", cx);
                    }),
                ))
                .child(ui::row_action(
                    theme,
                    format!("key-deploy-{i}"),
                    "部署到主机",
                    cx.listener(move |this, _, _, cx| this.open_deploy_key_modal(&deployed, cx)),
                ))
            })
            .child(ui::row_action(
                theme,
                format!("key-delete-{i}"),
                "删除",
                cx.listener(move |this, _, _, cx| {
                    this.ask_first(
                        ConfirmState::ssh_key(delete_name.clone(), delete_path.clone()),
                        cx,
                    );
                }),
            ))
    }

    fn render_mcp_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let mcp = &self.settings.mcp;
        let hosted_elsewhere = mcp.enabled
            && self.mcp_server.is_none()
            && self.mcp_server_error.is_none()
            && self
                .shared
                .mcp_started
                .load(std::sync::atomic::Ordering::Relaxed);
        let is_running = self.mcp_server.is_some() || hosted_elsewhere;
        let (state, color, edge) = match (is_running, mcp.enabled) {
            (true, _) => (
                format!("运行中 · {}", mcp.endpoint_url()),
                theme.accent_green,
                theme.accent_green,
            ),
            (false, true) => (
                "没有启动，端口可能被占用".to_string(),
                theme.accent_red,
                theme.accent_red,
            ),
            (false, false) => (
                "MCP 服务已关闭".to_string(),
                theme.text_muted,
                theme.border_subtle,
            ),
        };
        let http_json = mcp.http_client_json();
        let stdio_json = mcp.stdio_client_json(std::env::current_exe().ok().as_deref());
        let http_copy = http_json.clone();

        let policies = McpSecurityPolicy::ALL.map(|policy| {
            let is_chosen = mcp.policy == policy;
            let is_full = policy == McpSecurityPolicy::FullAccess;
            ui::wide_tile(
                theme,
                ("mcp-policy", policy as usize),
                // Nothing stands between a program and the hosts any more.
                div()
                    .when(is_full, |el| el.text_color(theme.accent_red))
                    .child(policy.label()),
                policy.description(),
                is_chosen,
                cx.listener(move |this, _, _, cx| match is_full && !is_chosen {
                    true => this.ask_first(ConfirmState::mcp_full_access(), cx),
                    false => this.set_mcp_policy(policy, cx),
                }),
            )
        });
        let groups = self
            .host_store
            .read()
            .groups()
            .to_vec()
            .into_iter()
            .enumerate();
        let groups = groups
            .map(|(i, group)| {
                let is_allowed = mcp.allowed_groups.contains(&group.name);
                let name = group.name.clone();
                let label = match group.is_production {
                    true => format!("{} (生产)", group.display_breadcrumb()),
                    false => group.display_breadcrumb(),
                };
                let chip = ui::chip(theme, ("mcp-allow-group", i), is_allowed)
                    .h(px(29.0))
                    .px(px(11.0))
                    .text_size(px(12.0))
                    .when(is_allowed, |el| {
                        el.child(icon(Icons::CHECK, px(11.0), theme.accent_warp))
                    })
                    .child(label);
                chip.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.update_settings(
                            |s| {
                                let allowed = &mut s.mcp.allowed_groups;
                                match allowed.iter().position(|other| *other == name) {
                                    Some(at) => drop(allowed.remove(at)),
                                    None => allowed.push(name.clone()),
                                }
                            },
                            cx,
                        );
                        *this.mcp_config.write() = this.settings.mcp.clone();
                    }),
                )
            })
            .collect::<Vec<_>>();
        let calls = self.mcp_bridge.audit_log.read().clone();
        let no_calls = calls.is_empty();
        let calls = calls.into_iter().take(25).map(|call| {
            let color = match call.status {
                McpAuditStatus::Allowed | McpAuditStatus::Approved => theme.text_muted,
                McpAuditStatus::Denied => theme.accent_red,
                McpAuditStatus::Error => theme.accent_yellow,
            };
            boxed_row(theme)
                .text_size(px(11.5))
                .child(
                    small_note(theme)
                        .flex_shrink_0()
                        .child(call.timestamp.format("%H:%M:%S").to_string()),
                )
                .child(div().flex_shrink_0().child(call.client_name))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(mono.clone())
                        .child(call.tool),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.text_secondary)
                        .child(format!("{} · {}", call.target_host, call.summary)),
                )
                .child(div().flex_shrink_0().text_color(color).child(format!(
                    "{} {}ms",
                    call.status.label(),
                    call.duration_ms
                )))
        });

        let about = match (mcp.require_auth, mcp.policy) {
            (true, _) => None,
            (false, McpSecurityPolicy::FullAccess) => Some((
                "没有鉴权又是完全访问：这台电脑上的任何程序现在都能不经询问操作你的主机，建议打开鉴权。",
                theme.accent_red,
            )),
            (false, _) => Some((
                "鉴权已关闭，这台电脑上的任何程序都能调用。",
                theme.accent_yellow,
            )),
        };

        let port = div()
            .flex()
            .items_center()
            .gap_2()
            .child("监听端口 (127.0.0.1)")
            .child(
                ui::input_box(theme, self.mcp_port_focused)
                    .id("mcp-port-input")
                    .w(px(88.0))
                    .font_family(mono.clone())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.mcp_port_focused = true;
                            this.ssh_manager.search_focused = false;
                            cx.notify();
                        }),
                    )
                    .child(self.render_field(Field::McpPort, &self.mcp_port_draft, "", 14.0, cx)),
            )
            .child(ui::secondary_icon_btn(
                theme,
                "mcp-apply-port",
                Icons::CHECK,
                "应用端口",
                cx.listener(|this, _, _, cx| this.apply_mcp_port(cx)),
            ));
        let auth = div()
            .flex()
            .items_center()
            .gap_2()
            .child("Bearer Token 鉴权")
            .child(ui::toggle_switch(
                theme,
                "mcp-auth-toggle",
                mcp.require_auth,
                cx.listener(|this, _, _, cx| {
                    this.update_settings(|s| s.mcp.require_auth = !s.mcp.require_auth, cx);
                    *this.mcp_config.write() = this.settings.mcp.clone();
                }),
            ))
            .child(
                ui::secondary_icon_btn(
                    theme,
                    "mcp-regen-token",
                    Icons::REFRESH,
                    "重置 Token",
                    cx.listener(|this, _, _, cx| {
                        this.update_settings(|s| s.mcp.regenerate_token(), cx);
                        *this.mcp_config.write() = this.settings.mcp.clone();
                        this.show_toast("Token 已重置，请重新复制配置", cx);
                    }),
                )
                .tooltip(make_tooltip("已经接入的工具要重新复制配置", theme)),
            );

        page()
            .child(
                card(theme, "MCP 服务")
                    .child(status_box(
                        theme,
                        color,
                        edge,
                        state,
                        "本地 HTTP 与 Stdio 桥接，供外部客户端连接主机与 SFTP",
                        ui::toggle_switch(
                            theme,
                            "mcp-enable-toggle",
                            mcp.enabled,
                            cx.listener(|this, _, _, cx| {
                                this.update_settings(|s| s.mcp.enabled = !s.mcp.enabled, cx);
                                this.sync_mcp_server(cx);
                            }),
                        ),
                    ))
                    .when_some(self.mcp_server_error.clone(), |el, msg| {
                        el.child(ui::error_strip(theme, msg))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_between()
                            .gap_x_4()
                            .gap_y_3()
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .child(port)
                            .child(auth),
                    )
                    .children(about.map(|(text, color)| {
                        div().text_size(px(12.0)).text_color(color).child(text)
                    })),
            )
            .child(
                card(theme, "安全策略与分组白名单")
                    .child(div().flex().flex_col().gap_2().children(policies))
                    .child(
                        labeled_chips(theme, "白名单分组（在「分组白名单模式」下生效）：")
                            .children(groups),
                    ),
            )
            .child(
                card(theme, "客户端接入配置")
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(ui::primary_icon_btn(
                                theme,
                                "copy-mcp-http-json",
                                Icons::COPY,
                                "复制 Streamable HTTP 配置 JSON",
                                cx.listener(move |this, _, _, cx| {
                                    this.copy_text(http_copy.clone(), "已复制 HTTP 配置 JSON", cx);
                                }),
                            ))
                            .child(ui::secondary_icon_btn(
                                theme,
                                "copy-mcp-stdio-json",
                                Icons::TERMINAL,
                                "复制 Stdio 桥接配置 JSON",
                                cx.listener(move |this, _, _, cx| {
                                    this.copy_text(stdio_json.clone(), "已复制 Stdio 配置 JSON", cx);
                                }),
                            )),
                    )
                    .child(ui::code_block(theme, mono.clone()).child(http_json)),
            )
            .child(
                card(theme, "调用审计日志")
                    .when(!no_calls, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.0))
                                .children(calls.collect::<Vec<_>>()),
                        )
                    })
                    .when(no_calls, |el| {
                        el.child(small_note(theme).child(
                            "还没有调用记录。复制上方配置接入 Claude 或 Cursor 之后，这里会显示它们做了什么。",
                        ))
                    }),
            )
    }

    fn apply_mcp_port(&mut self, cx: &mut Context<Self>) {
        self.mcp_port_focused = false;
        match self.mcp_port_draft.trim().parse::<u16>() {
            Ok(port) if port >= 1024 => {
                self.update_settings(|s| s.mcp.port = port, cx);
                self.sync_mcp_server(cx);
                self.show_toast(format!("MCP 服务已换到端口 {port}"), cx);
            }
            _ => {
                // Put the working port back so the field never lies.
                self.mcp_port_draft = self.settings.mcp.port.to_string();
                self.show_toast("端口要在 1024 到 65535 之间", cx);
            }
        }
    }

    fn render_shortcuts_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let customized = self.settings.shortcuts.customized_count();
        let about = format!(
            "共 {} 项 · 已自定义 {customized} 项",
            ShortcutAction::ALL.len()
        );
        page()
            .child(
                ui::card(theme).child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(icon(Icons::KEYBOARD, px(15.0), theme.accent_warp))
                        .child(named(
                            theme,
                            "自定义全局与终端快捷键",
                            "点击右侧按键录制，退格清空，Esc 取消",
                        ))
                        .child(small_note(theme).child(about))
                        .when(customized > 0, |el| {
                            el.child(ui::secondary_icon_btn(
                                theme,
                                "shortcuts-reset-all",
                                Icons::REFRESH,
                                "全部恢复默认",
                                cx.listener(|this, _, _, cx| {
                                    this.recording_shortcut = None;
                                    this.shortcut_conflict = None;
                                    this.shortcut_notice = None;
                                    this.update_settings(|s| s.shortcuts.reset_all(), cx);
                                    this.show_toast("全部快捷键已恢复默认", cx);
                                }),
                            ))
                        }),
                ),
            )
            .children(ShortcutGroup::ALL.map(|group| {
                let actions = ShortcutAction::ALL.into_iter();
                let rows = actions
                    .filter(|action| action.group() == group)
                    .map(|action| self.render_shortcut_row(action, cx))
                    .collect::<Vec<_>>();
                card(theme, group.title()).gap_2().children(rows)
            }))
    }

    fn render_shortcut_row(
        &self,
        action: ShortcutAction,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let shortcuts = &self.settings.shortcuts;
        let is_recording = self.recording_shortcut == Some(action);
        let is_custom = shortcuts.is_customized(action);
        let is_bound = shortcuts.get(action).is_some();
        let conflict = self.shortcut_conflict.as_ref();
        let is_target = conflict.is_some_and(|(target, ..)| *target == action);
        let conflicts = is_target || conflict.is_some_and(|(.., other)| *other == action);
        // Problems are explained right under the row they belong to: the list is long, and a banner
        // at the top would be scrolled out of sight.
        let problem = self
            .shortcut_notice
            .clone()
            .filter(|(_, is_err)| *is_err && (is_recording || is_target));
        let group: SharedString = format!("shortcut-row-{}", action as usize).into();

        let keys = div()
            .id(("shortcut", action as usize))
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(if cfg!(target_os = "macos") {
                72.0
            } else {
                120.0
            }))
            .h(px(24.0))
            .px_2()
            .rounded(px(5.0))
            .cursor_pointer()
            .text_size(px(12.0))
            .bg(theme.app_bg)
            .border_1()
            .border_color(match (is_recording, conflicts) {
                (true, _) => theme.accent_warp,
                (false, true) => theme.accent_red,
                (false, false) => theme.border_subtle,
            })
            .text_color(match is_bound && !is_recording {
                true => theme.text_command,
                false => theme.text_muted,
            })
            .hover(move |s| s.border_color(theme.accent_warp))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.shortcut_conflict = None;
                    this.shortcut_notice = None;
                    this.recording_shortcut =
                        (this.recording_shortcut != Some(action)).then_some(action);
                    cx.notify();
                }),
            )
            .child(match (is_recording, is_bound) {
                (true, _) => "按下新的组合".to_string(),
                (false, true) => shortcuts.display_label(action),
                (false, false) => "无".to_string(),
            });

        div()
            .text_size(px(12.0))
            .text_color(theme.text_primary)
            .group(group.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().min_w_0().truncate().child(action.label()))
                    .when(is_bound && !is_recording, |el| {
                        el.child(
                            ui::row_action(
                                theme,
                                format!("shortcut-clear-{}", action as usize),
                                "清空",
                                cx.listener(move |this, _, _, cx| {
                                    this.recording_shortcut = None;
                                    this.shortcut_conflict = None;
                                    this.shortcut_notice = None;
                                    this.update_settings(|s| s.shortcuts.set(action, None), cx);
                                }),
                            )
                            .opacity(0.0)
                            .group_hover(group, |s| s.opacity(1.0)),
                        )
                    })
                    .when(is_custom && !is_recording, |el| {
                        el.child(ui::row_action(
                            theme,
                            format!("shortcut-reset-{}", action as usize),
                            "恢复默认",
                            cx.listener(move |this, _, _, cx| {
                                this.recording_shortcut = None;
                                this.shortcut_conflict = None;
                                this.shortcut_notice = None;
                                this.update_settings(|s| s.shortcuts.reset_one(action), cx);
                            }),
                        ))
                    })
                    .child(keys),
            )
            .when_some(problem, |el, (msg, _)| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .pt_1()
                        .child(ui::error_strip(theme, msg))
                        .when(is_target, |el| {
                            el.child(buttons(vec![
                                ui::secondary_btn(
                                    theme,
                                    "shortcut-conflict-keep",
                                    "取消",
                                    cx.listener(|this, _, _, cx| {
                                        this.shortcut_notice = None;
                                        this.shortcut_conflict = None;
                                        cx.notify();
                                    }),
                                ),
                                ui::primary_btn(
                                    theme,
                                    "shortcut-force-override",
                                    "替换",
                                    cx.listener(|this, _, _, cx| {
                                        this.apply_shortcut_conflict_override(cx);
                                    }),
                                ),
                            ]))
                        }),
                )
            })
    }

    fn render_audit_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let s = &self.settings;
        let folder = term_core::audit_dir().to_string_lossy().to_string();
        let folder_label = shorten_path(&folder);
        let is_searching = !self.audit_search.trim().is_empty();
        let entries = self.audit_entries.clone();
        let no_entries = entries.is_empty();
        let entries = entries.into_iter().take(60).map(|entry| {
            let has_failed = entry.exit_code != 0;
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .px_3()
                .py(px(7.0))
                .rounded(ui::CONTROL_RADIUS)
                .bg(theme.app_bg)
                .border_1()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .font_family(mono.clone())
                        .text_size(px(12.0))
                        .text_color(theme.text_command)
                        .child(entry.command),
                )
                .child(
                    small_note(theme)
                        .flex()
                        .gap_1p5()
                        .child(div().flex_shrink_0().child(format!(
                            "{} · {}@{}",
                            entry.timestamp, entry.user, entry.host
                        )))
                        .child(div().min_w_0().truncate().child(entry.cwd))
                        .child(
                            div()
                                .flex_shrink_0()
                                .child(ui::duration_label(entry.duration_ms)),
                        )
                        .when(has_failed, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(theme.accent_red)
                                    .child(format!("退出码 {}", entry.exit_code)),
                            )
                        }),
                )
        });
        let entries = entries.collect::<Vec<_>>();
        let days = [7u32, 30, 90].map(|days| {
            option(
                theme,
                ("audit-days", days as usize),
                format!("{days} 天"),
                s.audit_retention_days == days,
                cx.listener(move |this, _, _, cx| {
                    this.update_settings(|s| s.audit_retention_days = days, cx);
                }),
            )
        });

        page()
            .child(
                card(theme, "生产审计与可靠性策略")
                    .child(switch_line(
                        theme,
                        "audit-prod-toggle",
                        "生产环境命令自动脱敏归档",
                        Some("命令、退出码、耗时和输出摘要保存在本机，密码等内容会抹掉"),
                        s.audit_prod_sessions,
                        cx.listener(|this, _, _, cx| {
                            this.update_settings(
                                |s| s.audit_prod_sessions = !s.audit_prod_sessions,
                                cx,
                            );
                        }),
                    ))
                    .child(line(
                        theme,
                        "审计日志保留天数",
                        Some(format!("归档目录：{folder_label}").into()),
                        options().children(days),
                    )),
            )
            .child(
                card(theme, "最近生产操作审计记录")
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                ui::input_box(theme, self.audit_search_focused)
                                    .id("audit-search-box")
                                    .flex_1()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.audit_search_focused = true;
                                            this.ssh_manager.search_focused = false;
                                            cx.notify();
                                        }),
                                    )
                                    .child(icon(Icons::SEARCH, px(13.0), theme.text_muted))
                                    .child(self.render_field(
                                        Field::AuditQuery,
                                        &self.audit_search,
                                        "按主机、命令、目录或用户检索…",
                                        14.0,
                                        cx,
                                    )),
                            )
                            .child(ui::secondary_icon_btn(
                                theme,
                                "audit-refresh",
                                Icons::REFRESH,
                                "刷新",
                                cx.listener(|this, _, _, cx| {
                                    this.audit_entries =
                                        term_core::search_audit_entries(&this.audit_search, 120);
                                    cx.notify();
                                }),
                            ))
                            .child(ui::secondary_icon_btn(
                                theme,
                                "audit-copy-dir",
                                Icons::COPY,
                                "复制路径",
                                cx.listener(move |this, _, _, cx| {
                                    this.copy_text(folder.clone(), "已复制审计目录路径", cx);
                                }),
                            )),
                    )
                    .when(!no_entries, |el| {
                        el.child(div().flex().flex_col().gap(px(6.0)).children(entries))
                    })
                    .when(no_entries, |el| {
                        el.child(small_note(theme).child(match is_searching {
                            true => "没有匹配的记录",
                            false => "还没有记录。在生产分组的主机上执行命令之后会自动记下来。",
                        }))
                    }),
            )
    }
}

fn page() -> Div {
    div().flex().flex_col().gap(px(20.0))
}

/// One thing that can be set, with all that belongs to it.
fn card(theme: Theme, title: &'static str) -> Div {
    ui::card(theme).child(ui::card_title(theme, title))
}

/// How many columns of at least `min_w` fit into a card, but not more than `most`.
fn columns_for(page_w: f32, most: u16, min_w: f32) -> u16 {
    let width = page_w - 2.0 * ui::CARD_PADDING;
    ((width / min_w) as u16).clamp(1, most)
}

fn small_note(theme: Theme) -> Div {
    div()
        .flex_shrink_0()
        .text_size(px(11.0))
        .text_color(theme.text_muted)
}

fn buttons(buttons: Vec<Stateful<Div>>) -> Div {
    div().flex().flex_shrink_0().gap_2().children(buttons)
}

/// Something to set: what it is on the left, the control on the right.
fn line(
    theme: Theme,
    title: &'static str,
    note: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_4()
        .min_h(px(28.0))
        .text_size(px(12.0))
        .text_color(theme.text_primary)
        .child(
            div()
                .flex_1()
                .min_w(px(96.0))
                .child(title)
                .when_some(note, |el, note| {
                    el.child(small_note(theme).pt(px(1.0)).child(note))
                }),
        )
        .child(control)
}

/// Something that is either on or off.
fn switch_line(
    theme: Theme,
    id: &'static str,
    title: &'static str,
    note: Option<&'static str>,
    on: bool,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Div {
    let switch = ui::toggle_switch(theme, id, on, on_click);
    line(theme, title, note.map(Into::into), switch)
}

/// The end of a [`line`] with a few things to choose from. Takes [`option`]s.
fn options() -> Div {
    div()
        .flex()
        .flex_wrap()
        .justify_end()
        .min_w_0()
        .gap(px(6.0))
}

fn option(
    theme: Theme,
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    chosen: bool,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    ui::suggestion(theme, id, label, chosen, on_click)
        .h(px(28.0))
        .px_3()
        .rounded(px(6.0))
        .text_size(px(12.0))
}

/// One of many things to choose from in a grid.
fn wide_choice(theme: Theme, id: impl Into<gpui::ElementId>, chosen: bool) -> Stateful<Div> {
    ui::choice(theme, div().id(id.into()), chosen)
        .relative()
        .flex()
        .items_center()
        .gap(px(7.0))
        .min_w_0()
        .h(px(33.0))
        .px(px(10.0))
        .rounded(ui::CONTROL_RADIUS)
        .text_size(px(12.0))
        .map(|el| match chosen {
            true => el.font_weight(FontWeight::SEMIBOLD),
            false => el.text_color(theme.text_primary),
        })
}

/// Chips below a few words about them.
fn labeled_chips(theme: Theme, label: &'static str) -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.0)).child(
        div()
            .w_full()
            .pb(px(2.0))
            .text_size(px(12.0))
            .text_color(theme.text_secondary)
            .child(label),
    )
}

/// How something is, with a dot in the colour of that, and what can be done about it.
fn status_box(
    theme: Theme,
    color: Hsla,
    edge: Hsla,
    title: impl Into<SharedString>,
    note: impl Into<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_h(px(62.0))
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(8.0))
        .bg(theme.app_bg)
        .border_1()
        .border_color(edge)
        .child(ui::dot(9.0, color))
        .child(named(theme, title, note))
        .child(control)
}

/// A name with a few words about it below.
fn named(theme: Theme, name: impl Into<SharedString>, about: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .truncate()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_command)
                .child(name.into()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(about.into()),
        )
}

/// One of a number of things of the same kind, with what can be done with it at the end.
fn boxed_row(theme: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .px_3()
        .py(px(7.0))
        .rounded(ui::CONTROL_RADIUS)
        .bg(theme.app_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .text_size(px(12.0))
        .text_color(theme.text_primary)
}

/// How something went, until it is clicked away.
fn notice(theme: Theme, id: &'static str, msg: String, is_err: bool) -> Stateful<Div> {
    let (bg, color) = match is_err {
        true => (theme.err_chip_bg, theme.accent_red),
        false => (theme.chosen_bg, theme.chosen_text),
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(ui::CONTROL_RADIUS)
        .cursor_pointer()
        .bg(bg)
        .text_size(px(12.0))
        .text_color(color)
        .child(msg)
        .child(icon(Icons::CLOSE, px(11.0), color))
}

/// A theme in small: its ground, and its accent colour on that.
fn swatch(theme: Theme, (bg, accent): (u32, u32), size: f32, dot: f32) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(size * 0.26))
        .bg(rgb(bg))
        .border_1()
        .border_color(theme.border_strong)
        .child(ui::dot(dot, rgb(accent)))
}

fn theme_heading(theme: Theme, svg: &'static [u8], color: Hsla, label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .mb(px(-6.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text_command)
        .child(icon(svg, px(13.0), color))
        .child(label)
}

/// What a terminal may look like, with a few of its colours. The cursor goes to the end.
fn sample_lines() -> Vec<TermLine> {
    let line = |parts: &[(&str, TermColor, u16)]| {
        let cells = parts.iter().flat_map(|&(text, fg, flags)| {
            text.chars().map(move |ch| Cell {
                ch,
                fg,
                bg: TermColor::Default,
                flags: CellFlags(flags),
            })
        });
        TermLine {
            cells: cells.collect(),
            wrapped: false,
        }
    };
    let (plain, bold) = (TermColor::Default, CellFlags::BOLD);
    let ansi = TermColor::Indexed;
    vec![
        line(&[
            ("Cargo.toml   ", plain, 0),
            ("crates/", ansi(4), bold),
            ("   README.md   ", plain, 0),
            ("run.sh*", ansi(2), bold),
        ]),
        line(&[
            ("✓", ansi(2), bold),
            (" test result: ", plain, 0),
            ("ok.", ansi(2), bold),
            (" 56 passed; 0 failed", ansi(6), 0),
            (" in 0.42s", ansi(3), 0),
        ]),
        line(&[
            ("dev@prod-node", ansi(2), bold),
            (":", plain, 0),
            ("~/service", ansi(4), bold),
            ("$ ", plain, 0),
        ]),
    ]
}

fn short_file_name(path: &str) -> String {
    let trimmed = path.trim();
    std::path::Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(trimmed)
        .to_string()
}
