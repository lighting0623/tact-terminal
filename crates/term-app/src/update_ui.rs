//! Settings tab ("关于与更新") and interactive upgrade modal for Tact's in-app auto-updater.

use std::ops::Range;

use gpui::{
    Context, Div, FontStyle, FontWeight, HighlightStyle, IntoElement, MouseButton,
    StrikethroughStyle, StyledText, UnderlineStyle, div, prelude::*, px,
};
use term_ssh::format_human_size;

use crate::icons::{Icons, icon};
use crate::modals::ActiveModal;
use crate::ui;
use crate::updater::{
    APP_VERSION, AvailableUpdate, DEFAULT_UPDATE_SERVER_URL, InstallAction, UpdateCheckOutcome,
    check_for_update, current_platform_label, download_and_verify_update,
    install_downloaded_update, releases_web_url,
};
use crate::workspace::{UiEvent, WorkspaceView};

#[derive(Clone, Debug, Default)]
pub struct UpdateUiState {
    pub checking: bool,
    pub available: Option<AvailableUpdate>,
    pub up_to_date_version: Option<String>,
    pub downloading: bool,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub installing: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
}

impl UpdateUiState {
    pub fn has_new_version(&self) -> bool {
        self.available.is_some()
    }

    pub fn progress_ratio(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.downloaded_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }
}

