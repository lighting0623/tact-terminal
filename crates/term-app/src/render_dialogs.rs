//! The dialogs, and the backdrop they are shown on.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, FontWeight, IntoElement, MouseButton,
    SharedString, Stateful, div, ease_out_quint, prelude::*, px, rgb,
};
use term_core::CommandRisk;
use term_ssh::{HostProtocol, SshKeyAlgorithm};

use crate::icons::{Icons, icon};
use crate::modals::{
    ActiveModal, ConfirmState, ConfirmedAction, DangerConfirmState, HistoryModalState,
    KeyAgentUnlockModalState, KeyCreateModalState, KeyDeployModalState, KeyModalMode,
    McpApprovalModalState, NewSpaceModalState, PasswordPromptState, QuitConfirmState,
    SnippetsModalState, ThemeImportModalState, VaultModalKind, VaultModalState,
};
use crate::shortcuts::ShortcutAction;
use crate::spaces::parse_hex_rgb;
use crate::text_field::Field;
use crate::theme::Theme;
use crate::theme_store::{ITERM2_REPO_URL, POPULAR_ITERM2_SCHEMES};
use crate::ui;
use crate::workspace::WorkspaceView;

impl WorkspaceView {
    pub fn render_active_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let dialog = match &self.modal {
            ActiveModal::None => div(),
            ActiveModal::PasswordPrompt(st) => self.render_password_dialog(st, cx),
            ActiveModal::LoginQuestion(st) => self.render_login_question(st, cx),
            ActiveModal::VaultPrompt(st) => self.render_vault_dialog(st, cx),
            ActiveModal::ThemeImport(st) => self.render_theme_import_dialog(st, cx),
            ActiveModal::KeyCreate(st) => self.render_key_dialog(st, cx),
            ActiveModal::KeyAgentUnlock(st) => self.render_passphrase_dialog(st, cx),
            ActiveModal::KeyDeploy(st) => self.render_key_deploy_dialog(st, cx),
            ActiveModal::HistorySearch(st) => self.render_history_dialog(st, cx),
            ActiveModal::QuickConnect(st) => self.render_command_palette_modal(st, cx),
            ActiveModal::McpApproval(st) => self.render_approval_dialog(st, cx),
            ActiveModal::DangerConfirm(st) => self.render_danger_dialog(st, cx),
            ActiveModal::UploadConfirm(st) => self.render_upload_confirm_modal(st, cx),
            ActiveModal::QuitConfirm(st) => self.render_quit_dialog(st, cx),
            ActiveModal::Confirm(st) => self.render_confirm_dialog(st, cx),
            ActiveModal::RemoteFileEditor(st) => self.render_remote_file_editor_modal(st, cx),
            ActiveModal::SftpRename(st) => self.render_sftp_rename_modal(st, cx),
            ActiveModal::SftpChmod(st) => self.render_sftp_chmod_modal(st, cx),
            ActiveModal::Containers(st) => self.render_containers_modal(st, cx),
            ActiveModal::NewSpace(st) => self.render_new_space_dialog(st, cx),
            ActiveModal::Snippets(st) if st.creating => self.render_new_snippet_dialog(st, cx),
            ActiveModal::Snippets(st) => self.render_snippets_dialog(st, cx),
            ActiveModal::UpdatePrompt => self.render_update_dialog(cx),
        };
        // A click beside it is no answer to a question.
        let is_question = matches!(
            self.modal,
            ActiveModal::McpApproval(_)
                | ActiveModal::DangerConfirm(_)
                | ActiveModal::UploadConfirm(_)
                | ActiveModal::LoginQuestion(_)
        );

