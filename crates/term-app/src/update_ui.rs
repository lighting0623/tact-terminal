//! Settings tab ("关于与更新") and interactive upgrade modal for Tact's in-app auto-updater.

use gpui::{Context, Div, FontWeight, IntoElement, MouseButton, div, prelude::*, px};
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
                            .child(format!("{}{size_note}", avail.pub_date)),
                    ),
                )
                .child(
                    div()
                        .max_h(px(220.0))
                        .id("settings-update-notes-scroll")
                        .overflow_y_scroll()
                        .p_3()
                        .rounded(ui::CONTROL_RADIUS)
                        .bg(theme.app_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .child(render_release_notes(theme, &notes_text)),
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
                    .max_h(px(240.0))
                    .id("update-notes-scroll")
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(ui::CONTROL_RADIUS)
                    .bg(theme.app_bg)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(render_release_notes(theme, &notes_text)),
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum ReleaseNoteRow {
    Heading(String),
    Bullet {
        title: Option<String>,
        body: String,
    },
    Paragraph(String),
}

fn clean_inline_markdown(raw: &str) -> String {
    raw.replace("**", "").replace('`', "").trim().to_string()
}

fn parse_release_notes(raw: &str) -> Vec<ReleaseNoteRow> {
    let mut rows = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(heading) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            let clean = clean_inline_markdown(heading);
            if !clean.is_empty() {
                rows.push(ReleaseNoteRow::Heading(clean));
            }
            continue;
        }
        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            let item = item.trim();
            if let Some(rest) = item.strip_prefix("**")
                && let Some((title, tail)) = rest.split_once("**")
            {
                let title = clean_inline_markdown(title);
                let body = clean_inline_markdown(
                    tail.trim_start_matches(['：', ':']).trim(),
                );
                if !title.is_empty() {
                    rows.push(ReleaseNoteRow::Bullet {
                        title: Some(title),
                        body,
                    });
                    continue;
                }
            }
            let body = clean_inline_markdown(item);
            if !body.is_empty() {
                rows.push(ReleaseNoteRow::Bullet { title: None, body });
            }
            continue;
        }
        let para = clean_inline_markdown(trimmed);
        if !para.is_empty() {
            rows.push(ReleaseNoteRow::Paragraph(para));
        }
    }
    rows
}

fn render_release_notes(theme: crate::theme::Theme, raw: &str) -> Div {
    let rows = parse_release_notes(raw);
    let mut list = div().flex().flex_col().gap_2();
    for (idx, row) in rows.into_iter().enumerate() {
        match row {
            ReleaseNoteRow::Heading(title) => {
                list = list.child(
                    div()
                        .when(idx > 0, |d| d.pt_1())
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(title),
                );
            }
            ReleaseNoteRow::Bullet { title, body } => {
                let mut content = div().flex_1().min_w_0().flex().flex_col().gap(px(2.0));
                if let Some(title) = title {
                    content = content.child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(px(18.0))
                            .text_color(theme.text_primary)
                            .child(title),
                    );
                    if !body.is_empty() {
                        content = content.child(
                            div()
                                .text_size(px(12.0))
                                .line_height(px(18.0))
                                .text_color(theme.text_secondary)
                                .child(body),
                        );
                    }
                } else {
                    content = content.child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(19.0))
                            .text_color(theme.text_primary)
                            .child(body),
                    );
                }
                list = list.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .mt(px(6.5))
                                .w(px(5.0))
                                .h(px(5.0))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(theme.accent_warp),
                        )
                        .child(content),
                );
            }
            ReleaseNoteRow::Paragraph(text) => {
                list = list.child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(19.0))
                        .text_color(theme.text_primary)
                        .child(text),
                );
            }
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markdown_release_notes_into_structured_rows() {
        let md = "\
### 本次更新
- **修复 SSH 常驻隧道列表不显示问题**：补全 `~/.ssh/config` 主机回退展示
- 精简自动更新界面
普通说明文本";
        let rows = parse_release_notes(md);
        assert_eq!(
            rows,
            vec![
                ReleaseNoteRow::Heading("本次更新".into()),
                ReleaseNoteRow::Bullet {
                    title: Some("修复 SSH 常驻隧道列表不显示问题".into()),
                    body: "补全 ~/.ssh/config 主机回退展示".into(),
                },
                ReleaseNoteRow::Bullet {
                    title: None,
                    body: "精简自动更新界面".into(),
                },
                ReleaseNoteRow::Paragraph("普通说明文本".into()),
            ]
        );
    }
}