impl WorkspaceView {
    /// Checks `latest.json` on the configured update server.
    /// When `manual == true`, surfaces up-to-date/error notices and opens the upgrade dialog if a
    /// newer version exists; when `manual == false`, stays completely silent on errors or skipped
    /// versions.
    pub fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.update_state.checking || self.update_state.downloading {
            if manual && self.update_state.available.is_some() {
                self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
                self.modal = ActiveModal::UpdatePrompt;
                cx.notify();
            }
            return;
        }
        let server_url = DEFAULT_UPDATE_SERVER_URL;
        self.update_state.checking = true;
        if manual {
            self.update_state.error = None;
            self.update_state.notice = Some("正在检查更新…".into());
        }
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn_blocking(move || {
            let result = check_for_update(server_url).map_err(|e| format!("{e:#}"));
            let _ = ui_tx.send(UiEvent::UpdateCheckFinished { manual, result });
        });
        cx.notify();
    }

    pub(crate) fn on_update_check_finished(
        &mut self,
        manual: bool,
        result: Result<UpdateCheckOutcome, String>,
        cx: &mut Context<Self>,
    ) {
        self.update_state.checking = false;
        match result {
            Ok(UpdateCheckOutcome::UpToDate { latest_version }) => {
                self.update_state.available = None;
                self.update_state.up_to_date_version = Some(latest_version);
                self.update_state.error = None;
                if manual {
                    let msg = format!("当前已是最新版本（v{APP_VERSION}）");
                    self.update_state.notice = Some(msg.clone());
                    self.show_toast(msg, cx);
                }
            }
            Ok(UpdateCheckOutcome::Available(update)) => {
                let version = update.version.clone();
                let skipped = self
                    .settings
                    .skipped_update_version
                    .as_deref()
                    .is_some_and(|v| v == version);
                self.update_state.available = Some(update);
                self.update_state.up_to_date_version = None;
                self.update_state.error = None;
                self.update_state.notice = Some(format!("发现新版本 v{version}"));
                if manual {
                    self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
                    self.modal = ActiveModal::UpdatePrompt;
                } else if !skipped {
                    self.show_toast(
                        format!(
                            "发现 Tact 新版本 v{version}，可在「偏好设置 → 关于与更新」一键升级"
                        ),
                        cx,
                    );
                }
            }
            Err(err) => {
                if manual {
                    self.update_state.error = Some(err.clone());
                    self.update_state.notice = None;
                    self.show_toast(format!("检查更新失败：{err}"), cx);
                }
            }
        }
    }

    pub fn start_download_and_install_update(&mut self, cx: &mut Context<Self>) {
        if self.update_state.downloading || self.update_state.installing {
            return;
        }
        let Some(update) = self.update_state.available.clone() else {
            return;
        };
        self.update_state.downloading = true;
        self.update_state.installing = false;
        self.update_state.downloaded_bytes = 0;
        self.update_state.total_bytes = update.size;
        self.update_state.speed_bps = 0.0;
        self.update_state.error = None;
        self.update_state.notice = Some(format!("正在下载 Tact v{}…", update.version));

        let ui_tx = self.ui_tx.clone();
        self.rt.spawn_blocking(move || {
            let progress_tx = ui_tx.clone();
            let dl = download_and_verify_update(&update, move |downloaded, total, speed_bps| {
                let _ = progress_tx.send(UiEvent::UpdateDownloadProgress {
                    downloaded,
                    total,
                    speed_bps,
                });
            });
            match dl {
                Ok(verified_path) => match install_downloaded_update(&verified_path) {
                    Ok(action) => {
                        let _ = ui_tx.send(UiEvent::UpdateInstallReady(action));
                    }
                    Err(err) => {
                        let _ = ui_tx.send(UiEvent::UpdateDownloadFailed(format!("{err:#}")));
                    }
                },
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::UpdateDownloadFailed(format!("{err:#}")));
                }
            }
        });
        cx.notify();
    }

    pub(crate) fn on_update_install_ready(
        &mut self,
        action: InstallAction,
        cx: &mut Context<Self>,
    ) {
        self.update_state.downloading = false;
        match action {
            InstallAction::QuitToComplete => {
                self.update_state.installing = true;
                self.update_state.notice = Some("校验通过，正在应用更新并重启 Tact…".into());
                self.modal = ActiveModal::None;
                self.allow_force_close = true;
                self.persist_space_state(None);
                self.close_all_sessions();
                cx.quit();
            }
            InstallAction::OpenedInstaller(path) => {
                self.update_state.installing = false;
                let msg = format!(
                    "安装包 SHA-256 校验通过，已打开 {}",
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("安装包")
                );
                self.update_state.notice = Some(msg.clone());
                self.modal = ActiveModal::None;
                self.show_toast(msg, cx);
            }
        }
    }

    pub fn skip_available_update(&mut self, cx: &mut Context<Self>) {
        if let Some(ver) = self
            .update_state
            .available
            .as_ref()
            .map(|u| u.version.clone())
        {
            self.update_settings(|s| s.skipped_update_version = Some(ver.clone()), cx);
            self.show_toast(format!("已跳过 v{ver} 的自动提醒"), cx);
        }
        if matches!(self.modal, ActiveModal::UpdatePrompt) {
            self.modal = ActiveModal::None;
        }
        cx.notify();
    }

    /// Settings → 关于与更新
    pub fn render_updates_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let st = &self.update_state;

        let (status_text, status_fg, status_bg) = if st.installing {
            (
                "正在替换并重启…".to_string(),
                theme.accent_blue,
                theme.chosen_bg,
            )
        } else if st.downloading {
            let pct = (st.progress_ratio() * 100.0).round() as u32;
            (
                format!("正在下载安装包 {pct}%…"),
                theme.accent_warp,
                theme.chosen_bg,
            )
        } else if st.checking {
            (
                "正在检查更新…".to_string(),
                theme.accent_blue,
                theme.chosen_bg,
            )
        } else if let Some(avail) = &st.available {
            (
                format!("发现新版本 v{}", avail.version),
                theme.accent_green,
                theme.accent_green.opacity(0.14),
            )
        } else if let Some(latest) = &st.up_to_date_version {
            (
                format!("已是最新（远端 v{latest}）"),
                theme.accent_green,
                theme.accent_green.opacity(0.12),
            )
        } else {
            (
                format!("当前版本 v{APP_VERSION}"),
                theme.text_secondary,
                theme.surface_elevated,
            )
        };

        let progress_block = st.downloading.then(|| {
            let pct = (st.progress_ratio() * 100.0).round();
            let size_line = if st.total_bytes > 0 {
                format!(
                    "{} / {} ({pct}%)",
                    format_human_size(st.downloaded_bytes),
                    format_human_size(st.total_bytes)
                )
            } else {
                format_human_size(st.downloaded_bytes)
            };
            let speed_line = if st.speed_bps >= 1.0 {
                format!("{}/s", format_human_size(st.speed_bps as u64))
            } else {
                String::new()
            };
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_2()
                .child(ui::meter(
                    (st.progress_ratio() * 100.0).max(2.0),
                    6.0,
                    theme.accent_warp,
                ))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(11.5))
                        .text_color(theme.text_secondary)
                        .child(size_line)
                        .child(speed_line),
                )
        });

        let available_card = st.available.clone().map(|avail| {
            let sha_short = if avail.sha256.len() >= 16 {
                format!("SHA-256: {}…", &avail.sha256[..16])
            } else {
                String::new()
            };
            let size_note = if avail.size > 0 {
                format!(" · {}", format_human_size(avail.size))
            } else {
                String::new()
            };
            let notes_text = if avail.notes.trim().is_empty() {
                "包含功能改进与稳定性修复。".to_string()
            } else {
                avail.notes.clone()
            };

            ui::card(theme)
                .border_color(theme.accent_warp)
                .child(
                    ui::card_title(theme, format!("新版本 Tact v{}", avail.version)).child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child(format!(
                                "{}{size_note}",
                                format_release_date(&avail.pub_date)
                            )),
                    ),
                )
                .child(
                    div()
                        .max_h(px(300.0))
                        .id("settings-update-notes-scroll")
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(ui::CONTROL_RADIUS)
                        .bg(theme.app_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .child(render_release_notes(
                            theme,
                            &self.settings.font_family,
                            &notes_text,
                        )),
                )
                .children(progress_block)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .pt_1()
                        .child(
                            div()
                                .font_family(self.settings.font_family.clone())
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(format!("{}  {sha_short}", avail.filename)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when(!avail.mandatory && !st.downloading, |el| {
                                    el.child(ui::secondary_btn(
                                        theme,
                                        "settings-skip-update",
                                        "跳过此版本",
                                        cx.listener(|this, _, _, cx| {
                                            this.skip_available_update(cx);
                                        }),
                                    ))
                                })
                                .child(ui::primary_icon_btn(
                                    theme,
                                    "settings-install-update",
                                    Icons::DOWNLOAD,
                                    if st.downloading {
                                        "正在下载校验…"
                                    } else {
                                        "立即下载并更新"
                                    },
                                    cx.listener(|this, _, _, cx| {
                                        this.start_download_and_install_update(cx);
                                    }),
                                )),
                        ),
                )
        });

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                ui::card(theme)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(icon(Icons::DOWNLOAD, px(22.0), theme.accent_warp))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_size(px(15.0))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.text_primary)
                                                            .child(format!("Tact v{APP_VERSION}")),
                                                    )
                                                    .child(
                                                        div()
                                                            .px_2()
                                                            .py(px(1.5))
                                                            .rounded(px(6.0))
                                                            .bg(status_bg)
                                                            .text_size(px(11.0))
                                                            .text_color(status_fg)
                                                            .child(status_text),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.text_muted)
                                                    .child(format!(
                                                        "运行平台：{}",
                                                        current_platform_label()
                                                    )),
                                            ),
                                    ),
                            )
                            .child(ui::primary_icon_btn(
                                theme,
                                "settings-check-updates-btn",
                                Icons::REFRESH,
                                if st.checking {
                                    "检查中…"
                                } else {
                                    "立即检查更新"
                                },
                                cx.listener(|this, _, _, cx| {
                                    this.check_for_updates(true, cx);
                                }),
                            )),
                    )
                    .when_some(st.error.clone(), |el, err| {
                        el.child(div().pt_2().child(ui::error_text(theme, err)))
                    })
                    .when_some(st.notice.clone().filter(|_| st.error.is_none() && st.available.is_none()), |el, msg| {
                        el.child(
                            div()
                                .pt_2()
                                .text_size(px(12.0))
                                .text_color(theme.accent_green)
                                .child(msg),
                        )
                    }),
            )
            .children(available_card)
            .child(
                ui::card(theme)
                    .child(ui::card_title(theme, "更新设置"))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .text_color(theme.text_primary)
                                                    .child("启动时自动检查更新"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_muted)
                                                    .child("后台静默检测，按当前系统架构精准匹配版本，不阻塞启动"),
                                            ),
                                    )
                                    .child(ui::toggle_switch(
                                        theme,
                                        "settings-auto-update-toggle",
                                        self.settings.update_auto_check,
                                        cx.listener(|this, _, _, cx| {
                                            this.update_settings(
                                                |s| s.update_auto_check = !s.update_auto_check,
                                                cx,
                                            );
                                        }),
                                    )),
                            )
                            .child(div().h(px(1.0)).w_full().bg(theme.border_subtle))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .text_color(theme.text_primary)
                                                    .child("官方发行渠道 · GitHub Releases"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(theme.text_muted)
                                                    .child("由 lighting0623/tact-terminal 官方发布页分发，下载前自动完成 SHA-256 校验"),
                                            ),
                                    )
                                    .when_some(
                                        releases_web_url(DEFAULT_UPDATE_SERVER_URL),
                                        |row, page_url| {
                                            row.child(ui::secondary_btn(
                                                theme,
                                                "open-github-releases-btn",
                                                "查看发布页 ↗",
                                                cx.listener(move |_this, _, _, cx| {
                                                    cx.open_url(&page_url);
                                                }),
                                            ))
                                        },
                                    ),
                            ),
                    ),
            )
    }

    /// Interactive upgrade prompt modal shown when a new version is found.
    pub fn render_update_dialog(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let st = &self.update_state;
        let Some(avail) = &st.available else {
            return div();
        };

        let size_note = if avail.size > 0 {
            format!(" · {}", format_human_size(avail.size))
        } else {
            String::new()
        };
        let notes_text = if avail.notes.trim().is_empty() {
            "包含功能更新与问题修复。".to_string()
        } else {
            avail.notes.clone()
        };

        let progress = st.downloading.then(|| {
            let pct = (st.progress_ratio() * 100.0).round();
            let detail = if st.total_bytes > 0 {
                format!(
                    "正在下载 {} / {} ({pct}%) · SHA-256 自动校验",
                    format_human_size(st.downloaded_bytes),
                    format_human_size(st.total_bytes)
                )
            } else {
                format!("正在下载 {}…", format_human_size(st.downloaded_bytes))
            };
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(ui::meter(
                    (st.progress_ratio() * 100.0).max(2.0),
                    6.0,
                    theme.accent_warp,
                ))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text_secondary)
                        .child(detail),
                )
        });

        div()
            .occlude()
            .w(px(480.0))
            .max_w(gpui::relative(0.92))
            .p_5()
            .rounded(px(12.0))
            .bg(theme.popup_bg)
            .border_1()
            .border_color(theme.border_strong)
            .shadow(theme.popover_shadows())
            .flex()
            .flex_col()
            .gap_4()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon(Icons::DOWNLOAD, px(18.0), theme.accent_warp))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(format!("发现 Tact 新版本 v{}", avail.version)),
                            ),
                    )
                    .child(ui::icon_btn(
                        theme,
                        "close-update-dialog",
                        Icons::CLOSE,
                        "关闭",
                        false,
                        cx.listener(|this, _, _, cx| this.close_dialog(cx)),
                    )),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(format!(
                        "当前 v{APP_VERSION} → 新版本 v{}（{}{size_note}）",
                        avail.version, avail.platform_key
                    )),
            )
            .child(
                div()
                    .max_h(px(280.0))
                    .id("update-notes-scroll")
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(ui::CONTROL_RADIUS)
                    .bg(theme.app_bg)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(render_release_notes(
                        theme,
                        &self.settings.font_family,
                        &notes_text,
                    )),
            )
            .children(progress)
            .when_some(st.error.clone(), |el, err| {
                el.child(ui::error_text(theme, err))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .pt_1()
                    .when(!avail.mandatory && !st.downloading, |el| {
                        el.child(ui::secondary_btn(
                            theme,
                            "update-dialog-skip",
                            "跳过此版本",
                            cx.listener(|this, _, _, cx| this.skip_available_update(cx)),
                        ))
                    })
                    .when(!st.downloading, |el| {
                        el.child(ui::secondary_btn(
                            theme,
                            "update-dialog-later",
                            "稍后",
                            cx.listener(|this, _, _, cx| this.close_dialog(cx)),
                        ))
                    })
                    .child(ui::primary_icon_btn(
                        theme,
                        "update-dialog-install",
                        Icons::DOWNLOAD,
                        if st.downloading {
                            "正在下载…"
                        } else {
                            "立即下载并更新"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.start_download_and_install_update(cx);
                        }),
                    )),
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InlineSpanKind {
    Bold,
    Italic,
    Code,
    BoldCode,
    Strike,
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InlineParsed {
    text: String,
    spans: Vec<(Range<usize>, InlineSpanKind)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReleaseNoteBlock {
    Heading {
        level: u8,
        text: String,
    },
    Bullet {
        indent: usize,
        title: Option<String>,
        body: String,
    },
    Ordered {
        number: String,
        title: Option<String>,
        body: String,
    },
    Quote(String),
    CodeBlock {
        lang: Option<String>,
        code: String,
    },
    Divider,
    Paragraph(String),
}

fn format_release_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return dt
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
    }
    trimmed.to_string()
}

/// Find the byte offset of `marker` in `s` starting at `from`, skipping over inline backtick spans
/// so `` **`** `` does not terminate bold formatting early.
fn find_closing_marker(s: &str, from: usize, marker: &str) -> Option<usize> {
    let mut i = from;
    while i < s.len() {
        let rest = &s[i..];
        if rest.starts_with(marker) {
            return Some(i);
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(close_rel) = after.find('`')
        {
            i += 1 + close_rel + 1;
            continue;
        }
        let ch_len = rest.chars().next()?.len_utf8();
        i += ch_len;
    }
    None
}

fn find_closing_italic(s: &str, from: usize) -> Option<usize> {
    let mut i = from;
    while i < s.len() {
        let rest = &s[i..];
        if let Some(after) = rest.strip_prefix('`')
            && let Some(close_rel) = after.find('`')
        {
            i += 1 + close_rel + 1;
            continue;
        }
        if rest.starts_with("**") {
            i += 2;
            continue;
        }
        if rest.starts_with('*') {
            let prev = s[..i].chars().next_back();
            if prev.is_some_and(|c| !c.is_whitespace()) {
                return Some(i);
            }
        }
        let ch_len = rest.chars().next()?.len_utf8();
        i += ch_len;
    }
    None
}

fn parse_markdown_link(s: &str) -> Option<(&str, usize)> {
    let rest = s.strip_prefix('[')?;
    let close_bracket = rest.find(']')?;
    let label = &rest[..close_bracket];
    if label.is_empty() || label.contains('[') {
        return None;
    }
    let after_bracket = &rest[close_bracket + 1..];
    let url_rest = after_bracket.strip_prefix('(')?;
    let close_paren = url_rest.find(')')?;
    let url = url_rest[..close_paren].trim();
    let valid_url = url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with('/')
        || url.starts_with("./")
        || url.starts_with('#');
    if !valid_url {
        return None;
    }
    let consumed = 1 + close_bracket + 2 + close_paren + 1;
    Some((label, consumed))
}

fn push_span_merged(
    spans: &mut Vec<(Range<usize>, InlineSpanKind)>,
    range: Range<usize>,
    kind: InlineSpanKind,
) {
    if range.start >= range.end {
        return;
    }
    if kind == InlineSpanKind::Bold
        && let Some((prev_range, prev_kind)) = spans.last_mut()
        && *prev_kind == InlineSpanKind::Bold
        && prev_range.end == range.start
    {
        prev_range.end = range.end;
        return;
    }
    spans.push((range, kind));
}

fn parse_inline_into(
    raw: &str,
    in_bold: bool,
    out: &mut String,
    spans: &mut Vec<(Range<usize>, InlineSpanKind)>,
) {
    let mut i = 0;
    while i < raw.len() {
        let rest = &raw[i..];

        // 1. Backslash escapes
        if let Some(after) = rest.strip_prefix('\\')
            && let Some(ch) = after.chars().next()
            && matches!(ch, '\\' | '*' | '`' | '[' | ']' | '~' | '_')
        {
            let start = out.len();
            out.push(ch);
            if in_bold {
                push_span_merged(spans, start..out.len(), InlineSpanKind::Bold);
            }
            i += 1 + ch.len_utf8();
            continue;
        }

        // 2. Inline code `...` (content emitted verbatim, never parses inner delimiters)
        if let Some(after) = rest.strip_prefix('`')
            && let Some(close_rel) = after.find('`')
        {
            let inner = &after[..close_rel];
            if !inner.is_empty() {
                let start = out.len();
                out.push_str(inner);
                let kind = if in_bold {
                    InlineSpanKind::BoldCode
                } else {
                    InlineSpanKind::Code
                };
                push_span_merged(spans, start..out.len(), kind);
            }
            i += 1 + close_rel + 1;
            continue;
        }

        // 3. Bold **...** (recursively parses inner `code` spans as BoldCode)
        if !in_bold
            && rest.starts_with("**")
            && let Some(close_at) = find_closing_marker(rest, 2, "**")
            && close_at > 2
        {
            let inner = &rest[2..close_at];
            parse_inline_into(inner, true, out, spans);
            i += close_at + 2;
            continue;
        }

        // 4. Strikethrough ~~...~~
        if rest.starts_with("~~")
            && let Some(close_at) = find_closing_marker(rest, 2, "~~")
            && close_at > 2
        {
            let inner = &rest[2..close_at];
            let start = out.len();
            out.push_str(inner);
            push_span_merged(spans, start..out.len(), InlineSpanKind::Strike);
            i += close_at + 2;
            continue;
        }

        // 5. Link [label](url)
        if rest.starts_with('[')
            && let Some((label, consumed)) = parse_markdown_link(rest)
        {
            let start = out.len();
            out.push_str(label);
            push_span_merged(spans, start..out.len(), InlineSpanKind::Link);
            i += consumed;
            continue;
        }

        // 6. Italic *...* (single underscore intentionally ignored to preserve identifiers)
        if !in_bold
            && rest.starts_with('*')
            && !rest.starts_with("**")
            && rest[1..].chars().next().is_some_and(|c| !c.is_whitespace())
            && let Some(close_at) = find_closing_italic(rest, 1)
            && close_at > 1
        {
            let inner = &rest[1..close_at];
            let start = out.len();
            out.push_str(inner);
            push_span_merged(spans, start..out.len(), InlineSpanKind::Italic);
            i += close_at + 1;
            continue;
        }

        // 7. Plain character
        let Some(ch) = rest.chars().next() else {
            break;
        };
        let start = out.len();
        out.push(ch);
        if in_bold {
            push_span_merged(spans, start..out.len(), InlineSpanKind::Bold);
        }
        i += ch.len_utf8();
    }
}

fn parse_inline_markdown(raw: &str) -> InlineParsed {
    let mut text = String::with_capacity(raw.len());
    let mut spans = Vec::new();
    parse_inline_into(raw, false, &mut text, &mut spans);
    InlineParsed { text, spans }
}

fn render_inline_markdown(theme: crate::theme::Theme, raw: &str, base_bold: bool) -> StyledText {
    let parsed = parse_inline_markdown(raw);
    let highlights = parsed.spans.into_iter().map(|(range, kind)| {
        let style = match kind {
            InlineSpanKind::Bold => HighlightStyle {
                color: Some(theme.text_primary),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..HighlightStyle::default()
            },
            InlineSpanKind::Italic => HighlightStyle {
                font_style: Some(FontStyle::Italic),
                ..HighlightStyle::default()
            },
            InlineSpanKind::Code => HighlightStyle {
                color: Some(theme.chosen_text),
                background_color: Some(theme.chosen_bg),
                font_weight: Some(if base_bold {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                }),
                ..HighlightStyle::default()
            },
            InlineSpanKind::BoldCode => HighlightStyle {
                color: Some(theme.chosen_text),
                background_color: Some(theme.chosen_bg),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..HighlightStyle::default()
            },
            InlineSpanKind::Strike => HighlightStyle {
                color: Some(theme.text_muted),
                strikethrough: Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(theme.text_muted),
                }),
                ..HighlightStyle::default()
            },
            InlineSpanKind::Link => HighlightStyle {
                color: Some(theme.accent_blue),
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(theme.accent_blue),
                    wavy: false,
                }),
                ..HighlightStyle::default()
            },
        };
        (range, style)
    });
    StyledText::new(parsed.text).with_highlights(highlights)
}

