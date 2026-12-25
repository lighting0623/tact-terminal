//! The page for hosts. The list stands at its left like beside the terminal, or fills it. Next to
//! that is the chosen host: first what it is and what can be done with it, and the form when it is
//! to be changed or a new one is made.

use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, MouseButton, SharedString, Stateful,
    deferred, div, prelude::*, px, rgb,
};
use term_ssh::{
    BastionMode, ForwardKind, HostProtocol, MacRdpClient, RdpSettings, SshAuthMethod,
    SshHostProfile, VaultStatus, generate_totp_now, load_totp_secret, vault_status,
};

use crate::host_list::{DEFAULT_GROUP, host_badge};
use crate::icons::{Icons, icon, make_tooltip};
use crate::modals::{
    ConfirmState, FormPart, HostFormField, HostFormState, HostPane, SettingsCategory,
    VaultModalKind,
};
use crate::spaces::parse_hex_rgb;
use crate::text_field::Field;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

/// Widest that a host and the form grow. In a wider window they stay in the middle.
const CONTENT_W: f32 = 1076.0;
/// Of the chosen host beside the enlarged list.
const DRAWER_W: f32 = 560.0;
const TOOLBAR_H: f32 = 57.0;

impl WorkspaceView {
    /// `grown` is how far the list has got on its way to the size it is to have, from 0 to 1.
    pub fn render_ssh_manager_page(
        &self,
        grown: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let state = &self.ssh_manager;
        let between = |from: f32, to: f32| from + (to - from) * grown;
        if state.enlarged {
            let drawer_w = match state.pane {
                HostPane::Closed => 0.0,
                _ => DRAWER_W.min(self.area_w() * 0.62),
            };
            let list_w = between(self.hosts_w(), self.area_w() - drawer_w);
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.render_enlarged_toolbar(cx))
                .children(self.render_host_notice(cx))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .bg(self.theme.app_bg)
                        .child(self.render_enlarged_hosts(list_w, cx))
                        .when(drawer_w > 0.0, |el| {
                            el.child(self.render_host_drawer(drawer_w, cx))
                        }),
                );
        }

        let list_w = between(self.area_w(), self.hosts_w());
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(self.theme.app_bg)
            .child(self.render_hosts_sidebar(list_w, None, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .opacity(grown)
                    .child(self.render_toolbar(cx))
                    .children(self.render_host_notice(cx))
                    .child(self.render_host_pane(false, cx)),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // Above the page
    // ---------------------------------------------------------------------------------------------

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let (hosts, groups) = {
            let store = self.host_store.read();
            let hosts = store.saved_hosts();
            // The group for the rest does not count as long as there is no rest.
            let is_used =
                |name: &str| name != DEFAULT_GROUP || hosts.iter().any(|host| host.group == name);
            let groups = store.groups().iter().filter(|group| is_used(&group.name));
            (hosts.len(), groups.count())
        };
        let is_tight = self.page_w() < 860.0;
        toolbar(theme)
            .px(px(self.pane_padding()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(format!("{hosts} 台已保存 · {groups} 分组")),
            )
            .children(self.page_tools(is_tight, cx))
    }

    fn render_enlarged_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let is_tight = self.area_w() < 1240.0;
        // The search box and the button stay where they are when the list is not enlarged.
        let search_w = self.hosts_w().min(360.0) - 65.0;
        let form = self.ssh_manager.new_group_open.then(|| {
            deferred(
                div()
                    .absolute()
                    .top(px(TOOLBAR_H - 4.0))
                    .left(px(search_w + 340.0))
                    .w(px(320.0))
                    .occlude()
                    .child(self.render_group_form(cx)),
            )
        });
        toolbar(theme)
            .relative()
            .pl(px(12.0))
            .pr(px(20.0))
            .child(self.render_host_search(cx).w(px(search_w)).flex_shrink_0())
            .child(ui::secondary_icon_btn(
                theme,
                "shrink-hosts",
                Icons::SHRINK,
                "缩小",
                cx.listener(|this, _, _, cx| this.toggle_enlarged_hosts(cx)),
            ))
            .child(self.render_host_filter(cx).w(px(236.0)))
            .child(self.render_new_group_btn(cx))
            .child(div().flex_1())
            .children(self.page_tools(is_tight, cx))
            .children(form)
    }

    /// What can be done with all hosts. Without words when there `is_tight` room.
    fn page_tools(&self, is_tight: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        type OnClick = fn(&mut WorkspaceView, &mut Context<WorkspaceView>);
        let theme = self.theme;
        let (vault, on_vault): (_, OnClick) = match vault_status() {
            VaultStatus::Unprotected => ("设主密码", |this, cx| {
                this.open_vault_modal(VaultModalKind::SetMasterPassword, cx);
            }),
            VaultStatus::Unlocked => ("改主密码", |this, cx| {
                this.open_vault_modal(VaultModalKind::ChangeMasterPassword, cx);
            }),
            VaultStatus::Locked => ("解锁保险库", |this, cx| {
                let kind = VaultModalKind::Unlock {
                    pending_connect: None,
                    hint: None,
                };
                this.open_vault_modal(kind, cx);
            }),
        };
        let tools: [(&'static str, &'static [u8], &'static str, OnClick); 5] = [
            ("hosts-keys", Icons::KEY, "密钥", |this, cx| {
                this.open_settings_tab(Some(SettingsCategory::Keys), cx);
            }),
            ("hosts-vault", Icons::LOCK, vault, on_vault),
            ("hosts-import", Icons::DOWNLOAD, "导入", |this, cx| {
                this.prompt_import_ssh_hosts(cx);
            }),
            ("hosts-backup", Icons::UPLOAD, "加密备份", |this, cx| {
                this.prompt_export_encrypted_backup(cx);
            }),
            ("hosts-export", Icons::FILE, "导出 Config", |this, cx| {
                this.prompt_export_ssh_hosts(false, cx);
            }),
        ];
        tools
            .into_iter()
            .map(|(id, svg, label, on_click)| {
                let on_click = cx.listener(move |this, _, _, cx| on_click(this, cx));
                match is_tight {
                    true => ui::square_btn(theme, id, svg, theme.text_secondary, label, on_click),
                    false => ui::secondary_icon_btn(theme, id, svg, label, on_click),
                }
                .into_any_element()
            })
            .chain([ui::primary_icon_btn(
                theme,
                "hosts-new",
                Icons::PLUS,
                "新建主机",
                cx.listener(|this, _, _, cx| this.ssh_manager_new_host(cx)),
            )
            .into_any_element()])
            .collect()
    }

    /// How an import, an export or something with a group went.
    fn render_host_notice(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let theme = self.theme;
        let (msg, is_err) = self.ssh_manager.notice.clone()?;
        let (bg, color) = match is_err {
            true => (theme.err_chip_bg, theme.accent_red),
            false => (theme.chosen_bg, theme.chosen_text),
        };
        Some(
            div()
                .id("dismiss-host-notice")
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px(px(self.pane_padding()))
                .py(px(7.0))
                .cursor_pointer()
                .bg(bg)
                .border_b_1()
                .border_color(theme.border_subtle)
                .text_size(px(12.0))
                .text_color(color)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.ssh_manager.notice = None;
                        cx.notify();
                    }),
                )
                .child(msg)
                .child(icon(Icons::CLOSE, px(11.0), color)),
        )
    }

    fn pane_padding(&self) -> f32 {
        if self.is_narrow() { 16.0 } else { 32.0 }
    }

    // ---------------------------------------------------------------------------------------------
    // The chosen host
    // ---------------------------------------------------------------------------------------------

    fn render_host_drawer(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .bg(theme.app_bg)
            .border_l_1()
            .border_color(theme.border_subtle)
            .shadow(theme.popover_shadows())
            .child(self.render_host_pane(true, cx))
    }

    fn render_host_pane(&self, in_drawer: bool, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let host = self.chosen_host();
        let pane = match (state.pane, &host) {
            // It has been deleted in the meantime.
            (HostPane::Info, None) => HostPane::Closed,
            (pane, _) => pane,
        };
        let content = match (pane, &host) {
            (HostPane::Info, Some(host)) => self.render_host_info(host, in_drawer, cx),
            (HostPane::Form, _) => self.render_host_form(in_drawer, cx),
            _ => vec![
                div()
                    .pt(px(180.0))
                    .child(ui::empty_state(
                        theme,
                        "在左边选一台主机",
                        "或者点分组右侧的加号，在那个分组里新建",
                    ))
                    .into_any_element(),
            ],
        };
        let padding = if in_drawer { 20.0 } else { self.pane_padding() };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("host-pane")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.ssh_mgr_scroll_handle)
                    .px(px(padding))
                    .py(px(if in_drawer { 18.0 } else { 24.0 }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .max_w(px(CONTENT_W))
                            .mx_auto()
                            .gap(px(if in_drawer { 12.0 } else { 16.0 }))
                            .children(content),
                    ),
            )
            .when(pane == HostPane::Form, |el| {
                el.child(self.render_form_footer(padding, in_drawer, cx))
            })
    }

    /// The host that is chosen in the list.
    pub(crate) fn chosen_host(&self) -> Option<SshHostProfile> {
        let id = self.ssh_manager.selected_id.as_deref()?;
        let hosts = self.host_store.read().all_hosts();
        hosts.into_iter().find(|host| host.id == id)
    }

    fn close_drawer_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::icon_btn(
            self.theme,
            "close-host",
            Icons::CLOSE,
            "关闭",
            false,
            cx.listener(|this, _, _, cx| {
                this.ssh_manager.pane = HostPane::Closed;
                cx.notify();
            }),
        )
    }

    /// What the host is, and what can be done with it.
    fn render_host_info(
        &self,
        host: &SshHostProfile,
        in_drawer: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let is_rdp = host.protocol == HostProtocol::Rdp;
        let is_production = self.host_store.read().is_host_production(host);
        let (files, edited, connected) = (host.clone(), host.clone(), host.clone());
        let name = div()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(host.name.clone()),
                    )
                    .when(is_production, |el| el.child(ui::production_tag(theme)))
                    .children(host_badge(theme, host))
                    .when(self.is_host_live(&host.id), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(11.0))
                                .text_color(theme.text_secondary)
                                .child(ui::dot(6.0, theme.accent_green))
                                .child("已连接"),
                        )
                    }),
            )
            .child(
                div()
                    .truncate()
                    .font_family(mono)
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(host.display_address()),
            );
        let buttons = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .when(!is_rdp, |el| {
                el.child(ui::secondary_icon_btn(
                    theme,
                    "host-files",
                    Icons::FOLDER,
                    "SFTP 文件",
                    cx.listener(move |this, _, _, cx| this.open_files_of(files.clone(), cx)),
                ))
            })
            .child(self.render_test_btn(cx))
            .child(ui::secondary_icon_btn(
                theme,
                "host-edit",
                Icons::EDIT,
                "编辑",
                cx.listener(move |this, _, _, cx| this.edit_host(edited.clone(), None, cx)),
            ))
            .child(ui::primary_icon_btn(
                theme,
                "host-connect",
                Icons::PLAY,
                "连接",
                cx.listener(move |this, _, _, cx| this.connect_from_page(connected.clone(), cx)),
            ));
        let is_tight = in_drawer || self.is_narrow();
        let header = match is_tight {
            true => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .child(name)
                        .when(in_drawer, |el| el.child(self.close_drawer_btn(cx))),
                )
                .child(buttons),
            false => div()
                .flex()
                .items_center()
                .gap_4()
                .child(name)
                .child(buttons),
        };
        let result = self.render_form_message();

        let mut parts = vec![header.into_any_element()];
        parts.extend(result.map(IntoElement::into_any_element));
        parts.push(
            self.render_host_facts(host, if is_tight { 2 } else { 4 })
                .into_any_element(),
        );
        if !is_rdp {
            parts.push(self.render_host_forwards(host, cx).into_any_element());
        }
        let notes = host.notes.trim();
        parts.push(
            ui::card(theme)
                .child(ui::card_title(theme, "备注信息"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(match notes.is_empty() {
                            true => theme.text_muted,
                            false => theme.text_primary,
                        })
                        .child(match notes.is_empty() {
                            true => "没有备注".to_string(),
                            false => notes.to_string(),
                        }),
                )
                .into_any_element(),
        );
        parts
    }

    fn render_test_btn(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::secondary_icon_btn(
            self.theme,
            "host-test",
            Icons::ZAP,
            match self.ssh_manager.testing_connection {
                true => "测试中…",
                false => "测试连接",
            },
            cx.listener(|this, _, _, cx| {
                if !this.ssh_manager.testing_connection {
                    this.ssh_manager_test_connection(cx);
                }
            }),
        )
    }

    /// Where the host is and how to get in, in so many `columns`.
    fn render_host_facts(&self, host: &SshHostProfile, columns: u16) -> Div {
        let theme = self.theme;
        let is_rdp = host.protocol == HostProtocol::Rdp;
        let via_jumpserver = !is_rdp && host.bastion_mode == BastionMode::JumpServerDirect;
        let jump = host.proxy_jump.as_deref().unwrap_or_default().trim();
        let uses_jump = !jump.is_empty() && (is_rdp || host.bastion_mode != BastionMode::Direct);
        let has_password = term_ssh::load_secret(&host.id).is_some();
        let password = match (has_password, vault_status()) {
            (true, _) => "已存入保险库",
            (false, VaultStatus::Locked) => "保险库还没解锁",
            (false, _) => "没有保存，连接时再问",
        };
        let key = host
            .identity_file
            .as_deref()
            .unwrap_or("~/.ssh 里的默认私钥");
        let mono = |text: &str| Fact::Mono(text.to_string());
        let plain = |text: &str| Fact::Plain(text.to_string());

        let mut facts = vec![
            (address_label(is_rdp, host.bastion_mode), mono(&host.host)),
            ("端口", mono(&host.port.to_string())),
            match host.jumpserver_user.as_deref() {
                Some(user) if via_jumpserver => ("JumpServer 登录账号", mono(user)),
                _ => ("登录用户名", mono(&host.user)),
            },
            ("所属分组", Fact::Group(host.group.clone())),
            (
                "连接方式",
                plain(match is_rdp {
                    true => HostProtocol::Rdp.label(),
                    false => host.bastion_mode.label(),
                }),
            ),
        ];
        let asset = (&host.jumpserver_system_user, &host.target_asset);
        facts.push(match asset {
            (Some(account), Some(asset)) if via_jumpserver => {
                ("目标资产", mono(&format!("{account}@{asset}")))
            }
            _ if via_jumpserver => ("目标资产", plain("从菜单里选")),
            _ if uses_jump => ("跳板机", mono(jump)),
            _ if is_rdp => ("分辨率", plain(&host.rdp.resolution_label())),
            _ if host.keepalive_secs == 0 => ("心跳保活", plain("关闭")),
            _ => ("心跳保活", plain(&format!("{} 秒", host.keepalive_secs))),
        });
        let auth = match is_rdp {
            true => &SshAuthMethod::Password,
            false => &host.auth,
        };
        facts.push(("认证方式", plain(auth_label(auth))));
        facts.push(match auth {
            SshAuthMethod::PrivateKey => ("私钥", mono(key)),
            SshAuthMethod::Agent => ("密钥", plain("由 SSH Agent 提供")),
            SshAuthMethod::Password | SshAuthMethod::Auto => ("登录密码", plain(password)),
        });
        let facts = facts.into_iter().map(|(label, fact)| {
            let value = div()
                .min_w_0()
                .truncate()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(theme.text_primary);
            div()
                .min_w_0()
                .child(ui::caption(theme, label))
                .child(match fact {
                    Fact::Plain(text) => value.child(text),
                    Fact::Mono(text) => value
                        .font_family(self.settings.font_family.clone())
                        .child(text),
                    Fact::Group(name) => value.child(self.group_name(&name)),
                })
        });
        ui::card(theme)
            .child(ui::card_title(theme, "连接信息"))
            .child(
                div()
                    .grid()
                    .grid_cols(columns)
                    .gap_x(px(12.0))
                    .gap_y(px(if columns > 2 { 16.0 } else { 12.0 }))
                    .children(facts.collect::<Vec<_>>()),
            )
    }

    /// A group with its colour and those above it.
    fn group_name(&self, name: &str) -> Div {
        let store = self.host_store.read();
        let color = store.group_by_name(name).map(|g| g.color_hex.as_str());
        let color = parse_hex_rgb(color.unwrap_or("#268bd2"), 0x268bd2);
        div()
            .flex()
            .items_center()
            .gap(px(7.0))
            .min_w_0()
            .child(ui::dot(7.0, rgb(color)))
            .child(div().min_w_0().truncate().child(name.replace('/', " / ")))
    }

    fn render_host_forwards(&self, host: &SshHostProfile, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let is_own = !host.from_ssh_config;
        let edited = host.clone();
        let host_for_center = host.id.clone();
        let rows = host
            .port_forwards
            .iter()
            .enumerate()
            .map(|(i, rule)| {
                let id = host.id.clone();
                let is_daemon_on = self.shared.tunnel_daemon.is_rule_active(&host.id, &rule.id);
                let host_daemon = host.clone();
                let rule_daemon = rule.clone();
                self.forward_row(rule)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(if is_daemon_on {
                                theme.accent_green
                            } else {
                                theme.text_muted
                            })
                            .child(if is_daemon_on { "常驻中" } else { "常驻" }),
                    )
                    .child(ui::toggle_switch(
                        theme,
                        format!("host-forward-daemon-{i}"),
                        is_daemon_on,
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_persistent_tunnel(
                                host_daemon.clone(),
                                rule_daemon.clone(),
                                cx,
                            );
                        }),
                    ))
                    .when(is_own, |el| {
                        el.child(auto_start_label(theme)).child(ui::toggle_switch(
                            theme,
                            format!("host-forward-{i}"),
                            rule.auto_start,
                            cx.listener(move |this, _, _, cx| {
                                this.toggle_forward_auto_start(&id, i, cx);
                            }),
                        ))
                    })
            })
            .collect::<Vec<_>>();
        let is_empty = rows.is_empty();
        ui::card(theme)
            .child(
                ui::card_title(theme, "端口转发")
                    .child(ui::row_action(
                        theme,
                        "host-open-tunnels-center",
                        "常驻隧道中心",
                        cx.listener(move |this, _, _, cx| {
                            this.open_tunnels_page(Some(host_for_center.clone()), cx);
                        }),
                    ))
                    .child(ui::row_action(
                        theme,
                        "host-add-forward",
                        "+ 添加",
                        cx.listener(move |this, _, _, cx| {
                            this.edit_host(edited.clone(), Some(FormPart::Forwards), cx);
                        }),
                    )),
            )
            .when(is_empty, |el| {
                el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.text_muted)
                        .child("还没有转发规则"),
                )
            })
            .when(!is_empty, |el| {
                el.child(div().flex().flex_col().gap_2().children(rows))
            })
    }

    /// A rule, without what can be done with it.
    fn forward_row(&self, rule: &term_ssh::PortForwardRule) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(38.0))
            .px_3()
            .rounded(ui::CONTROL_RADIUS)
            .bg(theme.app_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .text_size(px(12.0))
            .child(
                ui::tag(rule.kind.flag(), theme.chosen_bg, theme.chosen_text)
                    .text_size(px(11.0))
                    .px(px(7.0))
                    .py(px(1.0)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(120.0))
                    .truncate()
                    .text_color(theme.text_command)
                    .child(rule.name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(self.settings.font_family.clone())
                    .text_size(px(11.5))
                    .text_color(theme.text_secondary)
                    .child(rule.summary()),
            )
    }

    // ---------------------------------------------------------------------------------------------
    // The form
    // ---------------------------------------------------------------------------------------------

    /// What is always asked for first, and the rest one click away.
    fn render_host_form(&self, in_drawer: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let is_rdp = form.protocol == HostProtocol::Rdp;
        let svg = match (&form.editing_id, is_rdp) {
            (Some(_), _) => Icons::EDIT,
            (None, true) => Icons::MONITOR,
            (None, false) => Icons::SERVER,
        };
        let title = match (&form.editing_id, self.chosen_host()) {
            (Some(_), Some(host)) => format!("编辑主机：{}", host.name),
            (Some(_), None) => "编辑主机".to_string(),
            (None, _) if is_rdp => "新建远程桌面".to_string(),
            (None, _) => "新建主机".to_string(),
        };
        let title = div()
            .flex()
            .items_center()
            .child(ui::modal_title(theme, svg, title).flex_1())
            .when(in_drawer, |el| el.child(self.close_drawer_btn(cx)));
        let mut parts = vec![
            title.into_any_element(),
            self.render_form_basics(in_drawer, cx).into_any_element(),
        ];
        if is_rdp {
            parts.push(self.render_form_desktop(cx).into_any_element());
            parts.push(self.render_form_desktop_more(cx).into_any_element());
        } else {
            parts.push(self.render_form_login(cx).into_any_element());
            parts.push(self.render_form_more(cx).into_any_element());
        }
        parts
    }

    /// What and where it is.
    fn render_form_basics(&self, in_drawer: bool, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let is_rdp = form.protocol == HostProtocol::Rdp;
        let protocols = [
            (HostProtocol::Ssh, Icons::SERVER, "SSH 终端"),
            (HostProtocol::Rdp, Icons::MONITOR, "RDP 远程桌面 (Windows)"),
        ];
        let protocols = protocols.map(|(protocol, svg, label)| {
            ui::tile(
                theme,
                ("protocol", protocol as usize),
                Some(svg),
                label,
                form.protocol == protocol,
                cx.listener(move |this, _, _, cx| this.set_form_protocol(protocol, cx)),
            )
        });
        let (port_w, user_w) = if in_drawer {
            (84.0, 120.0)
        } else {
            (120.0, 160.0)
        };
        ui::card(theme)
            .child(ui::card_title(theme, "基本信息"))
            .child(ui::tiles().children(protocols))
            .child(
                form_row()
                    .child(ui::labeled(
                        theme,
                        "显示名称 / 别名",
                        self.form_input(HostFormField::Name, cx),
                    ))
                    .child(ui::labeled(theme, "所属分组", self.render_group_menu(cx))),
            )
            .child(
                form_row()
                    .child(ui::labeled(
                        theme,
                        address_label(is_rdp, form.bastion_mode),
                        self.form_input(HostFormField::Host, cx),
                    ))
                    .child(
                        ui::labeled(theme, "端口", self.form_input(HostFormField::Port, cx))
                            .flex_none()
                            .w(px(port_w)),
                    )
                    // JumpServer has an account of its own, which is asked for with the asset.
                    .when(!form.is_jumpserver(), |el| {
                        el.child(
                            ui::labeled(
                                theme,
                                "登录用户名",
                                self.form_input(HostFormField::User, cx),
                            )
                            .flex_none()
                            .w(px(user_w)),
                        )
                    }),
            )
    }

    fn render_group_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let menu = state.group_menu_open.then(|| {
            let groups = self.host_store.read().groups().to_vec();
            let lines = groups
                .into_iter()
                .enumerate()
                .map(|(i, group)| {
                    let is_chosen = state.form.group == group.name;
                    ui::choice_row(theme, ("form-group", i), is_chosen)
                        .flex_shrink_0()
                        .child(div().flex_1().min_w_0().child(self.group_name(&group.name)))
                        .when(group.is_production, |el| {
                            el.child(ui::production_tag(theme))
                        })
                        .when(is_chosen, |el| el.child(ui::check_mark(theme)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.ssh_manager.form.group = group.name.clone();
                                this.ssh_manager.group_menu_open = false;
                                cx.notify();
                            }),
                        )
                })
                .collect::<Vec<_>>();
            deferred(
                ui::menu(theme)
                    .id("form-groups")
                    .absolute()
                    .top(px(36.0))
                    .left_0()
                    .right_0()
                    .max_h(px(280.0))
                    .overflow_y_scroll()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                        // The button under the pointer must not open it again.
                        this.dismissed_by_click = Some(ev.position);
                        this.ssh_manager.group_menu_open = false;
                        cx.notify();
                    }))
                    .children(lines),
            )
        });
        div()
            .relative()
            .w_full()
            .child(ui::popup_btn(
                theme,
                "form-group-menu",
                state.group_menu_open,
                self.group_name(&state.form.group),
                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                    if this.dismissed_by_click.take() != Some(ev.position) {
                        this.ssh_manager.group_menu_open = true;
                        cx.notify();
                    }
                }),
            ))
            .children(menu)
    }

    fn set_form_protocol(&mut self, protocol: HostProtocol, cx: &mut Context<Self>) {
        let form = &mut self.ssh_manager.form;
        form.protocol = protocol;
        if form.protocol == HostProtocol::Rdp {
            if form.port == "22" || form.port == "2222" {
                form.port = "3389".into();
            }
            let me = std::env::var("USER").unwrap_or_default();
            if form.user == me || form.user == "root" {
                form.user = "Administrator".into();
            }
            form.auto_warpify = false;
        } else if form.port == "3389" {
            form.port = "22".into();
        }
        cx.notify();
    }

    fn set_form_bastion(&mut self, way: BastionMode, cx: &mut Context<Self>) {
        let form = &mut self.ssh_manager.form;
        form.bastion_mode = way;
        let untouched = HostFormState::new_empty(true).user;
        if form.is_jumpserver() && form.jumpserver_user.is_empty() && form.user != untouched {
            form.jumpserver_user = form.user.clone();
        }
        match way {
            BastionMode::JumpServerDirect if form.port == "22" => form.port = "2222".into(),
            BastionMode::Direct | BastionMode::ProxyJumpChain if form.port == "2222" => {
                form.port = "22".into();
            }
            _ => {}
        }
        match way {
            BastionMode::Direct => {}
            BastionMode::ProxyJumpChain => form.focused = HostFormField::ProxyJump,
            BastionMode::JumpServerDirect => form.focused = HostFormField::JumpServerUser,
        }
        cx.notify();
    }

    /// How to log in, and what that takes.
    fn render_form_login(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let methods = [
            SshAuthMethod::Auto,
            SshAuthMethod::Agent,
            SshAuthMethod::PrivateKey,
            SshAuthMethod::Password,
        ];
        let methods = methods
            .into_iter()
            .enumerate()
            .map(|(i, method)| {
                ui::tile(
                    theme,
                    ("auth-method", i),
                    None,
                    auth_label(&method),
                    form.auth == method,
                    cx.listener(move |this, _, _, cx| {
                        let form = &mut this.ssh_manager.form;
                        form.auth = method.clone();
                        match method {
                            SshAuthMethod::PrivateKey => form.focused = HostFormField::IdentityFile,
                            SshAuthMethod::Password => form.focused = HostFormField::Password,
                            _ => {}
                        }
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();
        let about = match form.auth {
            SshAuthMethod::Auto => Some("依次尝试 SSH Agent、~/.ssh 里的私钥和下面的密码。"),
            SshAuthMethod::Agent => Some("使用 SSH Agent 里的密钥。"),
            _ => None,
        };
        ui::card(theme)
            .child(ui::card_title(theme, "身份认证"))
            .child(ui::tiles().children(methods))
            .children(about.map(|text| {
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(text)
            }))
            .when(form.asks_for_key(), |el| el.child(self.render_form_key(cx)))
            .when(form.asks_for_password(), |el| {
                el.child(self.render_form_password("登录密码", cx))
            })
    }

    fn render_form_key(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let chosen = self.ssh_manager.form.identity_file.trim();
        let keys = self
            .managed_ssh_keys
            .iter()
            .take(8)
            .enumerate()
            .map(|(i, key)| {
                let path = key.display_path();
                let is_chosen =
                    chosen == path || term_ssh::expand_tilde_path(chosen) == key.private_path;
                let color = match is_chosen {
                    true => theme.chosen_text,
                    false => theme.accent_warp,
                };
                ui::chip(theme, ("form-key", i), is_chosen)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.ssh_manager.form.identity_file = path.clone();
                            cx.notify();
                        }),
                    )
                    .child(icon(Icons::KEY, px(11.0), color))
                    .child(key.name.clone())
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                form_row()
                    .items_end()
                    .gap_2()
                    .child(ui::labeled(
                        theme,
                        "私钥路径",
                        self.form_input(HostFormField::IdentityFile, cx),
                    ))
                    .child(ui::secondary_icon_btn(
                        theme,
                        "browse-key",
                        Icons::KEY,
                        "浏览私钥…",
                        cx.listener(|this, _, _, cx| this.prompt_browse_ssh_key(cx)),
                    )),
            )
            .when(!keys.is_empty(), |el| {
                el.child(chips(theme, "已托管密钥：").children(keys))
            })
    }

    fn render_form_password(&self, label: &'static str, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let is_shown = self.ssh_manager.form.show_password;
        form_row()
            .items_end()
            .gap_2()
            .child(ui::labeled(
                theme,
                label,
                self.form_input(HostFormField::Password, cx),
            ))
            .child(ui::secondary_icon_btn(
                theme,
                "toggle-password",
                Icons::EYE,
                if is_shown { "隐藏" } else { "显示" },
                cx.listener(|this, _, _, cx| {
                    let form = &mut this.ssh_manager.form;
                    form.show_password = !form.show_password;
                    cx.notify();
                }),
            ))
    }

    /// What is seldom needed. Each line says how it is, and opens when it is to be changed.
    fn render_form_more(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let way = match (form.bastion_mode, form.proxy_jump.trim()) {
            (BastionMode::ProxyJumpChain, jump) if !jump.is_empty() => {
                format!("{}，经过 {jump}", form.bastion_mode.label())
            }
            (way, _) => way.label().to_string(),
        };
        let forwards = match form.port_forwards.len() {
            0 => "未设置".to_string(),
            n => format!("{n} 条"),
        };
        let has_totp = form.has_saved_totp || !form.totp_secret.trim().is_empty();
        let notes = match form.notes.trim() {
            "" => "未填写".to_string(),
            notes => notes.to_string(),
        };
        let keepalive = div()
            .flex()
            .items_center()
            .gap_2()
            .text_color(theme.text_muted)
            .child("每")
            .child(
                div().w(px(52.0)).child(
                    self.form_input(HostFormField::KeepaliveSecs, cx)
                        .h(px(26.0)),
                ),
            )
            .child("秒一次");
        let open = self.ssh_manager.open_part;
        let is_open = |part| open == Some(part);
        ui::card(theme)
            .child(ui::card_title(theme, "更多选项"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .my(px(-9.0))
                    .child(
                        self.fold_line(FormPart::Way, "连接方式", way, cx)
                            .border_t_0(),
                    )
                    .when(is_open(FormPart::Way), |el| {
                        el.child(self.render_form_way(cx))
                    })
                    .child(self.fold_line(FormPart::Forwards, "端口转发", forwards, cx))
                    .when(is_open(FormPart::Forwards), |el| {
                        el.child(self.render_form_forwards(cx))
                    })
                    .child(self.fold_line(
                        FormPart::Totp,
                        "TOTP 动态口令",
                        if has_totp { "已设置" } else { "未设置" }.to_string(),
                        cx,
                    ))
                    .when(is_open(FormPart::Totp), |el| {
                        el.child(self.render_form_totp(cx))
                    })
                    .child(self.fold_line(FormPart::Notes, "备注信息", notes, cx))
                    .when(is_open(FormPart::Notes), |el| {
                        el.child(folded().child(self.form_input(HostFormField::Notes, cx)))
                    })
                    .child(more_line(theme, "心跳保活").child(keepalive))
                    .child(
                        more_line(theme, "启用 SSH Agent 转发").child(self.form_switch(
                            "form-forward-agent",
                            form.forward_agent,
                            |form| form.forward_agent = !form.forward_agent,
                            cx,
                        )),
                    )
                    .child(
                        more_line(theme, "远程自动启用块模式").child(self.form_switch(
                            "form-auto-warpify",
                            form.auto_warpify,
                            |form| form.auto_warpify = !form.auto_warpify,
                            cx,
                        )),
                    ),
            )
    }

    fn fold_line(
        &self,
        part: FormPart,
        label: &'static str,
        value: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = self.theme;
        let is_open = self.ssh_manager.open_part == Some(part);
        more_line(theme, label)
            .id(("form-part", part as usize))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    let state = &mut this.ssh_manager;
                    state.open_part = (state.open_part != Some(part)).then_some(part);
                    let field = match (part, state.form.bastion_mode) {
                        (FormPart::Way, BastionMode::Direct) => None,
                        (FormPart::Way, BastionMode::ProxyJumpChain) => {
                            Some(HostFormField::ProxyJump)
                        }
                        (FormPart::Way, BastionMode::JumpServerDirect) => {
                            Some(HostFormField::JumpServerUser)
                        }
                        (FormPart::Forwards, _) => Some(HostFormField::PfName),
                        (FormPart::Totp, _) => Some(HostFormField::TotpSecret),
                        (FormPart::Notes, _) => Some(HostFormField::Notes),
                    };
                    // What is folded away must not go on taking what is typed.
                    state.form.focused = match state.open_part {
                        Some(_) => field.unwrap_or(state.form.focused),
                        None => HostFormField::Name,
                    };
                    cx.notify();
                }),
            )
            .child(
                div()
                    .max_w(gpui::relative(0.62))
                    .truncate()
                    .text_color(theme.text_muted)
                    .child(value),
            )
            .child(icon(
                match is_open {
                    true => Icons::CHEVRON_DOWN,
                    false => Icons::CHEVRON_RIGHT,
                },
                px(13.0),
                theme.text_muted,
            ))
    }

    fn form_switch(
        &self,
        id: &'static str,
        is_on: bool,
        toggle: fn(&mut HostFormState),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        ui::toggle_switch(
            self.theme,
            id,
            is_on,
            cx.listener(move |this, _, _, cx| {
                toggle(&mut this.ssh_manager.form);
                cx.notify();
            }),
        )
    }

    /// What it takes to get to the host when it is not reached directly.
    fn render_form_way(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let ways = BastionMode::ALL.map(|way| {
            ui::tile(
                theme,
                ("form-way", way as usize),
                None,
                way.label(),
                form.bastion_mode == way,
                cx.listener(move |this, _, _, cx| this.set_form_bastion(way, cx)),
            )
        });
        let part = folded().child(ui::tiles().children(ways));
        match form.bastion_mode {
            BastionMode::Direct => part,
            BastionMode::ProxyJumpChain => {
                let hosts = self
                    .other_ssh_hosts()
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| {
                        ui::suggestion(
                            theme,
                            ("append-jump", i),
                            format!("+ {name}"),
                            false,
                            cx.listener(move |this, _, _, cx| {
                                let chain = &mut this.ssh_manager.form.proxy_jump;
                                if !chain.trim().is_empty() {
                                    chain.push(',');
                                }
                                chain.push_str(&name);
                                cx.notify();
                            }),
                        )
                    })
                    .collect::<Vec<_>>();
                part.child(ui::labeled(
                    theme,
                    "跳板链主机（多个用英文逗号分隔，如 bastion1,bastion2）",
                    self.form_input(HostFormField::ProxyJump, cx),
                ))
                .when(!hosts.is_empty(), |el| {
                    el.child(chips(theme, "点击追加跳板：").children(hosts))
                })
            }
            BastionMode::JumpServerDirect => part.child(
                form_row()
                    .child(ui::labeled(
                        theme,
                        "JumpServer 登录账号",
                        self.form_input(HostFormField::JumpServerUser, cx),
                    ))
                    .child(ui::labeled(
                        theme,
                        "资产系统用户",
                        self.form_input(HostFormField::JumpServerSystemUser, cx),
                    ))
                    .child(ui::labeled(
                        theme,
                        "目标资产地址",
                        self.form_input(HostFormField::TargetAsset, cx),
                    )),
            ),
        }
    }

    /// Saved hosts that this one can be reached through.
    fn other_ssh_hosts(&self) -> Vec<String> {
        let editing = self.ssh_manager.form.editing_id.as_deref();
        let hosts = self.host_store.read().all_hosts();
        hosts
            .into_iter()
            .filter(|h| h.protocol == HostProtocol::Ssh && editing != Some(h.id.as_str()))
            .map(|h| h.name)
            .take(8)
            .collect()
    }

    fn render_form_forwards(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let rules = form
            .port_forwards
            .iter()
            .enumerate()
            .map(|(i, rule)| {
                self.forward_row(rule)
                    .child(auto_start_label(theme))
                    .child(ui::toggle_switch(
                        theme,
                        format!("form-forward-{i}"),
                        rule.auto_start,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(rule) = this.ssh_manager.form.port_forwards.get_mut(i) {
                                rule.auto_start = !rule.auto_start;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(ui::icon_btn(
                        theme,
                        format!("form-forward-delete-{i}"),
                        Icons::TRASH,
                        "删除这条规则",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            let rules = &mut this.ssh_manager.form.port_forwards;
                            if i < rules.len() {
                                rules.remove(i);
                            }
                            cx.notify();
                        }),
                    ))
            })
            .collect::<Vec<_>>();
        let kinds = ForwardKind::ALL.map(|kind| {
            ui::suggestion(
                theme,
                ("forward-kind", kind as usize),
                kind.flag(),
                form.pf_kind == kind,
                cx.listener(move |this, _, _, cx| {
                    this.ssh_manager.form.pf_kind = kind;
                    cx.notify();
                }),
            )
        });
        let narrow = |label: &'static str, field: HostFormField, w: f32, cx: &mut Context<Self>| {
            ui::labeled(theme, label, self.form_input(field, cx))
                .flex_none()
                .w(px(w))
        };
        let has_target = form.pf_kind != ForwardKind::DynamicSocks5;
        let new_rule = div()
            .flex()
            .flex_col()
            .gap_2()
            .p(px(10.0))
            .rounded(ui::CONTROL_RADIUS)
            .bg(theme.app_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .child(div().flex().gap(px(6.0)).children(kinds))
            .child(
                form_row()
                    .items_end()
                    .gap_2()
                    .child(ui::labeled(
                        theme,
                        "隧道名称",
                        self.form_input(HostFormField::PfName, cx),
                    ))
                    .child(narrow("绑定端口", HostFormField::PfBindPort, 78.0, cx))
                    .when(has_target, |el| {
                        el.child(narrow("目标地址", HostFormField::PfTargetHost, 108.0, cx))
                            .child(narrow("目标端口", HostFormField::PfTargetPort, 78.0, cx))
                    })
                    .child(ui::secondary_icon_btn(
                        theme,
                        "add-forward",
                        Icons::PLUS,
                        "添加",
                        cx.listener(|this, _, _, cx| {
                            let page = &mut this.ssh_manager;
                            if let Err(err) = page.form.add_draft_port_forward() {
                                page.say(err, true);
                            }
                            cx.notify();
                        }),
                    )),
            );
        folded().children(rules).child(new_rule)
    }

    fn render_form_totp(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        // The code of this very moment, from what has been typed or saved.
        let code = match form.totp_secret.trim() {
            "" => form.editing_id.as_deref().and_then(load_totp_secret),
            typed => Some(typed.to_string()),
        };
        let code = code.and_then(|secret| generate_totp_now(&secret).ok());
        folded()
            .child(
                form_row()
                    .items_center()
                    .child(self.form_input(HostFormField::TotpSecret, cx).flex_1())
                    .when_some(code, |el, (code, seconds)| {
                        let copied = code.clone();
                        el.child(
                            ui::chip(theme, "copy-live-totp", true)
                                .h(ui::CONTROL_H)
                                .font_family(self.settings.font_family.clone())
                                .text_size(px(13.0))
                                .tooltip(make_tooltip("点击复制", theme))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.copy_text(copied.clone(), "已复制动态口令", cx);
                                    }),
                                )
                                .child(code),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme.text_muted)
                                .child(format!("{seconds} 秒")),
                        )
                    }),
            )
            .when(form.has_saved_totp && form.totp_secret.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child("已保存，留空就保持不变"),
                )
            })
    }

    /// How a Windows desktop is opened.
    fn render_form_desktop(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let form = &self.ssh_manager.form;
        let sizes = RdpSettings::PRESET_RESOLUTIONS.into_iter().enumerate();
        let sizes = sizes
            .map(|(i, (w, h, label))| {
                let is_chosen = match w {
                    0 => form.rdp_fullscreen || form.rdp_width == 0,
                    _ => !form.rdp_fullscreen && (form.rdp_width, form.rdp_height) == (w, h),
                };
                ui::tile(
                    theme,
                    ("rdp-size", i),
                    None,
                    label,
                    is_chosen,
                    cx.listener(move |this, _, _, cx| {
                        let form = &mut this.ssh_manager.form;
                        form.rdp_fullscreen = w == 0;
                        (form.rdp_width, form.rdp_height) = (w, h);
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();
        let client = MacRdpClient::detect().display_name();
        let line = |label: &'static str, switch: Stateful<Div>| {
            div()
                .flex()
                .items_center()
                .h(px(24.0))
                .text_size(px(12.0))
                .text_color(theme.text_primary)
                .child(div().flex_1().child(label))
                .child(switch)
        };
        ui::card(theme)
            .child(
                ui::card_title(theme, "远程桌面设置").child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(format!("用 {client} 打开")),
                ),
            )
            .child(ui::labeled(
                theme,
                "分辨率预设",
                ui::tiles().children(sizes),
            ))
            .child(self.render_form_password("Windows 登录密码", cx))
            .child(line(
                "双向剪贴板共享",
                self.form_switch(
                    "rdp-clipboard",
                    form.rdp_clipboard,
                    |form| form.rdp_clipboard = !form.rdp_clipboard,
                    cx,
                ),
            ))
            .child(line(
                "自动适配窗口分辨率",
                self.form_switch(
                    "rdp-dynamic-size",
                    form.rdp_dynamic_res,
                    |form| form.rdp_dynamic_res = !form.rdp_dynamic_res,
                    cx,
                ),
            ))
            .child(line(
                "管理员控制台会话",
                self.form_switch(
                    "rdp-admin",
                    form.rdp_admin,
                    |form| form.rdp_admin = !form.rdp_admin,
                    cx,
                ),
            ))
    }

    fn render_form_desktop_more(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let jump = self.ssh_manager.form.proxy_jump.trim();
        let jumps = self
            .other_ssh_hosts()
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let is_chosen = jump == name;
                ui::suggestion(
                    theme,
                    ("rdp-jump", i),
                    name.clone(),
                    is_chosen,
                    cx.listener(move |this, _, _, cx| {
                        let jump = &mut this.ssh_manager.form.proxy_jump;
                        match is_chosen {
                            true => jump.clear(),
                            false => *jump = name.clone(),
                        }
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();
        let input = |label: &'static str, field: HostFormField, cx: &mut Context<Self>| {
            ui::labeled(theme, label, self.form_input(field, cx))
        };
        ui::card(theme)
            .child(ui::card_title(theme, "更多选项"))
            .child(
                form_row()
                    .child(input("AD 域（选填）", HostFormField::RdpDomain, cx))
                    .child(input(
                        "共享本机目录（映射为磁盘，选填）",
                        HostFormField::RdpShareFolder,
                        cx,
                    )),
            )
            .child(
                form_row()
                    .child(input(
                        "RD Gateway 网关（选填）",
                        HostFormField::RdpGateway,
                        cx,
                    ))
                    .child(input(
                        "负载均衡令牌（选填）",
                        HostFormField::RdpLoadBalance,
                        cx,
                    )),
            )
            .child(input("SSH 跳板隧道（选填）", HostFormField::ProxyJump, cx))
            .when(!jumps.is_empty(), |el| {
                el.child(chips(theme, "一键绑定 SSH 跳板机：").children(jumps))
            })
            .child(input("备注信息", HostFormField::Notes, cx))
    }

    /// What came of testing or saving, if the form is still what it was then.
    fn render_form_message(&self) -> Option<Div> {
        let theme = self.theme;
        let (text, is_error) = self.ssh_manager.message()?;
        let color = match is_error {
            true => theme.accent_red,
            false => theme.accent_green,
        };
        let message = div().text_size(px(12.0)).text_color(color);
        Some(message.child(text.to_string()))
    }

    /// What can be done with the host in the form. It never scrolls away.
    fn render_form_footer(
        &self,
        padding: f32,
        in_drawer: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let state = &self.ssh_manager;
        let is_rdp = state.form.protocol == HostProtocol::Rdp;
        let editing = state.form.editing_id.as_deref();
        let deletable = self
            .chosen_host()
            .filter(|host| !host.from_ssh_config && editing == Some(host.id.as_str()));
        let result = self.render_form_message();
        let save = match cfg!(target_os = "macos") {
            true => "保存配置 (⌘S)",
            false => "保存配置 (Ctrl+S)",
        };
        div()
            .flex_shrink_0()
            .px(px(padding))
            .py(px(13.0))
            .bg(theme.sidebar_bg)
            .border_t_1()
            .border_color(theme.border_subtle)
            .child(
                // As wide as the form above, and in the same place.
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .max_w(px(CONTENT_W))
                    .mx_auto()
                    .children(result)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(deletable, |el, host| {
                                el.child(ui::red_btn(
                                    theme,
                                    "host-delete",
                                    Icons::TRASH,
                                    if in_drawer {
                                        "删除"
                                    } else {
                                        "删除此主机"
                                    },
                                    cx.listener(move |this, _, _, cx| {
                                        let hosts = std::slice::from_ref(&host);
                                        this.ask_first(ConfirmState::hosts(hosts, &[]), cx);
                                    }),
                                ))
                            })
                            .child(div().flex_1())
                            .child(ui::secondary_btn(
                                theme,
                                "host-cancel",
                                "取消",
                                cx.listener(|this, _, _, cx| this.leave_host_form(cx)),
                            ))
                            .child(self.render_test_btn(cx))
                            .child(ui::secondary_icon_btn(
                                theme,
                                "host-save",
                                Icons::CHECK,
                                if in_drawer { "保存配置" } else { save },
                                cx.listener(|this, _, _, cx| this.ssh_manager_save(false, cx)),
                            ))
                            .child(ui::primary_icon_btn(
                                theme,
                                "host-save-and-connect",
                                Icons::PLAY,
                                match is_rdp {
                                    true => "保存并启动 RDP",
                                    false => "保存并立即连接",
                                },
                                cx.listener(|this, _, _, cx| this.ssh_manager_save(true, cx)),
                            )),
                    ),
            )
    }

    fn form_input(&self, field: HostFormField, cx: &mut Context<Self>) -> Stateful<Div> {
        use HostFormField::{Name, Notes, PfName};
        let state = &self.ssh_manager;
        let is_focused = self.focused_field() == Some(Field::HostForm(field));
        let is_prose = matches!(field, Name | Notes | PfName);
        ui::input_box(self.theme, is_focused)
            .id(("host-field", field as usize))
            .w_full()
            // What has to be right to the letter.
            .when(!is_prose, |el| {
                el.font_family(self.settings.font_family.clone())
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.ssh_manager.search_focused = false;
                    this.ssh_manager.new_group_open = false;
                    this.ssh_manager.form.focused = field;
                    cx.notify();
                }),
            )
            .child(self.render_field(
                Field::HostForm(field),
                state.form.field_value(field),
                field.placeholder(),
                14.0,
                cx,
            ))
    }
}

/// What is known about a host.
enum Fact {
    Plain(String),
    /// To be read letter by letter.
    Mono(String),
    Group(String),
}

fn toolbar(theme: Theme) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_2()
        .h(px(TOOLBAR_H))
        .bg(theme.sidebar_bg)
        .border_b_1()
        .border_color(theme.border_subtle)
}

fn address_label(is_rdp: bool, way: BastionMode) -> &'static str {
    match (is_rdp, way) {
        (true, _) => "Windows 主机地址 / IP",
        (false, BastionMode::JumpServerDirect) => "堡垒机地址 / IP",
        (false, _) => "主机地址 / IP",
    }
}

