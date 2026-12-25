//! The panel on the right of an SSH session: the files of the host, the transfers, and the
//! forwarded ports.

use std::cmp::Ordering;

use gpui::{
    Context, Div, FontWeight, Hsla, MouseButton, SharedString, Stateful, div, prelude::*, px,
};
use term_ssh::{
    ForwardKind, RemoteEntry, TransferDirection, TransferStatus, TransferTask, TunnelStatus,
    UnfinishedUpload, format_human_size,
};
use uuid::Uuid;

use crate::icons::{Icons, icon, make_tooltip};
use crate::modals::{ActiveModal, ConfirmState, PasswordPromptState};
use crate::start_page::describe_unfinished;
use crate::tab::{QuickTunnelDraft, SftpDrawerTab, SftpSortKey, TerminalTab};
use crate::text_field::Field;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

impl WorkspaceView {
    pub fn render_sftp_drawer(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let Some(tab) = self.active_tab() else {
            return div();
        };
        let has_sftp = tab.session.has_sftp();
        let sftp = tab.session.sftp();
        let transfers = sftp
            .as_ref()
            .map(|sftp| sftp.transfers_snapshot())
            .unwrap_or_default();
        let cut_off = self.cut_off_uploads(tab);
        let tunnels = tab
            .session
            .tunnels()
            .map(|tunnels| tunnels.statuses())
            .unwrap_or_default();
        self.sftp_ticker_view
            .update(cx, |view, _| view.sync_from_workspace(theme, sftp));

        let going = transfers.iter().any(|t| !t.status.is_finished());
        let running = tunnels.iter().filter(|t| t.running).count();
        let parts = [
            (SftpDrawerTab::Files, "文件", 0, false),
            (
                SftpDrawerTab::Transfers,
                "传输",
                transfers.len() + cut_off.len(),
                going,
            ),
            (SftpDrawerTab::Tunnels, "端口转发", running, true),
        ];
        let parts = parts
            .into_iter()
            .enumerate()
            .map(|(i, (part, label, count, is_busy))| {
                let is_shown = tab.sftp_tab == part;
                div()
                    .id(("sftp-part", i))
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .h(px(27.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .map(|el| match is_shown {
                        true => el
                            .bg(theme.active_tab_bg)
                            .shadow(theme.card_shadow())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command),
                        false => el
                            .text_color(theme.text_secondary)
                            .hover(move |s| s.bg(theme.hover_bg)),
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(tab) = this.active_tab_mut() {
                                tab.sftp_tab = part;
                            }
                            cx.notify();
                        }),
                    )
                    .child(label)
                    .when(count > 0, |el| el.child(count_badge(theme, count, is_busy)))
            });
        let has_parts = has_sftp || tab.session.tunnels().is_some();
        let parts = has_parts.then(|| {
            div()
                .flex()
                .flex_shrink_0()
                .gap_1()
                .px(px(10.0))
                .py(px(6.0))
                .border_b_1()
                .border_color(theme.border_subtle)
                .children(parts)
        });

        div()
            .flex()
            .flex_col()
            .w(px(self.sftp_panel_w()))
            .flex_shrink_0()
            .h_full()
            .bg(theme.sidebar_bg)
            .border_l_1()
            .border_color(theme.border_subtle)
            .child(self.render_sftp_header(tab, cx))
            .children(parts)
            .child(match tab.sftp_tab {
                SftpDrawerTab::Tunnels => self.render_tunnels(tab, tunnels, cx),
                _ if !has_sftp => self.render_sftp_missing(tab, cx),
                SftpDrawerTab::Files => self.render_files(tab, cx),
                SftpDrawerTab::Transfers => self.render_transfers(tab.id, transfers, cut_off, cx),
            })
    }

