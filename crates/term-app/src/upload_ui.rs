//! Uploading files that are dropped on the window or picked from a dialog.
//!
//! Before anything is sent, it is checked what is there already. The user is asked before files
//! are replaced, and before anything goes to a production host: a drop anywhere on the window is
//! enough to start an upload, so it can easily happen by accident.

use std::path::PathBuf;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{Context, Div, div, px};
use term_ssh::{TransferSummary, UploadPlan};
use uuid::Uuid;

use crate::icons::Icons;
use crate::modals::{ActiveModal, ConsentGate, PasswordPromptState};
use crate::sftp_editor::list_for_panel;
use crate::start_page::upload_records;
use crate::tab::SftpDrawerTab;
use crate::ui;
use crate::workspace::{UiEvent, WorkspaceView};

/// How many of the files that would be replaced are named in the dialog.
const NAMED_FILES: usize = 6;

/// An upload that is ready to go, and where to.
pub struct PlannedUpload {
    pub tab_id: Uuid,
    pub plan: UploadPlan,
    pub host_label: String,
    /// On a production host with the safety guard switched on.
    pub is_guarded: bool,
    pub gate: ConsentGate,
}

impl PlannedUpload {
    fn needs_consent(&self) -> bool {
        self.is_guarded || self.plan.existing().next().is_some()
    }
}

impl WorkspaceView {
    pub fn upload_external_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let guard_is_on = self.settings.prod_safety_guard;
        let Some(tab) = self.active_tab_mut() else {
            return;
        };

        if !tab.session.is_ssh() {
            let dialect = tab.session.dialect();
            let paths = paths
                .iter()
                .map(|path| dialect.escape_path(&path.to_string_lossy()));
            let typed: String = paths.map(|path| path + " ").collect();
            // Whatever is running has the place of the input line.
            if tab.types_into_program() {
                self.write_raw_input(typed.as_bytes());
            } else {
                tab.editor.insert_str(&typed);
            }
            cx.notify();
            return;
        }

        let Some(sftp) = tab.session.sftp() else {
            if let Some(prof) = tab.pending_sidecar_profile.clone() {
                let tab_id = tab.id;
                self.modal = ActiveModal::PasswordPrompt(Box::new(PasswordPromptState {
                    profile: prof,
                    sidecar_for_tab: Some(tab_id),
                    password: String::new(),
                    save_to_vault: true,
                    error: Some("再输一次密码，就能传文件".into()),
                }));
            } else {
                tab.status_banner = Some(("这台服务器没有开 SFTP，传不了文件".into(), true));
            }
            cx.notify();
            return;
        };