fn split_bold_lead(item: &str) -> (Option<String>, String) {
    let item = item.trim();
    if item.starts_with("**")
        && let Some(close_at) = find_closing_marker(item, 2, "**")
        && close_at > 2
    {
        let title = item[2..close_at].trim();
        let tail = item[close_at + 2..].trim_start();
        if !title.is_empty() {
            if let Some(body) = tail.strip_prefix('：').or_else(|| tail.strip_prefix(':')) {
                return (Some(title.to_string()), body.trim().to_string());
            }
            if tail.is_empty() {
                return (Some(title.to_string()), String::new());
            }
        }
    }
    (None, item.to_string())
}

fn is_divider_line(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    let first = compact.chars().next().unwrap_or(' ');
    matches!(first, '-' | '*' | '_') && compact.chars().all(|c| c == first)
}

fn parse_ordered_item(trimmed: &str) -> Option<(String, &str)> {
    let digit_end = trimmed.find(|c: char| !c.is_ascii_digit())?;
    if digit_end == 0 {
        return None;
    }
    let rest = trimmed[digit_end..].strip_prefix(". ")?;
    Some((trimmed[..digit_end].to_string(), rest.trim()))
}

fn parse_release_notes(raw: &str) -> Vec<ReleaseNoteBlock> {
    let mut blocks = Vec::new();
    let mut code_fence: Option<(Option<String>, Vec<String>)> = None;
    let mut quote_lines: Vec<String> = Vec::new();

    let flush_quote = |quote_lines: &mut Vec<String>, blocks: &mut Vec<ReleaseNoteBlock>| {
        if !quote_lines.is_empty() {
            blocks.push(ReleaseNoteBlock::Quote(quote_lines.join("\n")));
            quote_lines.clear();
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();

        if let Some((lang, mut lines)) = code_fence.take() {
            if trimmed.starts_with("```") {
                blocks.push(ReleaseNoteBlock::CodeBlock {
                    lang,
                    code: lines.join("\n"),
                });
            } else {
                lines.push(line.to_string());
                code_fence = Some((lang, lines));
            }
            continue;
        }

        if let Some(after) = trimmed.strip_prefix("```") {
            flush_quote(&mut quote_lines, &mut blocks);
            let lang = after.trim();
            let lang = (!lang.is_empty()).then(|| lang.to_string());
            code_fence = Some((lang, Vec::new()));
            continue;
        }

        if let Some(quote) = trimmed
            .strip_prefix("> ")
            .or_else(|| (trimmed == ">").then_some(""))
        {
            let q = quote.trim();
            if !q.is_empty() {
                quote_lines.push(q.to_string());
            }
            continue;
        }
        flush_quote(&mut quote_lines, &mut blocks);

        if trimmed.is_empty() {
            continue;
        }

        if is_divider_line(trimmed) {
            blocks.push(ReleaseNoteBlock::Divider);
            continue;
        }

        let heading = trimmed
            .strip_prefix("#### ")
            .map(|t| (4u8, t))
            .or_else(|| trimmed.strip_prefix("### ").map(|t| (3u8, t)))
            .or_else(|| trimmed.strip_prefix("## ").map(|t| (2u8, t)))
            .or_else(|| trimmed.strip_prefix("# ").map(|t| (1u8, t)));
        if let Some((level, text)) = heading {
            let text = text.trim();
            if !text.is_empty() {
                blocks.push(ReleaseNoteBlock::Heading {
                    level,
                    text: text.to_string(),
                });
            }
            continue;
        }

        let indent_cols: usize = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .map(|c| if c == '\t' { 2 } else { 1 })
            .sum();
        let indent = usize::from(indent_cols >= 2);

        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            let (title, body) = split_bold_lead(item);
            if title.is_some() || !body.is_empty() {
                blocks.push(ReleaseNoteBlock::Bullet {
                    indent,
                    title,
                    body,
                });
            }
            continue;
        }

        if let Some((number, item)) = parse_ordered_item(trimmed) {
            let (title, body) = split_bold_lead(item);
            if title.is_some() || !body.is_empty() {
                blocks.push(ReleaseNoteBlock::Ordered {
                    number,
                    title,
                    body,
                });
            }
            continue;
        }

        blocks.push(ReleaseNoteBlock::Paragraph(trimmed.to_string()));
    }

    flush_quote(&mut quote_lines, &mut blocks);
    if let Some((lang, lines)) = code_fence {
        blocks.push(ReleaseNoteBlock::CodeBlock {
            lang,
            code: lines.join("\n"),
        });
    }

    blocks
}

