use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    ClipboardItem, Context, Div, FontWeight, IntoElement, KeyDownEvent, MouseButton, div,
    prelude::*, px,
};
use term_editor::EditorAction;
use term_ssh::{
    SftpClient, describe, format_permissions, join_remote_path, parse_octal_mode, remote_parent_dir,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::gpu_grid::ImeAnchorElement;
use crate::icons::{Icons, icon};
use crate::modals::{
    ActiveModal, RemoteFileEditorState, SftpChmodModalState, SftpRenameModalState,
};
use crate::pty_keys::to_editor_key_event;
use crate::tab::SftpDrawerTab;
use crate::text_field::Field;
use crate::ui;
use crate::workspace::{UiEvent, WorkspaceView};

const MAX_REMOTE_EDIT_BYTES: usize = 2 * 1024 * 1024; // 2 MiB safety cap

/// Shows in the file panel what is in a folder now.
pub(crate) async fn list_for_panel(
    sftp: &SftpClient,
    ui_tx: &mpsc::UnboundedSender<UiEvent>,
    tab_id: Uuid,
    path: String,
) {
    let entries = sftp.list_dir(&path).await.map_err(|e| describe(&e));
    // A connection that has taken over is asked for itself.
    if !sftp.is_over() {
        let _ = ui_tx.send(UiEvent::SftpListed {
            tab_id,
            path,
            entries,
        });
    }
}

impl WorkspaceView {
    /// Open a remote text file inside the built-in multi-line SFTP editor modal (`⌘S` to save back).
    pub fn open_sftp_remote_editor(&mut self, remote_path: String, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let Some(sftp) = tab.session.sftp() else {
            return;
        };
        let tab_id = tab.id;
        self.ime_marked_text = None;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::RemoteFileEditor(Box::new(RemoteFileEditorState::new_loading(
            tab_id,
            remote_path.clone(),
        )));
        cx.notify();

        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let res = sftp
                .read_text_file_checked(&remote_path, MAX_REMOTE_EDIT_BYTES)
                .await
                .map_err(|e| describe(&e));
            let _ = ui_tx.send(UiEvent::SftpFileLoaded {
                tab_id,
                remote_path,
                result: res,
            });
        });
    }

    pub fn save_sftp_remote_editor(&mut self, cx: &mut Context<Self>) {
        let (tab_id, remote_path, content) = match &mut self.modal {
            ActiveModal::RemoteFileEditor(st) if !st.loading && !st.saving => {
                st.saving = true;
                st.error = None;
                st.status = Some("正在保存…".into());
                (
                    st.tab_id,
                    st.remote_path.clone(),
                    st.editor.text().to_string(),
                )
            }
            _ => return,
        };
        let Some(pane) = self.pane_by_session_id(tab_id) else {
            return;
        };
        let Some(sftp) = pane.session.sftp() else {
            if let ActiveModal::RemoteFileEditor(st) = &mut self.modal {
                st.saving = false;
                st.error = Some("没有连上 SFTP".into());
            }
            cx.notify();
            return;
        };
        let cwd = pane.sftp_cwd.clone();
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let res = sftp
                .write_text_file(&remote_path, &content)
                .await
                .map_err(|e| describe(&e));
            if res.is_ok()
                && let Ok(entries) = sftp.list_dir(&cwd).await
            {
                let _ = ui_tx.send(UiEvent::SftpListed {
                    tab_id,
                    path: cwd,
                    entries: Ok(entries),
                });
            }
            let _ = ui_tx.send(UiEvent::SftpFileSaved {
                tab_id,
                remote_path,
                saved_content: content,
                result: res,
            });
        });
        cx.notify();
    }

    pub fn open_sftp_rename_modal(
        &mut self,
        old_path: String,
        current_name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.active_tab().map(|t| t.id) else {
            return;
        };
        self.ime_marked_text = None;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::SftpRename(SftpRenameModalState {
            tab_id,
            old_path,
            new_name: current_name,
            error: None,
        });
        cx.notify();
    }

    pub fn submit_sftp_rename(&mut self, cx: &mut Context<Self>) {
        let (tab_id, old_path, new_name) = match &mut self.modal {
            ActiveModal::SftpRename(st) => {
                let trimmed = st.new_name.trim().to_string();
                if trimmed.is_empty() || trimmed.contains('/') {
                    st.error = Some("请输入名称，里面不能有 /".into());
                    cx.notify();
                    return;
                }
                (st.tab_id, st.old_path.clone(), trimmed)
            }
            _ => return,
        };
        let parent = remote_parent_dir(&old_path).unwrap_or_else(|| "/".into());
        let new_path = join_remote_path(&parent, &new_name);
        if new_path == old_path {
            self.modal = ActiveModal::None;
            cx.notify();
            return;
        }
        let Some(pane) = self.pane_by_session_id(tab_id) else {
            return;
        };
        let Some(sftp) = pane.session.sftp() else {
            return;
        };
        let cwd = pane.sftp_cwd.clone();
        self.modal = ActiveModal::None;
        self.ime_marked_text = None;
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            match sftp.rename(&old_path, &new_path).await {
                Ok(()) => {
                    list_for_panel(&sftp, &ui_tx, tab_id, cwd).await;
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("已重命名为 {new_name}"),
                        is_error: false,
                    });
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("重命名失败：{err}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn open_sftp_chmod_modal(
        &mut self,
        remote_path: String,
        name: String,
        raw_mode: u32,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.active_tab().map(|t| t.id) else {
            return;
        };
        self.ime_marked_text = None;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::SftpChmod(SftpChmodModalState::new(
            tab_id,
            remote_path,
            name,
            raw_mode,
        ));
        cx.notify();
    }

    pub fn submit_sftp_chmod(&mut self, cx: &mut Context<Self>) {
        let (tab_id, remote_path, mode) = match &mut self.modal {
            ActiveModal::SftpChmod(st) => {
                let Some(parsed) = parse_octal_mode(&st.mode_octal) else {
                    st.error = Some("权限是 3 到 4 位数字，比如 644".into());
                    cx.notify();
                    return;
                };
                (st.tab_id, st.remote_path.clone(), parsed)
            }
            _ => return,
        };
        let Some(pane) = self.pane_by_session_id(tab_id) else {
            return;
        };
        let Some(sftp) = pane.session.sftp() else {
            return;
        };
        let cwd = pane.sftp_cwd.clone();
        self.modal = ActiveModal::None;
        self.ime_marked_text = None;
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            match sftp.chmod(&remote_path, mode).await {
                Ok(()) => {
                    list_for_panel(&sftp, &ui_tx, tab_id, cwd).await;
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("已修改权限为 {:04o}", mode & 0o7777),
                        is_error: false,
                    });
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("修改权限失败：{err}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    /// Download either a single remote file OR an entire remote folder recursively into `~/Downloads`.
    pub fn download_sftp_path(
        &mut self,
        remote_path: String,
        is_dir: bool,
        cx: &mut Context<Self>,
    ) {
        if !is_dir {
            self.download_sftp_file(remote_path, cx);
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let Some(sftp) = tab.session.sftp() else {
            return;
        };
        let tab_id = tab.id;
        let dest = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
        tab.status_banner = Some((format!("正在下载文件夹 {remote_path}…"), false));
        tab.sftp_tab = SftpDrawerTab::Transfers;
        self.open_sftp_panel(tab_id);
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            match sftp.download_dir(&remote_path, &dest).await {
                Ok((folder, result)) => {
                    let folder = folder.display();
                    let term_ssh::TransferSummary { done, failed, .. } = result;
                    let msg = if result.stopped {
                        format!("已停止下载，{done} 个文件已保存到 {folder}")
                    } else if failed > 0 {
                        format!("{done} 个文件已下载到 {folder}，{failed} 个没有成功")
                    } else {
                        format!("{done} 个文件已下载到 {folder}")
                    };
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg,
                        is_error: failed > 0,
                    });
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::SftpMessage {
                        tab_id,
                        msg: format!("下载失败：{err}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn handle_remote_editor_key(
        &mut self,
        st: &mut RemoteFileEditorState,
        ev: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let ks = &ev.keystroke;
        let key = ks.key.to_lowercase();
        if ks.modifiers.secondary(cx) {
            match key.as_str() {
                "s" => {
                    // Caller triggers save after restoring modal
                    return false;
                }
                "a" => {
                    st.editor.select_all();
                    return true;
                }
                "c" => {
                    if let Some(sel) = st.editor.selected_text() {
                        cx.write_to_clipboard(ClipboardItem::new_string(sel.to_string()));
                    }
                    return true;
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        st.editor.insert_str(&text);
                        st.status = None;
                    }
                    return true;
                }
                _ => {}
            }
        }
        if key == "enter" {
            st.editor.insert_newline();
            st.status = None;
            return true;
        }
        if key == "tab" {
            st.editor.insert_str("    ");
            st.status = None;
            return true;
        }
        let ed_ev = to_editor_key_event(ev, &st.editor);
        if let EditorAction::Cut(text) = st.editor.handle_key(&ed_ev) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        st.status = None;
        true
    }

    pub fn render_remote_file_editor_modal(
        &self,
        st: &RemoteFileEditorState,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let is_changed = st.is_dirty();
        let (cur_line, cur_col) = st.editor.cursor_line_col();
        let lines: Vec<String> = st.editor.lines().into_iter().map(str::to_string).collect();
        let place = format!("第 {} 行，第 {} 列", cur_line + 1, cur_col + 1);
        let path = st.remote_path.clone();
        let state = match (&st.status, is_changed) {
            (_, true) => "有改动还没保存".to_string(),
            (Some(status), false) => status.clone(),
            (None, false) => String::new(),
        };

        ui::flush_sheet(theme, 780.0)
            .max_h(self.modal_max_h(620.0))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.0))
                    .px_4()
                    .py_3()
                    .rounded_t(ui::POPOVER_INNER_RADIUS)
                    .bg(theme.sidebar_bg)
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .child(icon(Icons::FILE_TEXT, px(16.0), theme.accent_blue))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_command)
                                            .child(st.file_name.clone()),
                                    )
                                    .when(is_changed, |el| {
                                        el.child(ui::dot(7.0, theme.accent_yellow))
                                    }),
                            )
                            .child(
                                ui::tail_text(st.remote_path.clone())
                                    .font_family(mono.clone())
                                    .text_size(px(10.5))
                                    .text_color(theme.text_muted),
                            ),
                    )
                    .child(ui::row_action(
                        theme,
                        "sftp-ed-copy-path",
                        "复制路径",
                        cx.listener(move |this, _, _, cx| {
                            this.copy_text(path.clone(), "已复制路径", cx);
                        }),
                    )),
            )
            .children(
                st.error
                    .clone()
                    .map(|err| ui::error_strip(theme, err).flex_shrink_0().mx_4().mt_3()),
            )
            .child(
                div()
                    .id("sftp-editor-body")
                    .track_scroll(&st.scroll_handle)
                    .flex_1()
                    .min_h(px(360.0_f32.min(self.window_h - 200.0)))
                    .max_h(px(480.0))
                    .overflow_y_scroll()
                    .bg(theme.app_bg)
                    .py_2()
                    .font_family(mono.clone())
                    .text_size(px(12.5))
                    .line_height(px(20.0))
                    .map(|body| {
                        if st.loading {
                            body.child(
                                div()
                                    .px_4()
                                    .py_8()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child("正在读取…"),
                            )
                        } else {
                            body.children(lines.into_iter().enumerate().map(|(lidx, line)| {
                                let is_cur = lidx == cur_line;
                                let mono_line = mono.clone();
                                let line_render = if is_cur {
                                    let chars: Vec<char> = line.chars().collect();
                                    let split = cur_col.min(chars.len());
                                    let before: String = chars[..split].iter().collect();
                                    let after: String = chars[split..].iter().collect();
                                    let marked = self.ime_marked_text.clone();
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_nowrap()
                                        .child(before)
                                        .when_some(marked, |m, txt| {
                                            m.child(
                                                div()
                                                    .bg(theme.selection_bg)
                                                    .border_b_1()
                                                    .border_color(theme.accent_warp)
                                                    .child(txt),
                                            )
                                        })
                                        .child(ui::caret(theme, 15.0))
                                        // Typed text only reaches the editor through this anchor.
                                        .child(ImeAnchorElement::new(
                                            self.focus_handle.clone(),
                                            cx.entity(),
                                            Rc::clone(&self.ime_anchor_bounds),
                                            px(18.0),
                                        ))
                                        .child(after)
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_nowrap()
                                        .child(if line.is_empty() {
                                            " ".to_string()
                                        } else {
                                            line
                                        })
                                        .into_any_element()
                                };

                                div()
                                    .id(("sftp-ed-line", lidx))
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .px_3()
                                    .bg(if is_cur { theme.hover_bg } else { theme.app_bg })
                                    .cursor_text()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if let ActiveModal::RemoteFileEditor(ed) =
                                                &mut this.modal
                                            {
                                                let col = ed
                                                    .editor
                                                    .lines()
                                                    .get(lidx)
                                                    .map(|l| l.chars().count())
                                                    .unwrap_or(0);
                                                ed.editor.set_cursor_line_col(lidx, col, false);
                                                cx.notify();
                                            }
                                        }),
                                    )
                                    .child(
                                        div()
                                            .w(px(36.0))
                                            .flex_shrink_0()
                                            .font_family(mono_line)
                                            .text_size(px(11.0))
                                            .text_color(if is_cur {
                                                theme.text_primary
                                            } else {
                                                theme.text_muted
                                            })
                                            .child(format!("{:>4}", lidx + 1)),
                                    )
                                    .child(line_render)
                            }))
                        }
                    }),
            )
            .child(
                ui::sheet_footer(theme)
                    .px_4()
                    .rounded_b(ui::POPOVER_INNER_RADIUS)
                    .bg(theme.sidebar_bg)
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(place)
                    .child(div().flex_1().pl_2().child(state))
                    .child(self.close_btn("关闭", cx))
                    .child(ui::primary_btn(
                        theme,
                        "sftp-ed-save",
                        match st.saving {
                            true => "保存中…",
                            false => "保存",
                        },
                        cx.listener(|this, _, _, cx| this.save_sftp_remote_editor(cx)),
                    )),
            )
    }

    pub fn render_sftp_rename_modal(
        &self,
        st: &SftpRenameModalState,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        ui::modal_sheet(theme, 400.0)
            .child(ui::modal_title(theme, Icons::EDIT, "重命名远程文件"))
            .children(st.error.clone().map(|err| ui::error_strip(theme, err)))
            .child(self.dialog_input(Field::FileName, true, &st.new_name, "", cx))
            .child(
                ui::button_row(theme, "Enter 确认 · Esc 取消")
                    .child(self.close_btn("取消", cx))
                    .child(ui::primary_btn(
                        theme,
                        "sftp-rename-ok",
                        "重命名",
                        cx.listener(|this, _, _, cx| this.submit_sftp_rename(cx)),
                    )),
            )
    }

    pub fn render_sftp_chmod_modal(&self, st: &SftpChmodModalState, cx: &mut Context<Self>) -> Div {
        const LABEL_W: f32 = 56.0;
        const PRESETS: [(&str, u32); 4] = [
            ("0644 文件", 0o644),
            ("0755 程序或文件夹", 0o755),
            ("0600 只有自己", 0o600),
            ("0700 只有自己，可执行", 0o700),
        ];
        // Whom the bits are for, and by how much they are shifted.
        const WHO: [(&str, u32); 3] = [("所有者", 6), ("用户组", 3), ("其他人", 0)];
        const WHAT: [(&str, u32); 3] = [("读", 0o4), ("写", 0o2), ("执行", 0o1)];
        let theme = self.theme;
        let bits = st.mode_bits;
        let rows = WHO.map(|(who, shift)| {
            let boxes = WHAT.map(|(what, bit)| {
                let mask = bit << shift;
                ui::checkbox_row(
                    theme,
                    format!("chmod-{mask}"),
                    what,
                    bits & mask != 0,
                    cx.listener(move |this, _, _, cx| {
                        if let ActiveModal::SftpChmod(st) = &mut this.modal {
                            st.toggle_bit(mask);
                        }
                        cx.notify();
                    }),
                )
                .w(px(72.0))
            });
            ui::form_row(theme, LABEL_W, who, div().flex().children(boxes))
        });
        let presets = PRESETS.into_iter().enumerate().map(|(i, (label, mode))| {
            ui::suggestion(
                theme,
                ("chmod-preset", i),
                label,
                bits == mode,
                cx.listener(move |this, _, _, cx| {
                    if let ActiveModal::SftpChmod(st) = &mut this.modal {
                        st.mode_bits = mode;
                        st.mode_octal = term_ssh::format_octal_mode(mode);
                        st.error = None;
                    }
                    cx.notify();
                }),
            )
        });
        let presets = div().flex().flex_wrap().gap_1().children(presets);
        let mode = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                self.dialog_input(Field::FileMode, true, &st.mode_octal, "0644", cx)
                    .w(px(80.0))
                    .font_family(self.settings.font_family.clone()),
            )
            .child(
                div()
                    .font_family(self.settings.font_family.clone())
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(format_permissions(bits, false, false)),
            );

        ui::modal_sheet(theme, 460.0)
            .child(ui::modal_title(
                theme,
                Icons::LOCK,
                format!("修改权限 (chmod) · {}", st.name),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(rows)
                    .child(ui::form_row(theme, LABEL_W, "数字", mode))
                    .child(ui::form_row(theme, LABEL_W, "常用", presets).items_start()),
            )
            .children(st.error.clone().map(|err| ui::error_strip(theme, err)))
            .child(
                ui::button_row(theme, "Enter 确认 · Esc 取消")
                    .child(self.close_btn("取消", cx))
                    .child(ui::primary_btn(
                        theme,
                        "sftp-chmod-ok",
                        "修改权限",
                        cx.listener(|this, _, _, cx| this.submit_sftp_chmod(cx)),
                    )),
            )
    }
}