        let target_dir = if tab.sftp_follow_cwd {
            tab.session.cwd()
        } else {
            tab.sftp_cwd.clone()
        };
        let tab_id = tab.id;
        let host_label = tab.session.title_label();
        let is_guarded = guard_is_on && tab.is_production;
        tab.status_banner = Some((format!("正在检查 {target_dir}…"), false));

        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let event = match sftp.plan_upload(paths, &target_dir).await {
                Ok(plan) => UiEvent::UploadPlanned(Box::new(PlannedUpload {
                    tab_id,
                    plan,
                    host_label,
                    is_guarded,
                    gate: ConsentGate::uninvited(),
                })),
                Err(err) => UiEvent::SftpMessage {
                    tab_id,
                    msg: format!("上传失败：{err}"),
                    is_error: true,
                },
            };
            let _ = ui_tx.send(event);
        });
        cx.notify();
    }

    /// Goes ahead with an upload, or lines it up for a question to the user.
    pub fn on_upload_planned(&mut self, upload: Box<PlannedUpload>, cx: &mut Context<Self>) {
        if upload.plan.is_empty() {
            self.set_banner(upload.tab_id, Some(("没有可以上传的文件", true)));
        } else if upload.needs_consent() {
            self.set_banner(upload.tab_id, None);
            self.pending_uploads.push_back(upload);
        } else {
            self.start_upload(*upload, cx);
        }
    }

    fn set_banner(&mut self, tab_id: Uuid, banner: Option<(&str, bool)>) {
        if let Some(pane) = self.pane_by_session_id_mut(tab_id) {
            pane.status_banner = banner.map(|(text, is_error)| (text.to_string(), is_error));
        }
    }

    /// The answer to the dialog: go on, replacing what is there or leaving it alone.
    pub fn confirm_upload(&mut self, replace: bool, cx: &mut Context<Self>) {
        let ActiveModal::UploadConfirm(mut upload) =
            std::mem::replace(&mut self.modal, ActiveModal::None)
        else {
            return;
        };
        if !replace {
            upload.plan = upload.plan.without_existing();
        }
        self.start_upload(*upload, cx);
    }

    /// Replaces the files that are marked as existing, so the user must have agreed by now.
    fn start_upload(&mut self, upload: PlannedUpload, cx: &mut Context<Self>) {
        let PlannedUpload {
            tab_id, mut plan, ..
        } = upload;
        // Not the connection that it was planned on. That one may be gone by now.
        let pane = self.pane_by_session_id(tab_id);
        let Some((pane, sftp)) = pane.and_then(|pane| Some((pane, pane.session.sftp()?))) else {
            self.show_toast("原来的窗口已经关闭，没有上传", cx);
            return;
        };
        // Without its host there would be no way to go on with it.
        let host = pane.ssh_profile.as_ref();
        let host = host.filter(|host| self.is_saved_host(host));
        let host = host.map(|host| host.id.clone());
        self.upload_goes_on(&plan);
        let dir = plan.remote_dir().to_string();
        let text = format!("正在上传 {} 个文件到 {dir}…", plan.len());
        if let Some(pane) = self.pane_by_session_id_mut(tab_id) {
            pane.status_banner = Some((text, false));
            pane.sftp_tab = SftpDrawerTab::Transfers;
        }
        self.open_sftp_panel(tab_id);
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let recorded = tokio::task::spawn_blocking(move || {
                if let Some(host) = host
                    && let Err(err) = plan.keep_record(&upload_records(), &host)
                {
                    tracing::warn!("an upload is not recorded: {err}");
                }
                plan
            });
            let Ok(plan) = recorded.await else {
                return;
            };
            let result = sftp.upload(plan, true).await;
            let (msg, is_error) = describe(result, &dir);
            let _ = ui_tx.send(UiEvent::SftpMessage {
                tab_id,
                msg,
                is_error,
            });
            list_for_panel(&sftp, &ui_tx, tab_id, dir).await;
        });
        cx.notify();
    }

    pub fn render_upload_confirm_modal(
        &self,
        upload: &PlannedUpload,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let existing: Vec<String> = upload.plan.existing().map(Into::into).collect();
        let (total, replaced) = (upload.plan.len(), existing.len());
        let unnamed = replaced.saturating_sub(NAMED_FILES);
        let is_the_rest = upload.plan.is_the_rest();
        let title = match replaced {
            0 if is_the_rest => "接着上传到生产主机？".to_string(),
            0 => "上传到生产主机？".to_string(),
            n => format!("覆盖 {n} 个同名文件？"),
        };
        // To production it is graver than anywhere else.
        let (svg, color) = match (upload.is_guarded, replaced) {
            (true, _) => (Icons::SHIELD, theme.accent_red),
            (false, 0) => (Icons::UPLOAD, theme.accent_warp),
            (false, _) => (Icons::UPLOAD, theme.accent_yellow),
        };
        let host = match upload.is_guarded {
            true => format!("{} · 生产环境", upload.host_label),
            false => upload.host_label.clone(),
        };
        let what = match replaced {
            0 if is_the_rest => format!("上次没传完，还剩 {total} 个文件。"),
            0 => format!("共 {total} 个文件，那边没有同名的。"),
            _ if replaced == total => format!("要传的 {total} 个文件，那边都已经有了："),
            _ if is_the_rest => format!("还剩 {total} 个文件，其中 {replaced} 个那边已经有了："),
            _ => format!("共 {total} 个文件，其中 {replaced} 个那边已经有了："),
        };
        let files = (replaced > 0).then(|| {
            ui::code_block(theme, self.settings.font_family.clone())
                .flex()
                .flex_col()
                .gap_1()
                .children(existing.into_iter().take(NAMED_FILES).map(ui::tail_text))
                .when(unnamed > 0, |el| {
                    el.child(
                        div()
                            .text_color(theme.text_muted)
                            .child(format!("还有 {unnamed} 个")),
                    )
                })
        });
        let confirm = cx.listener(|this, _, _, cx| {
            if let ActiveModal::UploadConfirm(upload) = &this.modal
                && upload.gate.accepts_click(Instant::now())
            {
                this.confirm_upload(true, cx);
            }
        });

        ui::modal_sheet(theme, 480.0)
            .child(ui::colored_title(theme, svg, color, title))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        ui::body_text(theme, host)
                            .when(upload.is_guarded, |el| el.text_color(theme.accent_red)),
                    )
                    .child(
                        ui::tail_text(upload.plan.remote_dir().to_string())
                            .font_family(self.settings.font_family.clone())
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary),
                    ),
            )
            .child(ui::body_text(theme, what))
            .children(files)
            .child(
                ui::button_row(theme, "")
                    .child(self.close_btn("取消", cx))
                    .when(replaced > 0 && replaced < total, |el| {
                        el.child(ui::secondary_btn(
                            theme,
                            "upload-skip",
                            format!("只传另外 {} 个", total - replaced),
                            cx.listener(|this, _, _, cx| this.confirm_upload(false, cx)),
                        ))
                    })
                    .child(match replaced {
                        0 => ui::primary_btn(theme, "upload-confirm", "上传", confirm),
                        _ => ui::danger_btn(theme, "upload-confirm", "覆盖", confirm),
                    }),
            )
    }
}

fn describe(result: TransferSummary, dir: &str) -> (String, bool) {
    let TransferSummary {
        done,
        failed,
        stopped,
    } = result;
    if stopped {
        (format!("已停止上传，传完了 {done} 个文件"), false)
    } else if failed > 0 {
        let text = format!("上传完成 {done} 个，失败 {failed} 个，可以在传输列表里重试");
        (text, true)
    } else {
        (format!("上传完成：{done} 个文件已传到 {dir}"), false)
    }
}