    fn render_sftp_header(&self, tab: &TerminalTab, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let (tab_id, cwd) = (tab.id, tab.sftp_cwd.clone());
        let (is_wide, follows) = (tab.sftp_wide, tab.sftp_follow_cwd);
        let has_sftp = tab.session.has_sftp();
        let files = (has_sftp && tab.sftp_tab == SftpDrawerTab::Files).then(|| {
            [
                ui::icon_btn(
                    theme,
                    "sftp-follow",
                    if follows { Icons::LINK } else { Icons::LOCK },
                    match follows {
                        true => "自动跟随终端里的 cd（点击固定在这里）",
                        false => "固定在这个文件夹（点击跟随终端里的 cd）",
                    },
                    follows,
                    cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.sftp_follow_cwd = !tab.sftp_follow_cwd;
                            if tab.sftp_follow_cwd {
                                let (id, cwd) = (tab.id, tab.session.cwd());
                                this.refresh_sftp_dir(id, cwd, cx);
                                return;
                            }
                        }
                        cx.notify();
                    }),
                ),
                ui::icon_btn(
                    theme,
                    "sftp-upload",
                    Icons::UPLOAD,
                    "上传本地文件或文件夹",
                    false,
                    cx.listener(|this, _, _, cx| this.prompt_sftp_upload(cx)),
                ),
                ui::icon_btn(
                    theme,
                    "sftp-up",
                    Icons::FOLDER_UP,
                    "返回上级目录",
                    false,
                    cx.listener(|this, _, _, cx| this.navigate_sftp_up(cx)),
                ),
                ui::icon_btn(
                    theme,
                    "sftp-mkdir",
                    Icons::FOLDER_PLUS,
                    "新建文件夹",
                    false,
                    cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.sftp_new_folder_name = Some(String::new());
                        }
                        cx.notify();
                    }),
                ),
            ]
        });
        let general = has_sftp.then(|| {
            [
                ui::icon_btn(
                    theme,
                    "sftp-refresh",
                    Icons::REFRESH,
                    "刷新",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        this.refresh_sftp_dir(tab_id, cwd.clone(), cx);
                    }),
                ),
                ui::icon_btn(
                    theme,
                    "sftp-width-toggle",
                    Icons::SIDEBAR,
                    match is_wide {
                        true => "收窄面板",
                        false => "加宽面板",
                    },
                    is_wide,
                    cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.sftp_wide = !tab.sftp_wide;
                        }
                        cx.notify();
                    }),
                ),
            ]
        });
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .h(ui::PANEL_HEADER_H)
            .pl_3()
            .pr_2()
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_command)
                    .child(icon(Icons::FOLDER, px(14.0), theme.accent_warp))
                    .child("SFTP 传输"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .children(files.into_iter().flatten())
                    .children(general.into_iter().flatten()),
            )
    }

    /// There is no channel for files (yet).
    fn render_sftp_missing(&self, tab: &TerminalTab, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let tab_id = tab.id;
        let unlock = tab.pending_sidecar_profile.clone().map(|profile| {
            ui::primary_btn(
                theme,
                "unlock-sidecar-sftp",
                "输入密码启用 SFTP",
                cx.listener(move |this, _, _, cx| {
                    this.modal = ActiveModal::PasswordPrompt(Box::new(PasswordPromptState {
                        profile: profile.clone(),
                        sidecar_for_tab: Some(tab_id),
                        password: String::new(),
                        save_to_vault: true,
                        error: None,
                    }));
                    cx.notify();
                }),
            )
        });
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_3()
            .p_4()
            .text_size(px(12.0))
            .text_color(theme.text_secondary)
            .child(match tab.sidecar_needs_password {
                true => "这是在终端里用 ssh 登录的，再输一次密码，就能拖拽上传文件、补全远程路径。",
                false => "正在建立 SFTP 通道…",
            })
            .children(unlock)
    }

    // ---------------------------------------------------------------------------------------------
    // Files
    // ---------------------------------------------------------------------------------------------

    fn render_files(&self, tab: &TerminalTab, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let query = tab.sftp_search.trim();
        let entries = shown_entries(tab);
        let is_empty = entries.is_empty() && !tab.sftp_loading && tab.sftp_error.is_none();
        let rows = entries
            .into_iter()
            .enumerate()
            .map(|(i, entry)| self.render_file_row(i, entry, tab, cx))
            .collect::<Vec<_>>();
        let place = div()
            .id("sftp-cwd")
            .flex_shrink_0()
            .px_3()
            .py(px(6.0))
            .bg(theme.surface_elevated)
            .border_b_1()
            .border_color(theme.border_subtle)
            .font_family(self.settings.font_family.clone())
            .text_size(px(12.0))
            .text_color(theme.text_secondary)
            .tooltip(make_tooltip(tab.sftp_cwd.clone(), theme))
            .child(ui::tail_text(tab.sftp_cwd.clone()));
        let new_folder = tab.sftp_new_folder_name.as_ref().map(|name| {
            self.dialog_input(
                Field::FolderName,
                true,
                name,
                "新建目录：输入名称，Enter 确认，Esc 取消",
                cx,
            )
        });
        let search = ui::input_box(theme, tab.sftp_search_focused)
            .id("sftp-search-input")
            .flex_1()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.ssh_manager.search_focused = false;
                    if let Some(tab) = this.active_tab_mut() {
                        tab.sftp_search_focused = true;
                    }
                    cx.notify();
                }),
            )
            .child(icon(Icons::SEARCH, px(12.0), theme.text_muted))
            .child(self.render_field(Field::FileQuery, &tab.sftp_search, "搜索文件名…", 14.0, cx));
        let sorts = [SftpSortKey::Name, SftpSortKey::Size, SftpSortKey::Modified];
        let sorts = sorts.into_iter().enumerate().map(|(i, key)| {
            let label = match (tab.sftp_sort_key == key, tab.sftp_sort_asc) {
                (true, true) => format!("{}↑", key.label()),
                (true, false) => format!("{}↓", key.label()),
                (false, _) => key.label().to_string(),
            };
            ui::suggestion(
                theme,
                ("sftp-sort", i),
                label,
                tab.sftp_sort_key == key,
                cx.listener(move |this, _, _, cx| {
                    if let Some(tab) = this.active_tab_mut() {
                        if tab.sftp_sort_key == key {
                            tab.sftp_sort_asc = !tab.sftp_sort_asc;
                        } else {
                            tab.sftp_sort_key = key;
                            tab.sftp_sort_asc = key == SftpSortKey::Name;
                        }
                    }
                    cx.notify();
                }),
            )
            .flex_shrink_0()
        });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(place)
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .px(px(10.0))
                    .pt_2()
                    .children(new_folder)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(search)
                            .children(sorts),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_dashed()
                            .border_color(theme.border_strong)
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .child("拖入文件/文件夹上传 · 双击文本文件在线编辑"),
                    ),
            )
            .child(
                div()
                    .id("sftp-entries-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .when(tab.sftp_loading, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .px_2()
                                .py_1()
                                .text_size(px(12.0))
                                .text_color(theme.text_muted)
                                .child("正在读取远程目录…"),
                        )
                    })
                    .when(is_empty, |el| {
                        el.child(match query.is_empty() {
                            true => ui::empty_state(theme, "空文件夹", ""),
                            false => ui::empty_state(theme, "没有匹配的文件", "只在这个文件夹里找"),
                        })
                    })
                    .children(
                        tab.sftp_error
                            .clone()
                            .map(|err| ui::error_strip(theme, err).flex_shrink_0().px_2()),
                    )
                    .children(rows),
            )
            // It moves by itself while files are on their way.
            .child(self.sftp_ticker_view.clone())
    }

    fn render_file_row(
        &self,
        i: usize,
        entry: RemoteEntry,
        tab: &TerminalTab,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let tab_id = tab.id;
        let RemoteEntry {
            name,
            full_path: path,
            is_dir,
            raw_mode,
            size,
            ..
        } = entry;
        let hover: SharedString = format!("sftp-row-{i}").into();
        let note = |text: String| {
            div()
                .flex_shrink_0()
                .text_size(px(10.5))
                .text_color(theme.text_muted)
                .child(text)
        };
        let mode = (tab.sftp_wide && raw_mode > 0).then(|| {
            note(term_ssh::format_octal_mode(raw_mode))
                .font_family(self.settings.font_family.clone())
                .text_size(px(10.0))
        });
        let size = (!is_dir).then(|| note(format_human_size(size)));

        let edit = (!is_dir).then(|| {
            let path = path.clone();
            ui::icon_btn(
                theme,
                format!("sftp-edit-{i}"),
                Icons::EDIT,
                "在线编辑（或双击）",
                false,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_sftp_remote_editor(path.clone(), cx);
                }),
            )
        });
        let actions = {
            let [rename, chmod, copy, download, delete] = std::array::from_fn(|_| path.clone());
            let (old_name, mode_of) = (name.clone(), name.clone());
            [
                ui::icon_btn(
                    theme,
                    format!("sftp-ren-{i}"),
                    Icons::FILE_TEXT,
                    "重命名",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_sftp_rename_modal(rename.clone(), old_name.clone(), cx);
                    }),
                ),
                ui::icon_btn(
                    theme,
                    format!("sftp-chmod-{i}"),
                    Icons::LOCK,
                    "修改权限 (chmod)",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_sftp_chmod_modal(chmod.clone(), mode_of.clone(), raw_mode, cx);
                    }),
                ),
                ui::icon_btn(
                    theme,
                    format!("sftp-cp-{i}"),
                    Icons::COPY,
                    "复制完整路径",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.copy_text(copy.clone(), "已复制路径", cx);
                    }),
                ),
                ui::icon_btn(
                    theme,
                    format!("sftp-dl-{i}"),
                    Icons::DOWNLOAD,
                    match is_dir {
                        true => "把整个文件夹下载到「下载」",
                        false => "下载到「下载」文件夹",
                    },
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.download_sftp_path(download.clone(), is_dir, cx);
                    }),
                ),
                ui::icon_btn(
                    theme,
                    format!("sftp-rm-{i}"),
                    Icons::TRASH,
                    "删除",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.ask_first(ConfirmState::remote_entry(delete.clone(), is_dir), cx);
                    }),
                ),
            ]
        };

        div()
            .id(("sftp-row", i))
            .group(hover.clone())
            .relative()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .h(px(29.0))
            .px_2()
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    if let Some(tab) = this.active_tab_mut() {
                        tab.sftp_search_focused = false;
                        tab.sftp_follow_cwd &= !is_dir;
                    }
                    if is_dir {
                        this.refresh_sftp_dir(tab_id, path.clone(), cx);
                    } else if ev.click_count >= 2 {
                        this.open_sftp_remote_editor(path.clone(), cx);
                    }
                }),
            )
            .child(match is_dir {
                true => icon(Icons::FOLDER, px(13.0), theme.accent_blue),
                false => icon(Icons::FILE, px(13.0), theme.text_muted),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(match is_dir {
                        true => theme.accent_blue,
                        false => theme.text_primary,
                    })
                    .child(name),
            )
            .children(mode)
            .children(size)
            // On top of the size instead of beside it, so that the name gets all the room.
            .child(
                div()
                    .absolute()
                    .right(px(2.0))
                    .top(px(2.5))
                    .flex()
                    .items_center()
                    .rounded(ui::CONTROL_RADIUS)
                    .bg(theme.popup_bg)
                    .opacity(0.0)
                    .group_hover(hover, |s| s.opacity(1.0))
                    .children(edit)
                    .children(actions),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // Transfers
    // ---------------------------------------------------------------------------------------------

    fn render_transfers(
        &self,
        tab_id: Uuid,
        transfers: Vec<TransferTask>,
        cut_off: Vec<UnfinishedUpload>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let going = transfers.iter().filter(|t| !t.status.is_finished());
        let (count, speed) = going.fold((0, 0.0), |(n, sum), t| (n + 1, sum + t.speed_bps));
        let summary = match count {
            0 => format!("全部任务 {} 项", transfers.len()),
            _ if speed < 1.0 => format!("进行中 {count}"),
            _ => format!(
                "进行中 {count} · 总速度 {}/s",
                format_human_size(speed as u64)
            ),
        };
        let has_finished = transfers.len() > count;
        let has_tasks = !transfers.is_empty();
        let is_empty = !has_tasks && cut_off.is_empty();
        let cut_off = cut_off
            .into_iter()
            .enumerate()
            .map(|(i, upload)| self.render_cut_off_upload(i, upload, cx))
            .collect::<Vec<_>>();
        let rows = transfers
            .into_iter()
            .rev()
            .enumerate()
            .map(|(i, task)| self.render_transfer_row(i, tab_id, task, cx))
            .collect::<Vec<_>>();
        let head = has_tasks.then(|| {
            strip(theme)
                .child(div().flex_1().child(summary))
                .when(count > 0, |el| {
                    el.child(ui::row_action(
                        theme,
                        "cancel-all-transfers",
                        "全部取消",
                        cx.listener(|this, _, _, cx| {
                            if let Some(sftp) = this.active_tab().and_then(|t| t.session.sftp()) {
                                sftp.cancel_all_transfers();
                            }
                            cx.notify();
                        }),
                    ))
                })
                .when(has_finished, |el| {
                    el.child(ui::row_action(
                        theme,
                        "clear-transfers",
                        "清空已完成",
                        cx.listener(|this, _, _, cx| {
                            if let Some(sftp) = this.active_tab().and_then(|t| t.session.sftp()) {
                                sftp.clear_finished_transfers();
                            }
                            cx.notify();
                        }),
                    ))
                })
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(head)
            .child(
                div()
                    .id("sftp-transfers-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_2()
                    .p(px(10.0))
                    .when(is_empty, |el| {
                        el.child(ui::empty_state(
                            theme,
                            "没有传输任务",
                            "把文件或文件夹拖进窗口，或者点上面的上传按钮",
                        ))
                    })
                    .children(cut_off)
                    .children(rows),
            )
    }

    /// An upload that can go on where it has got to.
    fn render_cut_off_upload(
        &self,
        i: usize,
        upload: UnfinishedUpload,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let (what, about) = describe_unfinished(&upload);
        let (resumed, dropped) = (upload.clone(), upload);
        small_card(theme, theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(Icons::UPLOAD, px(13.0), theme.accent_yellow))
                    .child(
                        card_name(theme, format!("{what}没传完")).font_weight(FontWeight::MEDIUM),
                    )
                    .child(ui::row_action(
                        theme,
                        format!("take-up-{i}"),
                        "接着传",
                        cx.listener(move |this, _, _, cx| {
                            this.go_on_with_upload(resumed.clone(), cx);
                        }),
                    ))
                    .child(ui::icon_btn(
                        theme,
                        format!("forget-upload-{i}"),
                        Icons::TRASH,
                        "移除记录",
                        false,
                        cx.listener(move |this, _, _, cx| this.forget_upload(&dropped, cx)),
                    )),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_secondary)
                    .child(about),
            )
    }

    fn render_transfer_row(
        &self,
        i: usize,
        tab_id: Uuid,
        task: TransferTask,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let id = task.id;
        let is_going = !task.status.is_finished();
        let ratio = task.progress_ratio();
        let (state, color, error) = match &task.status {
            TransferStatus::Pending => ("排队中".to_string(), theme.text_secondary, None),
            TransferStatus::InProgress => (
                format!("{}%", (ratio * 100.0).round()),
                theme.accent_warp,
                None,
            ),
            TransferStatus::Completed => ("已完成".to_string(), theme.accent_green, None),
            TransferStatus::Cancelled => ("已取消".to_string(), theme.text_muted, None),
            TransferStatus::Failed(err) => {
                ("失败".to_string(), theme.accent_red, Some(err.clone()))
            }
        };
        let (svg, way) = match task.direction {
            TransferDirection::Upload => (Icons::UPLOAD, "上传"),
            TransferDirection::Download => (Icons::DOWNLOAD, "下载"),
        };
        let size = match task.total_bytes {
            0 => format_human_size(task.bytes_done),
            total => format!(
                "{} / {}",
                format_human_size(task.bytes_done),
                format_human_size(total)
            ),
        };
        // How fast it is and how long it will take, and afterwards when it was.
        let time = match is_going {
            true => [task.format_speed(), task.format_eta()]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
            false => task.started_at.format("%H:%M:%S").to_string(),
        };

        // What can be done about it now.
        type Act = Box<dyn Fn(&mut WorkspaceView, &mut Context<WorkspaceView>)>;
        let mut acts: Vec<(&[u8], &str, Act)> = Vec::new();
        if is_going {
            acts.push((
                Icons::CLOSE,
                "取消传输",
                Box::new(move |this, cx| {
                    if let Some(sftp) = this.active_tab().and_then(|t| t.session.sftp()) {
                        sftp.cancel_transfer(id);
                    }
                    cx.notify();
                }),
            ));
        }
        if matches!(
            task.status,
            TransferStatus::Failed(_) | TransferStatus::Cancelled
        ) {
            acts.push((
                Icons::REFRESH,
                "重试传输",
                Box::new(move |this, cx| this.retry_sftp_transfer(tab_id, id, cx)),
            ));
        }
        if matches!(task.status, TransferStatus::Completed)
            && task.direction == TransferDirection::Download
        {
            let path = task.local_path.clone();
            let label = match cfg!(target_os = "macos") {
                true => "在访达中显示",
                false => "打开所在文件夹",
            };
            acts.push((
                Icons::FOLDER,
                label,
                Box::new(move |_, cx| cx.reveal_path(&path)),
            ));
        }
        if !is_going {
            acts.push((
                Icons::TRASH,
                "移除记录",
                Box::new(move |this, cx| {
                    if let Some(sftp) = this.active_tab().and_then(|t| t.session.sftp()) {
                        sftp.remove_transfer(id);
                    }
                    cx.notify();
                }),
            ));
        }
        let actions = acts.into_iter().enumerate().map(|(n, (svg, label, act))| {
            ui::icon_btn(
                theme,
                format!("transfer-{i}-{n}"),
                svg,
                label,
                false,
                cx.listener(move |this, _, _, cx| act(this, cx)),
            )
        });
        let actions = actions.collect::<Vec<_>>();

        small_card(theme, theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(svg, px(13.0), color))
                    .child(card_name(theme, task.file_name.clone()).font_weight(FontWeight::MEDIUM))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .child(state),
                    )
                    .child(div().flex().flex_shrink_0().children(actions)),
            )
            .child(
                div()
                    .id(("transfer-path", i))
                    .truncate()
                    .font_family(self.settings.font_family.clone())
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .tooltip(make_tooltip(task.remote_path.clone(), theme))
                    .child(format!("{way} · {}", task.remote_path)),
            )
            .child(ui::meter((ratio * 100.0).max(1.5), 4.5, color))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .text_size(px(10.5))
                    .text_color(theme.text_secondary)
                    .child(size)
                    .child(time),
            )
            .children(error.map(|err| ui::error_text(theme, err)))
    }

    // ---------------------------------------------------------------------------------------------
    // Forwarded ports
    // ---------------------------------------------------------------------------------------------

    fn render_tunnels(
        &self,
        tab: &TerminalTab,
        mut tunnels: Vec<TunnelStatus>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let draft = &tab.tunnel_draft;
        let is_open = draft.open;
        let host_profile = tab.ssh_profile.clone();
        let daemon_snaps = host_profile
            .as_ref()
            .map(|hp| {
                self.shared
                    .tunnel_daemon
                    .snapshots()
                    .into_iter()
                    .filter(|s| s.host_id == hp.id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        // Merge any persistent daemon rules for this host into the tab drawer view so the user sees
        // both session-scoped and always-on persistent tunnels in one place.
        for snap in &daemon_snaps {
            if let Some(existing) = tunnels.iter_mut().find(|t| t.rule.id == snap.rule.id) {
                existing.running = true;
                existing.active_conns = snap.active_conns;
                existing.bytes_tx = snap.bytes_tx;
                existing.bytes_rx = snap.bytes_rx;
                existing.error = snap.error.clone();
            } else {
                tunnels.push(TunnelStatus {
                    rule: snap.rule.clone(),
                    running: true,
                    active_conns: snap.active_conns,
                    bytes_tx: snap.bytes_tx,
                    bytes_rx: snap.bytes_rx,
                    error: snap.error.clone(),
                });
            }
        }

        let form = is_open.then(|| self.render_tunnel_form(draft, cx));
        let is_empty = tunnels.is_empty() && !is_open;
        let running = tunnels.iter().filter(|t| t.running).count();
        let summary = format!("运行中 {running} / 共 {} 条", tunnels.len());
        let rows = tunnels
            .into_iter()
            .enumerate()
            .map(|(i, tunnel)| {
                let is_daemon = host_profile.as_ref().is_some_and(|hp| {
                    self.shared
                        .tunnel_daemon
                        .is_rule_active(&hp.id, &tunnel.rule.id)
                });
                self.render_tunnel_row(i, tab.id, host_profile.clone(), is_daemon, tunnel, cx)
            })
            .collect::<Vec<_>>();
        let host_id_for_center = host_profile.as_ref().map(|h| h.id.clone());
        let head = strip(theme)
            .child(div().flex_1().child(summary))
            .child(ui::row_action(
                theme,
                "open-persistent-tunnels",
                "常驻中心",
                cx.listener(move |this, _, _, cx| {
                    this.open_tunnels_page(host_id_for_center.clone(), cx);
                }),
            ))
            .child(ui::row_action(
                theme,
                "toggle-quick-tunnel",
                if is_open { "取消" } else { "+ 新建隧道" },
                cx.listener(|this, _, _, cx| {
                    if let Some(tab) = this.active_tab_mut() {
                        match tab.tunnel_draft.open {
                            true => tab.tunnel_draft.open = false,
                            false => tab.tunnel_draft = QuickTunnelDraft::new_open(),
                        }
                    }
                    cx.notify();
                }),
            ));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(head)
            .children(form)
            .child(
                div()
                    .id("tunnels-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_2()
                    .p(px(10.0))
                    .when(is_empty, |el| {
                        el.child(ui::empty_state(
                            theme,
                            "没有端口转发",
                            "点右上角「+ 新建隧道」，或在主机管理里给这台主机预先设好",
                        ))
                    })
                    .children(rows),
            )
    }

    fn render_tunnel_row(
        &self,
        i: usize,
        tab_id: Uuid,
        host_profile: Option<term_ssh::SshHostProfile>,
        is_daemon: bool,
        tunnel: TunnelStatus,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let (rule, is_running) = (tunnel.rule.clone(), tunnel.running);
        let rule_id = tunnel.rule.id.clone();
        let (state, edge) = match is_running {
            true => (theme.accent_green, theme.accent_green),
            false => (theme.text_muted, theme.border_subtle),
        };
        let traffic = is_running.then(|| {
            format!(
                "{}连接 {} · ↑ {} · ↓ {}",
                if is_daemon { "常驻保活中 · " } else { "" },
                tunnel.active_conns,
                format_human_size(tunnel.bytes_tx),
                format_human_size(tunnel.bytes_rx)
            )
        });
        let host_for_pin = host_profile.clone();
        let rule_for_pin = rule.clone();
        let host_for_switch = host_profile.clone();
        let host_for_del = host_profile.map(|h| h.id);
        let rule_id_del = rule_id.clone();
        small_card(theme, edge)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(ui::dot(7.0, state))
                    .child(
                        card_name(theme, tunnel.rule.name.clone())
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when_some(host_for_pin, |el, hp| {
                        el.child(ui::suggestion(
                            theme,
                            format!("pin-daemon-tunnel-{i}"),
                            if is_daemon { "常驻中" } else { "转常驻" },
                            is_daemon,
                            cx.listener(move |this, _, _, cx| {
                                this.toggle_persistent_tunnel(hp.clone(), rule_for_pin.clone(), cx);
                            }),
                        ))
                    })
                    .child(ui::icon_btn(
                        theme,
                        format!("del-tunnel-{i}"),
                        Icons::TRASH,
                        "删除隧道规则",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            if is_daemon && let Some(hid) = &host_for_del {
                                this.delete_persistent_tunnel_rule(
                                    hid.clone(),
                                    rule_id_del.clone(),
                                    cx,
                                );
                            } else {
                                this.remove_tunnel_rule(tab_id, rule_id.clone(), cx);
                            }
                        }),
                    ))
                    .child(ui::toggle_switch(
                        theme,
                        format!("toggle-tunnel-{i}"),
                        is_running,
                        cx.listener(move |this, _, _, cx| {
                            if is_daemon && let Some(hp) = &host_for_switch {
                                this.toggle_persistent_tunnel(hp.clone(), rule.clone(), cx);
                            } else {
                                this.toggle_tunnel_rule(tab_id, rule.clone(), is_running, cx);
                            }
                        }),
                    )),
            )
            .child(
                div()
                    .font_family(self.settings.font_family.clone())
                    .text_size(px(11.0))
                    .text_color(theme.text_secondary)
                    .child(format!(
                        "{}  {}",
                        tunnel.rule.kind.flag(),
                        tunnel.rule.summary()
                    )),
            )
            .children(traffic.map(|traffic| {
                div()
                    .text_size(px(10.5))
                    .text_color(theme.text_muted)
                    .child(traffic)
            }))
            .children(tunnel.error.map(|err| ui::error_text(theme, err)))
    }

    fn render_tunnel_form(&self, draft: &QuickTunnelDraft, cx: &mut Context<Self>) -> Div {
        const LABEL_W: f32 = 56.0;
        let theme = self.theme;
        let has_target = draft.kind != ForwardKind::DynamicSocks5;
        let kinds = ForwardKind::ALL.map(|kind| {
            ui::suggestion(
                theme,
                ("tunnel-kind", kind as usize),
                kind.flag(),
                draft.kind == kind,
                cx.listener(move |this, _, _, cx| {
                    if let Some(tab) = this.active_tab_mut() {
                        tab.tunnel_draft.kind = kind;
                    }
                    cx.notify();
                }),
            )
            .flex_1()
            .justify_center()
        });
        let fields = [
            ("名称", "选填", &draft.name),
            ("绑定端口", "", &draft.bind_port),
            ("目标主机", "", &draft.target_host),
            ("目标端口", "", &draft.target_port),
        ];
        let shown = if has_target { 4 } else { 2 };
        let rows = (0u8..)
            .zip(fields)
            .take(shown)
            .map(|(idx, (label, hint, value))| {
                let input = self
                    .dialog_input(Field::Tunnel(idx), draft.focused == idx, value, hint, cx)
                    .id(("tunnel-field", idx as usize))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(tab) = this.active_tab_mut() {
                                tab.tunnel_draft.focused = idx;
                            }
                            cx.notify();
                        }),
                    );
                ui::form_row(theme, LABEL_W, label, input)
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .p(px(10.0))
            .bg(theme.surface_elevated)
            .border_b_1()
            .border_color(theme.accent_warp)
            .child(div().flex().gap_1().children(kinds))
            .children(rows)
            .child(ui::primary_btn(
                theme,
                "start-quick-tunnel",
                "添加并启动隧道",
                cx.listener(|this, _, _, cx| this.add_and_start_draft_tunnel(cx)),
            ))
    }
}