fn render_note_item_body(theme: crate::theme::Theme, title: Option<String>, body: String) -> Div {
    let mut content = div().flex_1().min_w_0().flex().flex_col().gap(px(2.0));
    if let Some(title) = title {
        content = content.child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(19.0))
                .text_color(theme.text_primary)
                .child(render_inline_markdown(theme, &title, true)),
        );
        if !body.is_empty() {
            content = content.child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(18.5))
                    .text_color(theme.text_secondary)
                    .child(render_inline_markdown(theme, &body, false)),
            );
        }
    } else {
        content = content.child(
            div()
                .text_size(px(12.5))
                .line_height(px(19.5))
                .text_color(theme.text_primary)
                .child(render_inline_markdown(theme, &body, false)),
        );
    }
    content
}

fn render_release_notes(theme: crate::theme::Theme, mono_font: &str, raw: &str) -> Div {
    let blocks = parse_release_notes(raw);
    let mut list = div().flex().flex_col().gap_2();
    for (idx, block) in blocks.into_iter().enumerate() {
        match block {
            ReleaseNoteBlock::Heading { level, text } => {
                let size = if level <= 2 { 13.5 } else { 12.5 };
                list = list.child(
                    div()
                        .when(idx > 0, |d| d.pt_1p5())
                        .text_size(px(size))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(size + 6.0))
                        .text_color(theme.text_primary)
                        .child(render_inline_markdown(theme, &text, true)),
                );
            }
            ReleaseNoteBlock::Bullet {
                indent,
                title,
                body,
            } => {
                let is_sub = indent > 0;
                list = list.child(
                    div()
                        .when(is_sub, |d| d.pl_4())
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .mt(px(if is_sub { 7.5 } else { 7.0 }))
                                .w(px(if is_sub { 4.0 } else { 5.0 }))
                                .h(px(if is_sub { 4.0 } else { 5.0 }))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(if is_sub {
                                    theme.text_muted
                                } else {
                                    theme.accent_warp
                                }),
                        )
                        .child(render_note_item_body(theme, title, body)),
                );
            }
            ReleaseNoteBlock::Ordered {
                number,
                title,
                body,
            } => {
                list = list.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .min_w(px(16.0))
                                .text_size(px(12.0))
                                .line_height(px(19.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.accent_warp)
                                .child(format!("{number}.")),
                        )
                        .child(render_note_item_body(theme, title, body)),
                );
            }
            ReleaseNoteBlock::Quote(text) => {
                list = list.child(
                    div()
                        .flex()
                        .items_stretch()
                        .gap_2p5()
                        .py_0p5()
                        .child(
                            div()
                                .w(px(2.5))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(theme.accent_warp.opacity(0.6)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .line_height(px(18.5))
                                .text_color(theme.text_secondary)
                                .child(render_inline_markdown(theme, &text, false)),
                        ),
                );
            }
            ReleaseNoteBlock::CodeBlock { lang, code } => {
                let mut block_el = div()
                    .p_2p5()
                    .rounded(px(6.0))
                    .bg(theme.surface_elevated)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .flex_col()
                    .gap_1();
                if let Some(lang) = lang {
                    block_el = block_el.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child(lang),
                    );
                }
                block_el = block_el.child(
                    div()
                        .font_family(mono_font.to_string())
                        .text_size(px(11.5))
                        .line_height(px(17.0))
                        .text_color(theme.text_primary)
                        .child(code),
                );
                list = list.child(block_el);
            }
            ReleaseNoteBlock::Divider => {
                list = list.child(div().my_1().h(px(1.0)).w_full().bg(theme.border_subtle));
            }
            ReleaseNoteBlock::Paragraph(text) => {
                list = list.child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(19.5))
                        .text_color(theme.text_primary)
                        .child(render_inline_markdown(theme, &text, false)),
                );
            }
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_spans(parsed: &InlineParsed) {
        let mut prev_end = 0;
        for (range, _) in &parsed.spans {
            assert!(
                range.start < range.end && range.end <= parsed.text.len(),
                "invalid range {range:?} for {:?}",
                parsed.text
            );
            assert!(
                parsed.text.is_char_boundary(range.start),
                "start not on char boundary: {range:?} in {:?}",
                parsed.text
            );
            assert!(
                parsed.text.is_char_boundary(range.end),
                "end not on char boundary: {range:?} in {:?}",
                parsed.text
            );
            assert!(
                range.start >= prev_end,
                "overlapping or unsorted range {range:?} after {prev_end}"
            );
            prev_end = range.end;
        }
    }

    #[test]
    fn parses_markdown_release_notes_into_structured_rows() {
        let md = "\
### 本次更新
- **终端直敲 `ssh` 原生单通道接管**：自动接入原生引擎与 `~/.ssh/config` 主机回退
  - 子项说明 `ls -la`
- **修复**了某些问题
1. **第一步**：安装完成
> 引用说明 *重点*
```sh
tact --version
```
---
普通说明文本";
        let blocks = parse_release_notes(md);
        assert_eq!(
            blocks,
            vec![
                ReleaseNoteBlock::Heading {
                    level: 3,
                    text: "本次更新".into(),
                },
                ReleaseNoteBlock::Bullet {
                    indent: 0,
                    title: Some("终端直敲 `ssh` 原生单通道接管".into()),
                    body: "自动接入原生引擎与 `~/.ssh/config` 主机回退".into(),
                },
                ReleaseNoteBlock::Bullet {
                    indent: 1,
                    title: None,
                    body: "子项说明 `ls -la`".into(),
                },
                ReleaseNoteBlock::Bullet {
                    indent: 0,
                    title: None,
                    body: "**修复**了某些问题".into(),
                },
                ReleaseNoteBlock::Ordered {
                    number: "1".into(),
                    title: Some("第一步".into()),
                    body: "安装完成".into(),
                },
                ReleaseNoteBlock::Quote("引用说明 *重点*".into()),
                ReleaseNoteBlock::CodeBlock {
                    lang: Some("sh".into()),
                    code: "tact --version".into(),
                },
                ReleaseNoteBlock::Divider,
                ReleaseNoteBlock::Paragraph("普通说明文本".into()),
            ]
        );
    }

    #[test]
    fn parses_inline_markdown_with_sorted_non_overlapping_utf8_spans() {
        // Nested code inside bold (exact pattern from Tact v1.0.3 release notes)
        let title = parse_inline_markdown("终端直敲 `ssh` 原生单通道接管");
        assert_valid_spans(&title);
        assert_eq!(title.text, "终端直敲 ssh 原生单通道接管");
        let code_slice = &title.text[title.spans[0].0.clone()];
        assert_eq!(
            (code_slice, title.spans[0].1),
            ("ssh", InlineSpanKind::Code)
        );

        let bold_nested = parse_inline_markdown("**终端直敲 `ssh` 原生单通道接管**");
        assert_valid_spans(&bold_nested);
        assert_eq!(bold_nested.text, "终端直敲 ssh 原生单通道接管");
        let kinds: Vec<(&str, InlineSpanKind)> = bold_nested
            .spans
            .iter()
            .map(|(r, k)| (&bold_nested.text[r.clone()], *k))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("终端直敲 ", InlineSpanKind::Bold),
                ("ssh", InlineSpanKind::BoldCode),
                (" 原生单通道接管", InlineSpanKind::Bold),
            ]
        );

        // Mixed CJK + ASCII: identifiers with underscores, strike, italic, link, inline code
        let mixed = parse_inline_markdown(
            "保留 id_ed25519_key 与 `~/.ssh/config`，移除 ~~旧提示~~，详见 *重点* 与 [GitHub](https://github.com/lighting0623/tact-terminal)",
        );
        assert_valid_spans(&mixed);
        assert_eq!(
            mixed.text,
            "保留 id_ed25519_key 与 ~/.ssh/config，移除 旧提示，详见 重点 与 GitHub"
        );
        let mixed_kinds: Vec<(&str, InlineSpanKind)> = mixed
            .spans
            .iter()
            .map(|(r, k)| (&mixed.text[r.clone()], *k))
            .collect();
        assert_eq!(
            mixed_kinds,
            vec![
                ("~/.ssh/config", InlineSpanKind::Code),
                ("旧提示", InlineSpanKind::Strike),
                ("重点", InlineSpanKind::Italic),
                ("GitHub", InlineSpanKind::Link),
            ]
        );

        // Unclosed delimiters must fall back cleanly without panicking
        let unclosed = parse_inline_markdown("未闭合 **加粗 与 `代码");
        assert_valid_spans(&unclosed);
        assert_eq!(unclosed.text, "未闭合 **加粗 与 `代码");
        assert!(unclosed.spans.is_empty());

        // Escape sequence
        let escaped = parse_inline_markdown(r"字面 \*星号\* 和 \`反引号\`");
        assert_valid_spans(&escaped);
        assert_eq!(escaped.text, "字面 *星号* 和 `反引号`");
        assert!(escaped.spans.is_empty());
    }

    #[test]
    fn formats_rfc3339_release_date_cleanly() {
        let formatted = format_release_date("2026-12-31T09:16:13+00:00");
        assert_eq!(formatted.len(), 16, "got {formatted:?}");
        assert!(formatted.contains('-') && formatted.contains(':'));
        assert_eq!(format_release_date("2026-12-31"), "2026-12-31");
    }
}