        div()
            .id("modal-backdrop")
            .occlude()
            // A form taller than a small window scrolls, instead of losing its title off-screen.
            .overflow_y_scroll()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .p(px(ui::MODAL_MARGIN))
            .bg(theme.modal_backdrop)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if !is_question {
                        this.close_dialog(cx);
                    }
                }),
            )
            .child(
                div()
                    .id("modal-sheet-wrap")
                    .block_mouse_except_scroll()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    // Auto margins center the sheet, but pin it to the top once it overflows.
                    .my_auto()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .max_w_full()
                    .child(dialog)
                    .with_animation(
                        ("modal-enter", self.modal_anim_seq),
                        Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                        |el, delta| el.top(px((1.0 - delta) * 7.0)).opacity(0.2 + 0.8 * delta),
                    ),
            )
    }

    /// Height cap for a dialog whose own list can shrink: its design height, or what the window has.
    pub(crate) fn modal_max_h(&self, design: f32) -> gpui::Pixels {
        px(design.min(self.window_h - 2.0 * ui::MODAL_MARGIN))
    }

    pub(crate) fn close_dialog(&mut self, cx: &mut Context<Self>) {
        self.take_modal();
        cx.notify();
    }

    /// The button that closes a dialog without anything else.
    pub(crate) fn close_btn(&self, label: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::secondary_btn(
            self.theme,
            "dialog-close",
            label,
            cx.listener(|this, _, _, cx| this.close_dialog(cx)),
        )
    }

    /// A line to type into.
    pub(crate) fn dialog_input(
        &self,
        field: Field,
        is_focused: bool,
        text: &str,
        hint: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Div {
        ui::input_box(self.theme, is_focused)
            .w_full()
            .child(self.render_field(field, text, hint, 14.0, cx))
    }

    // ---------------------------------------------------------------------------------------------
    // Passwords
    // ---------------------------------------------------------------------------------------------

    fn render_password_dialog(&self, st: &PasswordPromptState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let address = st.profile.display_address();
        ui::modal_sheet(theme, 420.0)
            .child(ui::modal_title(
                theme,
                Icons::KEY,
                format!("输入 SSH 密码 · {address}"),
            ))
            .children(st.error.clone().map(|err| ui::error_strip(theme, err)))
            .child(self.dialog_input(Field::SshPassword, true, &st.password, "", cx))
            // It would never be found again for a host that is not saved itself.
            .when(self.is_saved_host(&st.profile), |el| {
                el.child(ui::checkbox_row(
                    theme,
                    "save-vault-toggle",
                    "保存到本地加密保险库",
                    st.save_to_vault,
                    cx.listener(|this, _, _, cx| {
                        if let ActiveModal::PasswordPrompt(st) = &mut this.modal {
                            st.save_to_vault = !st.save_to_vault;
                        }
                        cx.notify();
                    }),
                ))
            })
            .child(
                ui::button_row(theme, "Enter 连接 · Esc 取消")
                    .child(self.close_btn("取消", cx))
                    .child(ui::primary_btn(
                        theme,
                        "password-connect",
                        "连接",
                        cx.listener(|this, _, _, cx| {
                            if let ActiveModal::PasswordPrompt(st) = &this.modal {
                                let prompt = (**st).clone();
                                this.submit_password_prompt(prompt, cx);
                            }
                        }),
                    )),
            )
    }

    fn render_vault_dialog(&self, st: &VaultModalState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let (svg, title, text, confirm) = match &st.kind {
            VaultModalKind::SetMasterPassword => (
                Icons::KEY,
                "设置本地保险库主密码",
                "账号密码与 TOTP 会用主密码加密保存在本机，之后每次打开 Tact 要输入一次。"
                    .to_string(),
                "确认设置",
            ),
            VaultModalKind::ChangeMasterPassword => (
                Icons::KEY,
                "修改本地保险库主密码",
                "验证当前主密码后，会用新的主密码重新加密保存过的全部密码。".to_string(),
                "确认修改",
            ),
            VaultModalKind::Unlock {
                pending_connect,
                hint,
            } => (
                Icons::LOCK,
                "解锁本地加密保险库",
                match (hint, pending_connect) {
                    (Some(hint), _) => hint.clone(),
                    (None, Some(host)) => {
                        format!("输入主密码解锁后，将自动连接「{}」。", host.name)
                    }
                    (None, None) => "解锁以后才能使用保存过的密码与 TOTP。".to_string(),
                },
                "立即解锁",
            ),
            VaultModalKind::ExportEncrypted => (
                Icons::UPLOAD,
                "导出完整加密备份（含密码与 TOTP）",
                "所有分组、主机、密码与 TOTP 会打包成一个加密文件，在新电脑上可以一键还原。"
                    .to_string(),
                "选择保存位置并导出",
            ),
            VaultModalKind::ImportEncrypted { filename, .. } => (
                Icons::DOWNLOAD,
                "导入加密备份",
                format!(
                    "输入导出「{filename}」时设置的密码，里面的主机、分组和密码会合并到现有的里面。"
                ),
                "解密并导入",
            ),
        };
        let fields = match &st.kind {
            VaultModalKind::SetMasterPassword => vec![
                ("设置主密码（至少 4 位）", "输入新主密码…", &st.new_password),
                ("确认主密码", "再次输入主密码…", &st.confirm_password),
            ],
            VaultModalKind::ChangeMasterPassword => vec![
                ("当前主密码", "输入当前主密码…", &st.current_password),
                ("新主密码（至少 4 位）", "输入新主密码…", &st.new_password),
                ("确认新主密码", "再次输入新主密码…", &st.confirm_password),
            ],
            VaultModalKind::ExportEncrypted => vec![
                (
                    "备份加密密码（至少 4 位，可与主密码相同）",
                    "设置备份加密密码…",
                    &st.new_password,
                ),
                ("确认备份密码", "再次输入备份密码…", &st.confirm_password),
            ],
            VaultModalKind::Unlock { .. } => {
                vec![("本地保险库主密码", "输入主密码…", &st.current_password)]
            }
            VaultModalKind::ImportEncrypted { .. } => {
                vec![(
                    "加密备份解密密码",
                    "输入导出该备份时的密码…",
                    &st.current_password,
                )]
            }
        };
        let hint = match fields.len() {
            1 => "",
            _ => "Tab 切换",
        };
        let rows = (0u8..)
            .zip(fields)
            .map(|(idx, (label, hint, value))| {
                let is_focused = st.focused == idx;
                let input = self
                    .dialog_input(Field::VaultPassword(idx), is_focused, value, hint, cx)
                    .id(("vault-field", idx as usize))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let ActiveModal::VaultPrompt(st) = &mut this.modal {
                                st.focused = idx;
                            }
                            cx.notify();
                        }),
                    );
                field(theme, label, input)
            })
            .collect::<Vec<_>>();

        ui::modal_sheet(theme, 460.0)
            .child(
                ui::modal_title(theme, svg, title).child(
                    ui::tag("AES-256-GCM", theme.chosen_bg, theme.chosen_text)
                        .px_2()
                        .py(px(1.0))
                        .rounded_full(),
                ),
            )
            .child(ui::body_text(theme, text))
            .children(st.error.clone().map(|err| ui::error_strip(theme, err)))
            .children(rows)
            .child(ui::checkbox_row(
                theme,
                "vault-show-pw",
                "显示密码",
                st.show_password,
                cx.listener(|this, _, _, cx| {
                    if let ActiveModal::VaultPrompt(st) = &mut this.modal {
                        st.show_password = !st.show_password;
                    }
                    cx.notify();
                }),
            ))
            .child(
                ui::button_row(theme, hint)
                    .child(self.close_btn("取消", cx))
                    .child(ui::primary_btn(
                        theme,
                        "vault-submit",
                        confirm,
                        cx.listener(|this, _, _, cx| this.submit_vault_modal(cx)),
                    )),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // SSH keys
    // ---------------------------------------------------------------------------------------------

    fn render_key_dialog(&self, st: &KeyCreateModalState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let paste = match cfg!(target_os = "macos") {
            true => "点这里，再按 ⌘V 粘贴完整的私钥",
            false => "点这里，再按 Ctrl+V 粘贴完整的私钥",
        };
        let font = self.settings.font_family.clone();
        let is_new = st.mode == KeyModalMode::Generate;
        let input =
            |field: Field, idx: u8, text: &str, hint: &'static str, cx: &mut Context<Self>| {
                self.dialog_input(field, st.focused == idx, text, hint, cx)
                    .font_family(font.clone())
                    .text_size(px(12.0))
                    .id(("key-field", idx as usize))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let ActiveModal::KeyCreate(st) = &mut this.modal {
                                st.focused = idx;
                            }
                            cx.notify();
                        }),
                    )
            };
        let kinds = SshKeyAlgorithm::ALL
            .into_iter()
            .enumerate()
            .map(|(i, kind)| {
                ui::tile(
                    theme,
                    ("key-kind", i),
                    None,
                    kind.label(),
                    st.algorithm == kind,
                    cx.listener(move |this, _, _, cx| {
                        if let ActiveModal::KeyCreate(st) = &mut this.modal {
                            st.algorithm = kind;
                            if st.name.starts_with("id_") {
                                st.name = format!("{}_work", kind.default_filename());
                            }
                        }
                        cx.notify();
                    }),
                )
            });
        let kinds = is_new.then(|| ui::tiles().children(kinds));
        let name = input(Field::KeyName, 0, &st.name, "", cx);
        let middle = match is_new {
            true => {
                let comment = input(Field::KeyComment, 1, &st.comment, "", cx);
                field(theme, "备注 / 邮箱（选填）", comment)
            }
            false => {
                const SHOWN: usize = 220;
                let count = st.pem_text.chars().count();
                let key = if count <= SHOWN {
                    input(Field::KeyPem, 1, &st.pem_text, paste, cx)
                } else {
                    // Only the start of it, which stands for all of it.
                    let head: String = st.pem_text.chars().take(SHOWN).collect();
                    let is_selected = self.text_field.is_all_selected(Field::KeyPem);
                    ui::input_box(theme, st.focused == 1)
                        .w_full()
                        .font_family(font.clone())
                        .text_size(px(12.0))
                        .child(
                            div()
                                .min_w_0()
                                .when(is_selected, |el| el.bg(theme.selection_bg))
                                .child(format!("{head}…（共 {count} 个字符）")),
                        )
                        .id(("key-field", 1usize))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                if let ActiveModal::KeyCreate(st) = &mut this.modal {
                                    st.focused = 1;
                                }
                                cx.notify();
                            }),
                        )
                };
                let key = key.items_start().h_auto().min_h(px(84.0)).py(px(5.0));
                field(theme, "私钥内容（BEGIN … PRIVATE KEY）", key)
            }
        };
        let passphrase = input(Field::NewKeyPassphrase, 2, &st.passphrase, "", cx);
        let remember = ui::checkbox_row(
            theme,
            "key-modal-save-pp",
            "口令存入保险库",
            st.save_passphrase,
            cx.listener(|this, _, _, cx| {
                if let ActiveModal::KeyCreate(st) = &mut this.modal {
                    st.save_passphrase = !st.save_passphrase;
                }
                cx.notify();
            }),
        );
        let load = ui::checkbox_row(
            theme,
            "key-modal-load-agent",
            "自动加载到 SSH Agent",
            st.load_into_agent,
            cx.listener(|this, _, _, cx| {
                if let ActiveModal::KeyCreate(st) = &mut this.modal {
                    st.load_into_agent = !st.load_into_agent;
                }
                cx.notify();
            }),
        );

        ui::modal_sheet(theme, 500.0)
            .child(ui::modal_title(
                theme,
                Icons::KEY,
                match is_new {
                    true => "生成新 SSH 密钥",
                    false => "粘贴导入 SSH 私钥",
                },
            ))
            .children(st.error.clone().map(|err| ui::error_strip(theme, err)))
            .children(kinds)
            .child(field(theme, "密钥文件名（保存于 ~/.ssh/）", name))
            .child(middle)
            .child(field(theme, "私钥口令（选填，留空则无口令）", passphrase))
            .child(div().flex().gap_5().child(remember).child(load))
            .child(
                ui::button_row(theme, "Tab 切换")
                    .child(self.close_btn("取消", cx))
                    .child(ui::primary_btn(
                        theme,
                        "key-modal-submit",
                        match is_new {
                            true => "生成密钥",
                            false => "确认导入",
                        },
                        cx.listener(|this, _, _, cx| this.submit_key_create_modal(cx)),
                    )),
            )
    }

    fn render_passphrase_dialog(
        &self,
        st: &KeyAgentUnlockModalState,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        ui::modal_sheet(theme, 420.0)
            .child(ui::modal_title(
                theme,
                Icons::LOCK,
                format!("输入密钥「{}」的口令", st.key_name),
            ))
            .children(st.error.clone().map(|err| ui::error_strip(theme, err)))
            .child(self.dialog_input(Field::AgentPassphrase, true, &st.passphrase, "", cx))
            .child(ui::checkbox_row(
                theme,
                "key-unlock-save",
                "口令存入保险库",
                st.save_to_vault,
                cx.listener(|this, _, _, cx| {
                    if let ActiveModal::KeyAgentUnlock(st) = &mut this.modal {
                        st.save_to_vault = !st.save_to_vault;
                    }
                    cx.notify();
                }),
            ))
            .child(
                ui::button_row(theme, "Enter 确认 · Esc 取消")
                    .child(self.close_btn("取消", cx))
                    .child(ui::primary_btn(
                        theme,
                        "key-unlock-ok",
                        "加载到 Agent",
                        cx.listener(|this, _, _, cx| this.submit_key_agent_unlock_modal(cx)),
                    )),
            )
    }

    fn render_key_deploy_dialog(&self, st: &KeyDeployModalState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let mut hosts = self.host_store.read().all_hosts();
        hosts.retain(|h| h.protocol == HostProtocol::Ssh);
        let is_empty = hosts.is_empty();
        let rows = hosts.into_iter().enumerate().map(|(i, host)| {
            let is_busy = st.busy_host.as_deref() == Some(host.name.as_str());
            let name = host.name.clone();
            let about = format!("{} · {}", host.display_address(), host.group);
            let state = match is_busy {
                true => "部署中…",
                false => "写入公钥",
            };
            list_box(theme, ("deploy-host", i), is_busy)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| this.deploy_key_to_host(host.clone(), cx)),
                )
                .child(icon(Icons::SERVER, px(13.0), theme.chosen_text))
                .child(two_lines(theme, name, about))
                .child(state_chip(theme, state, false))
        });
        ui::modal_sheet(theme, 500.0)
            .max_h(self.modal_max_h(560.0))
            .child(ui::modal_title(
                theme,
                Icons::UPLOAD,
                format!("部署公钥到主机：{}", st.key_name),
            ))
            .children(st.error.clone().map(|err| ui::error_strip(theme, err)))
            .child(
                div()
                    .id("key-deploy-hosts-list")
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .max_h(px(300.0))
                    .overflow_y_scroll()
                    .when(is_empty, |el| {
                        el.child(ui::empty_state(theme, "还没有保存的 SSH 主机", ""))
                    })
                    .children(rows),
            )
            .child(ui::button_row(theme, "").child(self.close_btn("关闭", cx)))
    }

    // ---------------------------------------------------------------------------------------------
    // Something to find
    // ---------------------------------------------------------------------------------------------

    fn render_theme_import_dialog(
        &self,
        st: &ThemeImportModalState,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let query = st.query.trim().to_string();
        let needle = query.to_lowercase();
        let known: HashSet<String> = self
            .theme_store
            .all_themes()
            .into_iter()
            .map(|t| t.name.to_lowercase())
            .collect();
        // The well-known ones first, then the rest of the collection.
        let mut seen = HashSet::new();
        let names: Vec<String> = POPULAR_ITERM2_SCHEMES
            .iter()
            .map(|name| name.to_string())
            .chain(st.catalog.iter().cloned())
            .filter(|name| name.to_lowercase().contains(&needle))
            .filter(|name| seen.insert(name.to_lowercase()))
            .take(60)
            .collect();
        let is_exact = names
            .first()
            .is_some_and(|name| name.to_lowercase() == needle);
        // The collection may have more than its list says, and there are other places too.
        let direct = (!query.is_empty() && !is_exact).then(|| query.clone());
        let rows = direct
            .into_iter()
            .chain(names)
            .enumerate()
            .map(|(i, name)| {
                let is_known = known.contains(&name.to_lowercase());
                let state = match (st.importing.as_deref() == Some(name.as_str()), is_known) {
                    (true, _) => "下载中…",
                    (false, true) => "已导入 · 覆盖",
                    (false, false) => "下载导入",
                };
                let label = match name == query {
                    true => format!("下载「{name}」"),
                    false => name.clone(),
                };
                list_box(theme, ("theme-online", i), false)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.download_online_theme(name.clone(), cx);
                        }),
                    )
                    .child(icon(Icons::PALETTE, px(13.0), theme.accent_warp))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_command)
                            .child(label),
                    )
                    .child(state_chip(theme, state, is_known))
            });
        let rows = rows.collect::<Vec<_>>();
        let status = match (&st.importing, st.loading_catalog, st.catalog.len()) {
            (Some(name), ..) => format!("正在从 GitHub 下载「{name}」…"),
            (None, true, _) => "正在加载 GitHub 上的配色目录，下面的热门主题可以直接点…".into(),
            (None, false, 0) => "热门配色，也可以直接输入名称或粘贴链接".into(),
            (None, false, count) => format!("已加载 {count} 款在线配色，点击即下载并应用"),
        };
        ui::modal_sheet(theme, 580.0)
            .child(
                ui::modal_title(theme, Icons::PALETTE, "从 iTerm2-Color-Schemes 导入主题").child(
                    ui::row_action(
                        theme,
                        "open-iterm2-repo",
                        "打开仓库",
                        cx.listener(|_, _, _, cx| cx.open_url(ITERM2_REPO_URL)),
                    ),
                ),
            )
            .child(search_box(theme).child(self.render_field(
                Field::ThemeQuery,
                &st.query,
                "搜索主题名，或粘贴 GitHub .itermcolors 链接",
                14.0,
                cx,
            )))
            .children(st.error.clone().map(|err| ui::error_strip(theme, err)))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(status),
            )
            .child(
                div()
                    .id("theme-import-list")
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .h(self.modal_max_h(560.0) - px(230.0))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                ui::button_row(theme, "")
                    .child(ui::secondary_icon_btn(
                        theme,
                        "theme-import-file",
                        Icons::FOLDER,
                        "改为选择本地文件",
                        cx.listener(|this, _, _, cx| {
                            this.close_dialog(cx);
                            this.prompt_import_local_themes(cx);
                        }),
                    ))
                    .child(self.close_btn("关闭", cx)),
            )
    }

    fn render_history_dialog(&self, st: &HistoryModalState, cx: &mut Context<Self>) -> Div {
        const ROW_H: f32 = 28.0;
        // The title, the line to type in, and the space around them.
        const CHROME_H: f32 = 128.0;
        let theme = self.theme;
        let room = f32::from(self.modal_max_h(CHROME_H + 14.0 * ROW_H)) - CHROME_H;
        let shown = ((room / ROW_H) as usize).max(3);
        // The search finds more than fits: the part that is visible follows the selection.
        let first = (st.selected + 1).saturating_sub(shown);
        let rows = st.results.iter().enumerate().skip(first).take(shown);
        let rows = rows.map(|(i, entry)| {
            let command = entry.command.clone();
            let host = (entry.host != "local").then(|| entry.host.clone());
            ui::choice_row(theme, ("hist-item", i), i == st.selected)
                .flex_shrink_0()
                .h(px(ROW_H))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.put_into_input(command.clone(), cx);
                        this.close_dialog(cx);
                    }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(self.settings.font_family.clone())
                        .child(entry.command.clone()),
                )
                .children(host.map(|host| {
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(host)
                }))
        });
        let rows = rows.collect::<Vec<_>>();
        let key = self
            .settings
            .shortcuts
            .tooltip_suffix(ShortcutAction::HistorySearch);
        ui::modal_sheet(theme, 600.0)
            .child(ui::modal_title(
                theme,
                Icons::CLOCK,
                format!("历史命令搜索{key}"),
            ))
            .child(search_box(theme).child(self.render_field(
                Field::HistoryQuery,
                &st.query,
                "输入关键词模糊搜索历史命令…",
                14.0,
                cx,
            )))
            .child(
                // Fixed height: narrowing the query must not make the sheet jump around.
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .h(px(shown as f32 * ROW_H))
                    .overflow_hidden()
                    .when(rows.is_empty(), |el| {
                        el.justify_center().child(ui::empty_state(
                            theme,
                            match st.query.is_empty() {
                                true => "还没有历史命令",
                                false => "没有匹配的命令",
                            },
                            "",
                        ))
                    })
                    .children(rows),
            )
    }

    fn render_snippets_dialog(&self, st: &SnippetsModalState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let font = self.settings.font_family.clone();
        let found = self.snippet_store.read().search(&st.query);
        let chosen = found.get(st.selected).cloned();
        let params = chosen
            .as_ref()
            .map(|s| s.placeholders())
            .unwrap_or_default();
        let command = chosen.map(|s| s.render(&st.param_values));
        let is_empty = found.is_empty();

        let rows = found.into_iter().enumerate().map(|(i, item)| {
            let id = item.id.clone();
            let is_chosen = i == st.selected;
            ui::choice_row(theme, ("snip-item", i), is_chosen)
                .flex_shrink_0()
                .px(px(10.0))
                .py(px(6.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let ActiveModal::Snippets(st) = &mut this.modal {
                            st.selected = i;
                            st.param_values.clear();
                            st.focused_param = None;
                        }
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_command)
                                .child(item.name),
                        )
                        .child(
                            div()
                                .truncate()
                                .font_family(font.clone())
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(item.command),
                        ),
                )
                .child(
                    ui::tag(item.category, theme.surface_elevated, theme.text_secondary)
                        .px_2()
                        .py(px(1.0)),
                )
                .child(ui::icon_btn(
                    theme,
                    format!("del-snip-{i}"),
                    Icons::TRASH,
                    "删除这个模板",
                    false,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.snippet_store.write().delete(&id);
                        cx.notify();
                    }),
                ))
        });
        let rows = rows.collect::<Vec<_>>();
        let inputs = params.into_iter().enumerate().map(|(i, param)| {
            let value = st
                .param_values
                .get(&param.name)
                .cloned()
                .unwrap_or_default();
            let input = self
                .dialog_input(
                    Field::SnippetParam(i),
                    st.focused_param == Some(i),
                    &value,
                    param.default_value,
                    cx,
                )
                .font_family(font.clone())
                .text_size(px(12.0))
                .id(("snip-param", i))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let ActiveModal::Snippets(st) = &mut this.modal {
                            st.focused_param = Some(i);
                        }
                        cx.notify();
                    }),
                );
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.0))
                        .text_color(theme.accent_warp)
                        .child(format!("{}：", param.name)),
                )
                .child(div().w(px(150.0)).child(input))
        });
        let inputs = inputs.collect::<Vec<_>>();
        let has_params = !inputs.is_empty();
        let hint = match has_params {
            true => "Tab 切换参数 · Enter 填入输入框 · Shift+Enter 立即执行",
            false => "Enter 填入输入框 · Shift+Enter 立即执行",
        };
        let key = self
            .settings
            .shortcuts
            .tooltip_suffix(ShortcutAction::OpenSnippets);

        ui::modal_sheet(theme, 660.0)
            .max_h(self.modal_max_h(560.0))
            .child(
                ui::modal_title(theme, Icons::SNIPPET, format!("运维命令模板库{key}")).child(
                    ui::secondary_icon_btn(
                        theme,
                        "snippet-new",
                        Icons::PLUS,
                        "新建模板",
                        cx.listener(|this, _, _, cx| {
                            if let ActiveModal::Snippets(st) = &mut this.modal {
                                st.creating = true;
                            }
                            cx.notify();
                        }),
                    ),
                ),
            )
            .child(
                search_box(theme)
                    .id("snippet-search-box")
                    .when(st.focused_param.is_some(), |el| {
                        el.border_color(theme.border_strong)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if let ActiveModal::Snippets(st) = &mut this.modal {
                                st.focused_param = None;
                            }
                            cx.notify();
                        }),
                    )
                    .child(self.render_field(
                        Field::SnippetQuery,
                        &st.query,
                        "搜索模板名称 / 分类 / 命令…",
                        14.0,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("snippet-list-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(120.0))
                    .gap(px(1.0))
                    .overflow_y_scroll()
                    .when(is_empty, |el| {
                        el.justify_center()
                            .child(ui::empty_state(theme, "没有匹配的模板", ""))
                    })
                    .children(rows),
            )
            .when(has_params, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .flex_shrink_0()
                        .gap_x_4()
                        .gap_y_2()
                        .p(px(10.0))
                        .rounded(ui::CONTROL_RADIUS)
                        .bg(theme.surface_elevated)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .children(inputs),
                )
            })
            .children(command.map(|command| {
                ui::code_block(theme, font.clone())
                    .flex_shrink_0()
                    .child(command)
            }))
            .child(
                ui::button_row(theme, hint)
                    .flex_shrink_0()
                    .child(ui::secondary_btn(
                        theme,
                        "snip-insert-btn",
                        "填入编辑器",
                        cx.listener(|this, _, _, cx| this.apply_selected_snippet(false, cx)),
                    ))
                    .child(ui::primary_btn(
                        theme,
                        "snip-run-btn",
                        "立即执行",
                        cx.listener(|this, _, _, cx| this.apply_selected_snippet(true, cx)),
                    )),
            )
    }

    fn render_new_snippet_dialog(&self, st: &SnippetsModalState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let fields = [
            ("模板名称", "", &st.new_name),
            ("分类（选填）", "", &st.new_category),
            (
                "命令（参数写成 {{名称:默认值}}，用的时候再填）",
                "例如 tail -n {{行数:100}} app.log",
                &st.new_command,
            ),
            ("说明（选填）", "", &st.new_desc),
        ];
        let rows = (0u8..).zip(fields).map(|(idx, (label, hint, value))| {
            let input = self
                .dialog_input(
                    Field::SnippetDraft(idx),
                    st.create_field == idx,
                    value,
                    hint,
                    cx,
                )
                .id(("snip-create-field", idx as usize))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let ActiveModal::Snippets(st) = &mut this.modal {
                            st.create_field = idx;
                        }
                        cx.notify();
                    }),
                );
            field(theme, label, input)
        });
        let rows = rows.collect::<Vec<_>>();
        ui::modal_sheet(theme, 520.0)
            .child(ui::modal_title(theme, Icons::SNIPPET, "新建命令模板"))
            .children(rows)
            .child(
                ui::button_row(theme, "Tab 切换")
                    .child(ui::secondary_btn(
                        theme,
                        "snippet-back",
                        "返回",
                        cx.listener(|this, _, _, cx| {
                            if let ActiveModal::Snippets(st) = &mut this.modal {
                                st.creating = false;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(ui::primary_btn(
                        theme,
                        "save-new-snippet",
                        "保存模板",
                        cx.listener(|this, _, _, cx| this.save_new_snippet_from_modal(cx)),
                    )),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // Questions
    // ---------------------------------------------------------------------------------------------

    fn render_approval_dialog(&self, st: &McpApprovalModalState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let req = &st.request;
        let is_grave = req.assessment.risk == CommandRisk::HighRisk || req.is_production;
        let (color, ground) = match is_grave {
            true => (theme.accent_red, theme.err_chip_bg),
            false => (theme.accent_yellow, theme.accent_yellow.opacity(0.14)),
        };
        let host = match req.is_production {
            true => format!("{} [{}] · 生产环境", req.target_host, req.host_group),
            false => format!("{} [{}]", req.target_host, req.host_group),
        };
        let place = match &req.cwd {
            Some(cwd) => format!("目标主机：{host}，目录：{cwd}"),
            None => format!("目标主机：{host}"),
        };
        ui::modal_sheet(theme, 540.0)
            .border_2()
            .border_color(color)
            .child(
                ui::colored_title(
                    theme,
                    Icons::SHIELD,
                    color,
                    format!("MCP 执行审批 · {}", req.client_name),
                )
                .child(
                    ui::tag(req.assessment.risk.label_zh(), ground, color)
                        .text_size(px(11.0))
                        .px_2()
                        .py(px(2.0)),
                ),
            )
            .child(
                ui::body_text(theme, place)
                    .when(req.is_production, |el| el.text_color(theme.accent_red)),
            )
            .child(
                ui::code_block(theme, self.settings.font_family.clone())
                    .p_3()
                    .border_color(theme.border_strong)
                    .child(req.command_or_detail.clone()),
            )
            .child(
                ui::body_text(theme, format!("风控提示：{}", req.assessment.reason))
                    .text_color(color),
            )
            .child(
                ui::button_row(theme, "Enter 允许一次 · Esc 拒绝")
                    .child(ui::red_btn(
                        theme,
                        "mcp-deny-btn",
                        Icons::CLOSE,
                        "拒绝执行",
                        cx.listener(|this, _, _, cx| this.resolve_mcp_approval(false, cx)),
                    ))
                    .child(ui::primary_btn(
                        theme,
                        "mcp-approve-btn",
                        "批准执行一次",
                        cx.listener(|this, _, _, cx| {
                            if let ActiveModal::McpApproval(st) = &this.modal
                                && st.gate.accepts_click(Instant::now())
                            {
                                this.resolve_mcp_approval(true, cx);
                            }
                        }),
                    )),
            )
    }

    fn render_danger_dialog(&self, st: &DangerConfirmState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let confirmed = st.clone();
        let title = match st.assessment.risk == CommandRisk::HighRisk {
            true => "生产环境高危命令二次确认",
            false => "同时发送到生产主机？",
        };
        let scope = match st.sessions.len() {
            0 | 1 => format!("即将在生产主机 {} 上执行：", st.hosts),
            n => format!("会发送到 {n} 个窗口，其中的生产主机：{}", st.hosts),
        };
        let red = theme.accent_red;
        ui::modal_sheet(theme, 520.0)
            .border_2()
            .border_color(red)
            .child(ui::colored_title(theme, Icons::SHIELD, red, title))
            .child(ui::body_text(theme, scope))
            .child(
                ui::code_block(theme, self.settings.font_family.clone())
                    .p_3()
                    .bg(theme.err_chip_bg)
                    .border_color(red.opacity(0.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(red)
                    .child(st.command.clone()),
            )
            .child(ui::body_text(
                theme,
                format!("风险提示：{}", st.assessment.reason),
            ))
            .child(
                ui::button_row(theme, "Enter 执行 · Esc 取消")
                    .child(self.close_btn("取消", cx))
                    .child(ui::danger_btn(
                        theme,
                        "danger-confirm",
                        "确认仍要执行",
                        cx.listener(move |this, _, _, cx| {
                            this.run_confirmed_command(&confirmed, cx)
                        }),
                    )),
            )
    }

    fn render_quit_dialog(&self, st: &QuitConfirmState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let quit_app = st.quit_app;
        let running = [
            (st.ssh_sessions, "个 SSH 连接"),
            (st.active_transfers, "个文件传输"),
            (st.active_tunnels, "条端口转发"),
        ];
        let running = running
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, what)| format!("{count} {what}"))
            .collect::<Vec<_>>()
            .join("、");
        let (title, confirm) = match quit_app {
            true => ("确认退出 Tact？", "仍要退出"),
            false => ("确认关闭整个窗口？", "仍要关闭"),
        };
        ui::modal_sheet(theme, 440.0)
            .child(ui::colored_title(
                theme,
                Icons::SHIELD,
                theme.accent_yellow,
                title,
            ))
            .child(ui::body_text(
                theme,
                format!(
                    "还有 {running}，关闭会中断连接并取消没完成的传输。工作区与窗口位置已自动保存。"
                ),
            ))
            .child(
                ui::button_row(theme, "Enter 确认 · Esc 取消")
                    .child(self.close_btn("取消", cx))
                    .child(ui::danger_btn(
                        theme,
                        "quit-confirm",
                        confirm,
                        cx.listener(move |this, _, window, cx| {
                            this.confirm_force_close_or_quit(quit_app, window, cx);
                        }),
                    )),
            )
    }

    fn render_confirm_dialog(&self, st: &ConfirmState, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let svg = match st.action {
            ConfirmedAction::GiveMcpFullAccess => Icons::SHIELD,
            _ => Icons::TRASH,
        };
        let is_choice = st.instead.is_some();
        ui::modal_sheet(theme, 440.0)
            .child(ui::colored_title(
                theme,
                svg,
                theme.accent_red,
                st.title.clone(),
            ))
            .children(self.render_subjects(&st.subjects))
            .child(ui::body_text(theme, st.detail.clone()))
            .child(
                ui::button_row(
                    theme,
                    if is_choice {
                        ""
                    } else {
                        "Enter 确认 · Esc 取消"
                    },
                )
                .child(self.close_btn("取消", cx))
                .children(st.instead.clone().map(|(label, action)| {
                    ui::secondary_btn(
                        theme,
                        "run-instead",
                        label,
                        cx.listener(move |this, _, _, cx| {
                            this.run_confirmed(action.clone(), cx);
                        }),
                    )
                }))
                .child(ui::danger_btn(
                    theme,
                    "run-confirmed",
                    st.confirm,
                    cx.listener(|this, _, _, cx| {
                        if let ActiveModal::Confirm(st) = &this.modal {
                            let action = st.action.clone();
                            this.run_confirmed(action, cx);
                        }
                    }),
                )),
            )
    }

    /// What a question is about. If that is a lot, it can be scrolled through.
    fn render_subjects(&self, subjects: &[String]) -> Option<AnyElement> {
        const MOST_H: f32 = 150.0;
        let block = ui::code_block(self.theme, self.settings.font_family.clone());
        Some(match subjects {
            [] => return None,
            [subject] => block
                .child(ui::tail_text(subject.clone()))
                .into_any_element(),
            _ => block
                .id("subjects")
                .max_h(px(MOST_H))
                .overflow_y_scroll()
                .children(subjects.iter().map(|subject| {
                    let line = div().flex_shrink_0().truncate();
                    line.child(subject.clone())
                }))
                .into_any_element(),
        })
    }

    // ---------------------------------------------------------------------------------------------
    // A new workspace
    // ---------------------------------------------------------------------------------------------

    fn render_new_space_dialog(&self, st: &NewSpaceModalState, cx: &mut Context<Self>) -> Div {
        const COLORS: [&str; 6] = [
            "#268bd2", "#2aa198", "#dc322f", "#b58900", "#6c71c4", "#859900",
        ];
        let theme = self.theme;
        let new = st.clone();
        let colors = COLORS.into_iter().enumerate().map(|(i, hex)| {
            div()
                .id(("space-color", i))
                .size(px(20.0))
                .rounded_full()
                .cursor_pointer()
                .bg(rgb(parse_hex_rgb(hex, 0x268bd2)))
                .border_2()
                .border_color(match st.color_hex == hex {
                    true => theme.text_command,
                    false => gpui::transparent_black(),
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let ActiveModal::NewSpace(st) = &mut this.modal {
                            st.color_hex = hex.into();
                        }
                        cx.notify();
                    }),
                )
        });
        let colors = div().flex().gap_1p5().children(colors);
        let groups = self.host_store.read().groups().to_vec();
        let groups = groups
            .into_iter()
            .map(|group| (group.display_breadcrumb(), Some(group.name)));
        let groups = std::iter::once(("不绑定".to_string(), None))
            .chain(groups)
            .enumerate()
            .map(|(i, (label, name))| {
                ui::suggestion(
                    theme,
                    ("space-group", i),
                    label,
                    st.bound_group == name,
                    cx.listener(move |this, _, _, cx| {
                        if let ActiveModal::NewSpace(st) = &mut this.modal {
                            st.bound_group = name.clone();
                        }
                        cx.notify();
                    }),
                )
            });
        let groups = div().flex().flex_wrap().gap_1p5().children(groups);
        let name = self.dialog_input(
            Field::SpaceName,
            true,
            &st.name,
            format!("留空就叫「工作区 {}」", self.spaces.len() + 1),
            cx,
        );
        ui::modal_sheet(theme, 452.0)
            .child(ui::modal_title(theme, Icons::SPACES_GRID, "新建工作区"))
            .child(field(theme, "工作区名称", name))
            .child(field(theme, "色标", colors))
            .child(field(theme, "绑定默认 SSH 分组（选填）", groups))
            .child(
                ui::button_row(theme, "Enter 创建 · Esc 取消")
                    .child(self.close_btn("取消", cx))
                    .child(ui::primary_btn(
                        theme,
                        "confirm-new-space",
                        "创建工作区",
                        cx.listener(move |this, _, _, cx| {
                            this.modal = ActiveModal::None;
                            let new = new.clone();
                            this.create_user_space(new.name, new.color_hex, new.bound_group, cx);
                        }),
                    )),
            )
    }
}

/// A part of a dialog with its label above it.
fn field(theme: Theme, label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    ui::labeled(theme, label, control).flex_none()
}

/// Where to type what is being looked for, in a dialog with a title.
fn search_box(theme: Theme) -> Div {
    ui::input_box(theme, true)
        .flex_shrink_0()
        .h(px(36.0))
        .child(icon(Icons::SEARCH, px(13.0), theme.text_muted))
}

/// One of a number of things in a dialog that a click does something with.
fn list_box(theme: Theme, id: impl Into<gpui::ElementId>, is_busy: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(10.0))
        .px_3()
        .py(px(7.0))
        .rounded(ui::CONTROL_RADIUS)
        .cursor_pointer()
        .bg(theme.app_bg)
        .border_1()
        .border_color(match is_busy {
            true => theme.accent_warp,
            false => theme.border_subtle,
        })
        .text_size(px(12.0))
        .hover(move |s| s.bg(theme.hover_bg).border_color(theme.accent_warp))
}

/// A name, and an address or the like below it.
fn two_lines(theme: Theme, name: String, about: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text_command)
                .child(name),
        )
        .child(
            div()
                .truncate()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(about),
        )
}

/// What a click on a [`list_box`] does, or how far it is.
fn state_chip(theme: Theme, text: &'static str, is_done: bool) -> Div {
    let (bg, color) = match is_done {
        true => (theme.surface_elevated, theme.accent_green),
        false => (theme.chosen_bg, theme.chosen_text),
    };
    ui::tag(text, bg, color)
        .text_size(px(11.0))
        .px_2()
        .py(px(2.0))
        .rounded(px(5.0))
}