/// The first line of the transfers and of the forwarded ports: how many there are, and what can be
/// done with all of them.
fn strip(theme: Theme) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(6.0))
        .h(px(36.0))
        .px_3()
        .bg(theme.surface_elevated)
        .border_b_1()
        .border_color(theme.border_subtle)
        .text_size(px(11.0))
        .text_color(theme.text_secondary)
}

/// One transfer or forwarded port.
fn small_card(theme: Theme, edge: Hsla) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(6.0))
        .p(px(10.0))
        .rounded(px(7.0))
        .bg(theme.app_bg)
        .border_1()
        .border_color(edge)
}

fn card_name(theme: Theme, name: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(12.0))
        .text_color(theme.text_command)
        .child(name)
}

/// How many there are of something. Stands out while they are `busy`.
fn count_badge(theme: Theme, count: usize, busy: bool) -> Div {
    let (bg, color) = match busy {
        true => (theme.accent_fill, theme.accent_fg),
        false => (theme.surface_elevated, theme.text_muted),
    };
    div()
        .px(px(6.0))
        .rounded_full()
        .bg(bg)
        .text_size(px(10.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(count.to_string())
}

/// The entries that match what is being looked for, folders first.
fn shown_entries(tab: &TerminalTab) -> Vec<RemoteEntry> {
    let needle = tab.sftp_search.trim().to_lowercase();
    let mut entries: Vec<RemoteEntry> = tab
        .sftp_entries
        .iter()
        .filter(|entry| entry.name.to_lowercase().contains(&needle))
        .cloned()
        .collect();
    entries.sort_by(|a, b| {
        let by_key = || match tab.sftp_sort_key {
            SftpSortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SftpSortKey::Size => a.size.cmp(&b.size),
            SftpSortKey::Modified => a.modified_ts.cmp(&b.modified_ts),
        };
        match b.is_dir.cmp(&a.is_dir) {
            Ordering::Equal if tab.sftp_sort_asc => by_key(),
            Ordering::Equal => by_key().reverse(),
            folders_first => folders_first,
        }
    });
    entries
}