fn auth_label(method: &SshAuthMethod) -> &'static str {
    match method {
        SshAuthMethod::Auto => "自动协商",
        SshAuthMethod::Agent => "SSH Agent",
        SshAuthMethod::PrivateKey => "私钥文件",
        SshAuthMethod::Password => "密码认证",
    }
}

fn auto_start_label(theme: Theme) -> Div {
    div()
        .flex_shrink_0()
        .text_size(px(11.0))
        .text_color(theme.text_muted)
        .child("连上自启")
}

/// Inputs next to each other.
fn form_row() -> Div {
    div().flex().w_full().min_w_0().gap(px(12.0))
}

/// Things to pick from, after a few words about them.
fn chips(theme: Theme, about: impl Into<SharedString>) -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.0)).child(
        div()
            .text_size(px(11.0))
            .text_color(theme.text_muted)
            .child(about.into()),
    )
}

/// A line of what is seldom needed. Its value goes to the right end.
fn more_line(theme: Theme, label: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(36.0))
        .border_t_1()
        .border_color(theme.border_subtle)
        .text_size(px(12.0))
        .text_color(theme.text_primary)
        .child(div().flex_1().flex_shrink_0().child(label))
}

/// Below an open line.
fn folded() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .pt(px(2.0))
        .pb(px(14.0))
}
