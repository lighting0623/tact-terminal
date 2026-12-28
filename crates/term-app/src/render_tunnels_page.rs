//! Dedicated persistent SSH Tunnels center (`WorkspacePage::Tunnels` / `PageTabKind::Tunnels`).
//!
//! Tunnels started here run inside [`term_ssh::PersistentTunnelDaemon`] independently of terminal
//! tabs: closing a terminal tab (or closing the window on macOS while Tact stays in the Dock)
//! leaves every persistent `-L` / `-R` / `-D SOCKS5` tunnel running with TCP + SSH dual-layer
//! keepalives and infinite exponential-backoff auto-reconnect.

use std::collections::{BTreeMap, HashSet};

use gpui::{ClipboardItem, Context, Div, FontWeight, IntoElement, MouseButton, div, prelude::*, px};
use term_ssh::{
    DaemonConnState, DaemonTunnelSnapshot, ForwardKind, HostProtocol, PortForwardRule,
    SshHostProfile, VaultStatus, format_human_size,
};
use uuid::Uuid;

use crate::icons::{Icons, icon};
use crate::modals::{PageTabKind, WorkspacePage};
use crate::reconnect::can_log_in_alone;
use crate::text_field::Field;
use crate::ui;
use crate::workspace::{UiEvent, WorkspaceView};

impl WorkspaceView {
    /// Opens the persistent SSH Tunnels center as a native closable page tab (`⌘W` / `Ctrl+W`).
    pub fn open_tunnels_page(&mut self, preselect_host_id: Option<String>, cx: &mut Context<Self>) {
        self.leave_side_inputs(cx);
        self.tools_menu_open = false;
        self.tunnel_center.notice = None;
        if let Some(hid) = preselect_host_id {
            let has_rules = self
                .shared
                .tunnel_daemon
                .snapshots()
                .iter()
                .any(|s| s.host_id == hid)
                || self
                    .host_store
                    .read()
                    .all_hosts()
                    .into_iter()
                    .any(|h| h.id == hid && !h.port_forwards.is_empty());
            self.tunnel_center.host_id = Some(hid);
            // Only expand the creation form automatically when this host has no tunnels yet.
            self.tunnel_center.creating = !has_rules;
        } else if self.tunnel_center.host_id.is_none() {
            self.tunnel_center.host_id = self
                .host_store
                .read()
                .all_hosts()
                .into_iter()
                .find(|h| h.protocol == HostProtocol::Ssh)
                .map(|h| h.id);
        }
        self.open_page_tab(PageTabKind::Tunnels, cx);
    }

    /// Auto-starts saved rules marked `keep_alive = true` whose hosts can authenticate unattended.
    /// Safe to call at startup and again right after unlocking the Vault.
    pub fn boot_persistent_tunnels(&self) {
        if term_ssh::vault_status() == VaultStatus::Locked {
            return;
        }
        let store = self.host_store.read().clone();
        let hosts = store.all_hosts();
        let daemon = self.shared.tunnel_daemon.clone();
        let agent_socket = self.effective_agent_socket_opt();
        let forward_agent = self.settings.ssh_forward_agent_default;

        for host in hosts {
            if host.protocol != HostProtocol::Ssh || !can_log_in_alone(&host) {
                continue;
            }
            for rule in host.port_forwards.iter().filter(|r| r.keep_alive).cloned() {
                if daemon.is_rule_active(&host.id, &rule.id) {
                    continue;
                }
                let d = daemon.clone();
                let h = host.clone();
                let sock = agent_socket.clone();
                let st = store.clone();
                self.rt.spawn(async move {
                    if let Err(err) = d.start_rule(h, rule, sock, forward_agent, None, st).await {
                        tracing::warn!("启动常驻 SSH 隧道失败: {err}");
                    }
                });
            }
        }
    }

    /// Starts or stops a rule in [`term_ssh::PersistentTunnelDaemon`].
    /// If the rule is currently running in an open terminal tab's tab-scoped `TunnelManager`, pauses
    /// the tab-scoped listener first so the persistent daemon takes over the port cleanly.
    pub fn toggle_persistent_tunnel(
        &mut self,
        host: SshHostProfile,
        mut rule: PortForwardRule,
        cx: &mut Context<Self>,
    ) {
        let is_active = self.shared.tunnel_daemon.is_rule_active(&host.id, &rule.id);
        let daemon = self.shared.tunnel_daemon.clone();
        let ui_tx = self.ui_tx.clone();

        if is_active {
            // Turning off persistent mode also clears auto-boot `keep_alive` on the latest saved
            // host record (never clobbering newer rules with a stale tab profile clone).
            if !host.from_ssh_config {
                let maybe_saved = self
                    .host_store
                    .read()
                    .saved_hosts()
                    .iter()
                    .find(|h| h.id == host.id)
                    .cloned();
                if let Some(mut updated) = maybe_saved {
                    if let Some(r) = updated.port_forwards.iter_mut().find(|r| r.id == rule.id) {
                        r.keep_alive = false;
                    }
                    let _ = self.host_store.write().upsert(updated);
                }
            }
            let hid = host.id.clone();
            let rid = rule.id.clone();
            let rname = rule.name.clone();
            self.rt.spawn(async move {
                daemon.stop_rule(&hid, &rid).await;
                let _ = ui_tx.send(UiEvent::TunnelDaemonNotice {
                    msg: format!("已停止常驻隧道：{}", rname),
                    is_error: false,
                });
            });
            cx.notify();
            return;
        }

        // Persist `keep_alive = true` onto the latest saved host record if this host is managed in
        // `saved_hosts`, preserving all other saved tunnels on the same host.
        rule.keep_alive = true;
        if !host.from_ssh_config {
            let maybe_saved = self
                .host_store
                .read()
                .saved_hosts()
                .iter()
                .find(|h| h.id == host.id)
                .cloned();
            if let Some(mut updated) = maybe_saved {
                if let Some(existing) = updated.port_forwards.iter_mut().find(|r| r.id == rule.id) {
                    existing.keep_alive = true;
                } else {
                    updated.port_forwards.push(rule.clone());
                }
                let _ = self.host_store.write().upsert(updated);
            }
        }

        // Free any tab-scoped listener holding the exact same rule id before daemon binds the port.
        let tab_tunnels: Vec<_> = self
            .tabs
            .iter()
            .flat_map(|t| &t.panes)
            .filter(|p| p.ssh_profile.as_ref().is_some_and(|hp| hp.id == host.id))
            .filter_map(|p| p.session.tunnels())
            .collect();

        let agent_socket = self.effective_agent_socket_opt();
        let forward_agent = self.settings.ssh_forward_agent_default;
        let asker = Some(self.login_asker().for_passwords_too());
        let store_snap = self.host_store.read().clone();

        self.rt.spawn(async move {
            for tm in tab_tunnels {
                tm.stop_rule(&rule.id).await;
            }
            match daemon
                .start_rule(
                    host,
                    rule.clone(),
                    agent_socket,
                    forward_agent,
                    asker,
                    store_snap,
                )
                .await
            {
                Ok(()) => {
                    let _ = ui_tx.send(UiEvent::TunnelDaemonNotice {
                        msg: format!("常驻隧道已启动：{}（{}）", rule.name, rule.summary()),
                        is_error: false,
                    });
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::TunnelDaemonNotice {
                        msg: format!("启动常驻隧道失败：{err:#}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn toggle_rule_boot_keep_alive(
        &mut self,
        host_id: &str,
        rule_id: &str,
        cx: &mut Context<Self>,
    ) {
        let saved = self.host_store.read().saved_hosts().to_vec();
        let Some(mut host) = saved.into_iter().find(|h| h.id == host_id) else {
            return;
        };
        let Some(rule) = host.port_forwards.iter_mut().find(|r| r.id == rule_id) else {
            return;
        };
        rule.keep_alive = !rule.keep_alive;
        let now_on = rule.keep_alive;
        let saved_res = self.host_store.write().upsert(host.clone());
        if let Err(err) = saved_res {
            self.show_toast(format!("保存失败：{err}"), cx);
            return;
        }
        let store_snap = self.host_store.read().clone();
        self.shared
            .tunnel_daemon
            .update_host_profile(host, store_snap);
        self.show_toast(
            if now_on {
                "已开启随软件启动自动常驻"
            } else {
                "已关闭随软件自动启动"
            },
            cx,
        );
        cx.notify();
    }

    pub fn create_and_start_persistent_tunnel(&mut self, cx: &mut Context<Self>) {
        let all_hosts: Vec<SshHostProfile> = self
            .host_store
            .read()
            .all_hosts()
            .into_iter()
            .filter(|h| h.protocol == HostProtocol::Ssh)
            .collect();
        let chosen = self
            .tunnel_center
            .host_id
            .as_deref()
            .and_then(|id| all_hosts.iter().find(|h| h.id == id))
            .or_else(|| all_hosts.first())
            .cloned();
        let Some(mut host) = chosen else {
            self.tunnel_center.notice =
                Some(("请先在「主机管理」中添加一台 SSH 主机".into(), true));
            cx.notify();
            return;
        };

        let Ok(bind_port) = self.tunnel_center.bind_port.trim().parse::<u16>() else {
            self.tunnel_center.notice = Some(("绑定端口需在 1 到 65535 之间".into(), true));
            cx.notify();
            return;
        };
        if bind_port == 0 {
            self.tunnel_center.notice = Some(("绑定端口需在 1 到 65535 之间".into(), true));
            cx.notify();
            return;
        }

        let kind = self.tunnel_center.kind;
        let target_port = if kind == ForwardKind::DynamicSocks5 {
            0
        } else {
            match self.tunnel_center.target_port.trim().parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => {
                    self.tunnel_center.notice = Some(("目标端口需在 1 到 65535 之间".into(), true));
                    cx.notify();
                    return;
                }
            }
        };
        let target_host = if self.tunnel_center.target_host.trim().is_empty() {
            "127.0.0.1".to_string()
        } else {
            self.tunnel_center.target_host.trim().to_string()
        };
        let bind_host = if self.tunnel_center.bind_host.trim().is_empty() {
            "127.0.0.1".to_string()
        } else {
            self.tunnel_center.bind_host.trim().to_string()
        };
        let name = if self.tunnel_center.name.trim().is_empty() {
            format!("{} :{}", kind.flag(), bind_port)
        } else {
            self.tunnel_center.name.trim().to_string()
        };
        let keep_alive = self.tunnel_center.keep_alive_on_boot;

        let rule = PortForwardRule {
            id: Uuid::new_v4().to_string(),
            name,
            kind,
            bind_host,
            bind_port,
            target_host,
            target_port,
            auto_start: false,
            keep_alive,
        };

        if !host.from_ssh_config {
            host.port_forwards.push(rule.clone());
            if let Err(err) = self.host_store.write().upsert(host.clone()) {
                self.tunnel_center.notice = Some((format!("保存规则失败：{err}"), true));
                cx.notify();
                return;
            }
        }

        self.tunnel_center.name.clear();
        self.tunnel_center.bind_port.clear();
        self.tunnel_center.target_port.clear();
        self.tunnel_center.creating = false;
        self.tunnel_center.notice = None;

        let daemon = self.shared.tunnel_daemon.clone();
        let agent_socket = self.effective_agent_socket_opt();
        let forward_agent = self.settings.ssh_forward_agent_default;
        let asker = Some(self.login_asker().for_passwords_too());
        let store_snap = self.host_store.read().clone();
        let ui_tx = self.ui_tx.clone();

        self.rt.spawn(async move {
            match daemon
                .start_rule(
                    host,
                    rule.clone(),
                    agent_socket,
                    forward_agent,
                    asker,
                    store_snap,
                )
                .await
            {
                Ok(()) => {
                    let _ = ui_tx.send(UiEvent::TunnelDaemonNotice {
                        msg: format!("常驻隧道已启动：{}（{}）", rule.name, rule.summary()),
                        is_error: false,
                    });
                }
                Err(err) => {
                    let _ = ui_tx.send(UiEvent::TunnelDaemonNotice {
                        msg: format!("启动常驻隧道失败：{err:#}"),
                        is_error: true,
                    });
                }
            }
        });
        cx.notify();
    }

    pub fn delete_persistent_tunnel_rule(
        &mut self,
        host_id: String,
        rule_id: String,
        cx: &mut Context<Self>,
    ) {
        let saved = self.host_store.read().saved_hosts().to_vec();
        if let Some(mut host) = saved.into_iter().find(|h| h.id == host_id) {
            host.port_forwards.retain(|r| r.id != rule_id);
            let _ = self.host_store.write().upsert(host);
        }
        let daemon = self.shared.tunnel_daemon.clone();
        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            daemon.stop_rule(&host_id, &rule_id).await;
            let _ = ui_tx.send(UiEvent::TunnelDaemonNotice {
                msg: "已删除该隧道规则".into(),
                is_error: false,
            });
        });
        cx.notify();
    }

    pub fn render_tunnels_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let daemon = &self.shared.tunnel_daemon;
        let snapshots = daemon.snapshots();
        let active_rules = snapshots.len();
        let active_hosts = daemon.active_host_count();
        let reconnecting_hosts = daemon.reconnecting_host_count();

        let mut snap_by_key: BTreeMap<(String, String), DaemonTunnelSnapshot> = BTreeMap::new();
        for snap in &snapshots {
            snap_by_key.insert((snap.host_id.clone(), snap.rule.id.clone()), snap.clone());
        }

        let (all_ssh_hosts, saved_host_ids) = {
            let store = self.host_store.read();
            let saved_ids: HashSet<String> = store
                .saved_hosts()
                .iter()
                .map(|h| h.id.clone())
                .collect();
            let ssh_hosts: Vec<SshHostProfile> = store
                .all_hosts()
                .into_iter()
                .filter(|h| h.protocol == HostProtocol::Ssh)
                .collect();
            (ssh_hosts, saved_ids)
        };

        // Collect all saved-host tunnel groups PLUS any active daemon tunnels whose host is
        // ad-hoc (quick-connect / `ssh user@host`), shadowed `~/.ssh/config`, or removed from the
        // host store so active persistent tunnels are never hidden behind the empty state.
        let host_blocks = collect_tunnel_host_blocks(&all_ssh_hosts, &snapshots, |hid| {
            daemon.host_profile(hid)
        });

        let status_summary = match (active_rules, reconnecting_hosts) {
            (0, _) => "TCP + SSH 双层心跳保活 · 关窗口不断开 · 断线无限自动重连".to_string(),
            (n, 0) => format!("已常驻 {n} 条隧道 · {active_hosts} 台主机在线 · 双层心跳保活中"),
            (n, r) => format!("常驻 {n} 条隧道 · {r} 台主机正在自动重连恢复…"),
        };

        let notice = self.tunnel_center.notice.clone().map(|(msg, is_err)| {
            let (bg, fg) = match is_err {
                true => (theme.err_chip_bg, theme.accent_red),
                false => (theme.chosen_bg, theme.chosen_text),
            };
            div()
                .px_3()
                .py_2()
                .rounded(ui::CONTROL_RADIUS)
                .bg(bg)
                .text_size(px(12.0))
                .text_color(fg)
                .child(msg)
        });

        let header = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_6()
            .py_3()
            .bg(theme.sidebar_bg)
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(ui::secondary_icon_btn(
                        theme,
                        "tunnels-back-terminal",
                        Icons::ARROW_LEFT,
                        "返回终端",
                        cx.listener(|this, _, _, cx| {
                            this.page = WorkspacePage::Terminal;
                            cx.notify();
                        }),
                    ))
                    .child(icon(Icons::LINK, px(16.0), theme.accent_warp))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child("SSH 常驻隧道"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(if reconnecting_hosts > 0 {
                                theme.accent_yellow
                            } else if active_rules > 0 {
                                theme.accent_green
                            } else {
                                theme.text_muted
                            })
                            .child(status_summary),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(active_rules > 0, |el| {
                        el.child(ui::secondary_icon_btn(
                            theme,
                            "tunnels-wake-now",
                            Icons::REFRESH,
                            "立即巡检重连",
                            cx.listener(|this, _, _, cx| {
                                this.shared.tunnel_daemon.notify_wake();
                                this.show_toast("已触发全部常驻隧道心跳巡检与重连", cx);
                            }),
                        ))
                    })
                    .child(ui::primary_icon_btn(
                        theme,
                        "tunnels-open-create",
                        if self.tunnel_center.creating {
                            Icons::CLOSE
                        } else {
                            Icons::PLUS
                        },
                        if self.tunnel_center.creating {
                            "收起新建"
                        } else {
                            "新建常驻隧道"
                        },
                        cx.listener(|this, _, _, cx| {
                            this.tunnel_center.creating = !this.tunnel_center.creating;
                            this.tunnel_center.notice = None;
                            if this.tunnel_center.creating && this.tunnel_center.host_id.is_none() {
                                this.tunnel_center.host_id = this
                                    .host_store
                                    .read()
                                    .all_hosts()
                                    .into_iter()
                                    .find(|h| h.protocol == HostProtocol::Ssh)
                                    .map(|h| h.id);
                            }
                            cx.notify();
                        }),
                    )),
            );

        let create_card = self
            .tunnel_center
            .creating
            .then(|| self.render_create_persistent_tunnel_card(&all_ssh_hosts, cx));

        let cards = host_blocks
            .into_iter()
            .enumerate()
            .map(|(idx, (host, rules))| {
                let is_saved_host = saved_host_ids.contains(&host.id);
                self.render_host_tunnel_card(idx, host, is_saved_host, rules, &snap_by_key, cx)
            })
            .collect::<Vec<_>>();

        let is_empty = cards.is_empty() && !self.tunnel_center.creating;

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(theme.app_bg)
            .child(header)
            .child(
                div()
                    .id("tunnels-page-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_6()
                    .py_5()
                    .child(
                        div()
                            .max_w(px(980.0))
                            .mx_auto()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .children(notice)
                            .children(create_card)
                            .when(is_empty, |el| {
                                el.child(
                                    ui::card(theme).child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .py_6()
                                            .gap_3()
                                            .child(ui::empty_state(
                                                theme,
                                                "还没有配置 SSH 隧道",
                                                "支持 -L 本地端口映射、-R 远端反向暴露与 -D SOCKS5 代理；开启常驻后独立于终端窗口运行，断网或休眠恢复后自动无限重连",
                                            ))
                                            .child(ui::primary_icon_btn(
                                                theme,
                                                "tunnels-empty-create",
                                                Icons::PLUS,
                                                "新建第一条常驻隧道",
                                                cx.listener(|this, _, _, cx| {
                                                    this.tunnel_center.creating = true;
                                                    cx.notify();
                                                }),
                                            )),
                                    ),
                                )
                            })
                            .children(cards),
                    ),
            )
    }

    fn render_create_persistent_tunnel_card(
        &self,
        hosts: &[SshHostProfile],
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let st = &self.tunnel_center;
        let chosen_id = st
            .host_id
            .as_deref()
            .or_else(|| hosts.first().map(|h| h.id.as_str()));

        let host_chips = hosts
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let hid = h.id.clone();
                let selected = chosen_id == Some(h.id.as_str());
                ui::suggestion(
                    theme,
                    ("tc-host", i),
                    format!("{} ({})", h.name, h.host),
                    selected,
                    cx.listener(move |this, _, _, cx| {
                        this.tunnel_center.host_id = Some(hid.clone());
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();

        let kind_chips = ForwardKind::ALL.map(|kind| {
            ui::suggestion(
                theme,
                ("tc-kind", kind as usize),
                match kind {
                    ForwardKind::Local => "-L 本地端口映射（访问远端内网服务）",
                    ForwardKind::Remote => "-R 远端反向转发（把本机端口暴露到远端）",
                    ForwardKind::DynamicSocks5 => "-D SOCKS5 动态代理（全局内网代理）",
                },
                st.kind == kind,
                cx.listener(move |this, _, _, cx| {
                    this.tunnel_center.kind = kind;
                    cx.notify();
                }),
            )
        });

        let bind_scopes = [
            ("127.0.0.1", "仅本机 (127.0.0.1)"),
            ("0.0.0.0", "局域网共享 (0.0.0.0)"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (addr, label))| {
            ui::suggestion(
                theme,
                ("tc-bind-scope", i),
                label,
                st.bind_host == addr,
                cx.listener(move |this, _, _, cx| {
                    this.tunnel_center.bind_host = addr.into();
                    cx.notify();
                }),
            )
        });

        let has_target = st.kind != ForwardKind::DynamicSocks5;
        let field_box =
            |idx: u8, val: &str, hint: &'static str, w: Option<f32>, cx: &mut Context<Self>| {
                let input = ui::input_box(theme, st.focused == idx)
                    .id(("tc-input", idx as usize))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.tunnel_center.focused = idx;
                            cx.notify();
                        }),
                    )
                    .child(self.render_field(Field::TunnelCenter(idx), val, hint, 13.0, cx));
                match w {
                    Some(width) => input.w(px(width)),
                    None => input.flex_1(),
                }
            };

        ui::card(theme)
            .border_color(theme.accent_warp)
            .child(ui::card_title(theme, "新建常驻 SSH 隧道"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(ui::caption(theme, "选择跳板 / 目标 SSH 主机"))
                            .when(hosts.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_size(px(12.0))
                                        .text_color(theme.text_muted)
                                        .child("暂无已保存的 SSH 主机")
                                        .child(ui::row_action(
                                            theme,
                                            "tc-goto-ssh-mgr",
                                            "去添加主机 →",
                                            cx.listener(|this, _, _, cx| {
                                                this.open_ssh_manager_page(None, cx);
                                            }),
                                        )),
                                )
                            })
                            .when(!hosts.is_empty(), |el| {
                                el.child(div().flex().flex_wrap().gap_1().children(host_chips))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(ui::caption(theme, "转发模式"))
                            .child(div().flex().flex_wrap().gap_2().children(kind_chips)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(ui::caption(
                                theme,
                                if st.kind == ForwardKind::Remote {
                                    "远端监听范围"
                                } else {
                                    "本地监听范围"
                                },
                            ))
                            .child(div().flex().gap_2().children(bind_scopes)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_end()
                            .gap_3()
                            .child(
                                ui::labeled(
                                    theme,
                                    "隧道名称（选填）",
                                    field_box(0, &st.name, "如 生产 MySQL / 内网代理", None, cx),
                                )
                                .min_w(px(180.0))
                                .flex_1(),
                            )
                            .child(ui::labeled(
                                theme,
                                if st.kind == ForwardKind::Remote {
                                    "远端绑定端口"
                                } else {
                                    "本地绑定端口"
                                },
                                field_box(1, &st.bind_port, "如 13306", Some(120.0), cx),
                            ))
                            .when(has_target, |el| {
                                el.child(ui::labeled(
                                    theme,
                                    "目标地址",
                                    field_box(2, &st.target_host, "127.0.0.1", Some(180.0), cx),
                                ))
                                .child(ui::labeled(
                                    theme,
                                    "目标端口",
                                    field_box(3, &st.target_port, "如 3306", Some(120.0), cx),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pt_1()
                            .child(ui::checkbox_row(
                                theme,
                                "tc-boot-keepalive",
                                "启动 Tact 时自动连接并在后台一直保持不断开",
                                st.keep_alive_on_boot,
                                cx.listener(|this, _, _, cx| {
                                    this.tunnel_center.keep_alive_on_boot =
                                        !this.tunnel_center.keep_alive_on_boot;
                                    cx.notify();
                                }),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(ui::secondary_btn(
                                        theme,
                                        "tc-cancel-btn",
                                        "取消",
                                        cx.listener(|this, _, _, cx| {
                                            this.tunnel_center.creating = false;
                                            cx.notify();
                                        }),
                                    ))
                                    .child(ui::primary_icon_btn(
                                        theme,
                                        "tc-submit-btn",
                                        Icons::PLAY,
                                        "保存并开启常驻守护",
                                        cx.listener(|this, _, _, cx| {
                                            this.create_and_start_persistent_tunnel(cx);
                                        }),
                                    )),
                            ),
                    ),
            )
    }

    fn render_host_tunnel_card(
        &self,
        host_idx: usize,
        host: SshHostProfile,
        is_saved_host: bool,
        rules: Vec<PortForwardRule>,
        snap_by_key: &BTreeMap<(String, String), DaemonTunnelSnapshot>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let host_state = self.shared.tunnel_daemon.host_state(&host.id);
        let (badge_text, badge_fg, badge_bg) = match &host_state {
            Some((DaemonConnState::Connected, reconnects, secs)) => {
                let up = secs.map(format_uptime_short).unwrap_or_default();
                let rec = if *reconnects > 0 {
                    format!(" · 已自动恢复 {reconnects} 次")
                } else {
                    String::new()
                };
                let ka = if host.keepalive_secs == 0 {
                    15
                } else {
                    host.keepalive_secs
                };
                (
                    format!("● 已保持连接 · 心跳 {ka}s · 已运行 {up}{rec}"),
                    theme.accent_green,
                    theme.accent_green.opacity(0.12),
                )
            }
            Some((state @ DaemonConnState::Connecting, _, _))
            | Some((state @ DaemonConnState::Reconnecting { .. }, _, _)) => (
                format!("↻ {}", state.label()),
                theme.accent_yellow,
                theme.accent_yellow.opacity(0.14),
            ),
            Some((DaemonConnState::AuthPaused { error }, _, _)) => (
                format!("⚠ 等待认证：{error}"),
                theme.accent_red,
                theme.err_chip_bg,
            ),
            None => (
                "未启动常驻守护".to_string(),
                theme.text_muted,
                theme.surface_elevated,
            ),
        };

        let host_for_add = host.id.clone();
        let host_for_edit = host.clone();
        let is_own_host = is_saved_host && !host.from_ssh_config;
        let source_badge = if host.from_ssh_config {
            Some("~/.ssh/config")
        } else if !is_saved_host {
            Some("临时会话")
        } else {
            None
        };

        let rows = rules
            .into_iter()
            .enumerate()
            .map(|(r_idx, rule)| {
                let snap = snap_by_key.get(&(host.id.clone(), rule.id.clone()));
                let is_running = snap.is_some();
                let is_connected = snap.is_some_and(|s| s.conn_state.is_connected());
                let is_reconnecting = snap.is_some_and(|s| s.conn_state.is_reconnecting());
                let dot_color = if is_connected {
                    theme.accent_green
                } else if is_reconnecting {
                    theme.accent_yellow
                } else {
                    theme.text_muted
                };

                let copy_addr = match rule.kind {
                    ForwardKind::Local => Some(format!(
                        "{}:{}",
                        if rule.bind_host == "0.0.0.0" {
                            "127.0.0.1"
                        } else {
                            &rule.bind_host
                        },
                        rule.bind_port
                    )),
                    ForwardKind::DynamicSocks5 => Some(format!(
                        "socks5://{}:{}",
                        if rule.bind_host == "0.0.0.0" {
                            "127.0.0.1"
                        } else {
                            &rule.bind_host
                        },
                        rule.bind_port
                    )),
                    ForwardKind::Remote => None,
                };

                let traffic = snap.map(|s| {
                    format!(
                        "活跃连接 {} · ↑ {} · ↓ {}",
                        s.active_conns,
                        format_human_size(s.bytes_tx),
                        format_human_size(s.bytes_rx)
                    )
                });
                let err_line = snap.and_then(|s| s.error.clone());

                let host_toggle = host.clone();
                let rule_toggle = rule.clone();
                let host_boot = host.id.clone();
                let rule_boot = rule.id.clone();
                let host_del = host.id.clone();
                let rule_del = rule.id.clone();
                let uid = host_idx * 1000 + r_idx;

                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded(ui::CONTROL_RADIUS)
                    .bg(theme.app_bg)
                    .border_1()
                    .border_color(if is_connected {
                        theme.accent_green.opacity(0.45)
                    } else if is_reconnecting {
                        theme.accent_yellow.opacity(0.5)
                    } else {
                        theme.border_subtle
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(ui::dot(7.5, dot_color))
                            .child(
                                ui::tag(rule.kind.flag(), theme.chosen_bg, theme.chosen_text)
                                    .text_size(px(11.0))
                                    .px(px(7.0))
                                    .py(px(1.0)),
                            )
                            .child(
                                div()
                                    .max_w(px(160.0))
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_command)
                                    .child(rule.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(self.settings.font_family.clone())
                                    .text_size(px(12.0))
                                    .text_color(theme.text_secondary)
                                    .child(rule.summary()),
                            )
                            .children(traffic.map(|t| {
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(theme.text_muted)
                                    .child(t)
                            }))
                            .when_some(copy_addr, |el, addr| {
                                el.child(ui::icon_btn(
                                    theme,
                                    format!("tc-copy-{uid}"),
                                    Icons::COPY,
                                    format!("复制本地接入地址 {addr}"),
                                    false,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            addr.clone(),
                                        ));
                                        this.show_toast(format!("已复制 {addr}"), cx);
                                    }),
                                ))
                            })
                            .when(is_own_host, |el| {
                                el.child(ui::suggestion(
                                    theme,
                                    format!("tc-autostart-{uid}"),
                                    "随软件自启",
                                    rule.keep_alive,
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_rule_boot_keep_alive(
                                            &host_boot, &rule_boot, cx,
                                        );
                                    }),
                                ))
                            })
                            .child(ui::icon_btn(
                                theme,
                                format!("tc-del-{uid}"),
                                Icons::TRASH,
                                if is_own_host {
                                    "删除此隧道规则"
                                } else {
                                    "停止并移除此常驻隧道"
                                },
                                false,
                                cx.listener(move |this, _, _, cx| {
                                    this.delete_persistent_tunnel_rule(
                                        host_del.clone(),
                                        rule_del.clone(),
                                        cx,
                                    );
                                }),
                            ))
                            .child(ui::toggle_switch(
                                theme,
                                format!("tc-switch-{uid}"),
                                is_running,
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_persistent_tunnel(
                                        host_toggle.clone(),
                                        rule_toggle.clone(),
                                        cx,
                                    );
                                }),
                            )),
                    )
                    .children(err_line.map(|e| ui::error_text(theme, e)))
            })
            .collect::<Vec<_>>();

        ui::card(theme)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .pb_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(icon(Icons::SERVER, px(14.0), theme.chosen_text))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(host.name.clone()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(self.settings.font_family.clone())
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child(host.display_address()),
                            )
                            .when_some(source_badge, |el, badge| {
                                el.child(
                                    ui::tag(badge, theme.surface_elevated, theme.text_muted)
                                        .text_size(px(10.5))
                                        .px(px(6.0)),
                                )
                            })
                            .when_some(host.bastion_mode.short_badge(), |el, b| {
                                el.child(
                                    ui::tag(b, theme.surface_elevated, theme.text_secondary)
                                        .text_size(px(10.5))
                                        .px(px(6.0)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2()
                                    .py(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(badge_bg)
                                    .text_size(px(11.0))
                                    .text_color(badge_fg)
                                    .child(badge_text),
                            )
                            .when(is_saved_host || host.from_ssh_config, |el| {
                                el.child(ui::row_action(
                                    theme,
                                    format!("tc-host-add-{host_idx}"),
                                    "+ 添加隧道",
                                    cx.listener(move |this, _, _, cx| {
                                        this.tunnel_center.host_id = Some(host_for_add.clone());
                                        this.tunnel_center.creating = true;
                                        cx.notify();
                                    }),
                                ))
                            })
                            .when(is_own_host, |el| {
                                el.child(ui::row_action(
                                    theme,
                                    format!("tc-host-edit-{host_idx}"),
                                    "主机设置",
                                    cx.listener(move |this, _, _, cx| {
                                        this.open_ssh_manager_page(Some(host_for_edit.clone()), cx);
                                    }),
                                ))
                            }),
                    ),
            )
            .child(div().flex().flex_col().gap_2().children(rows))
    }
}

fn collect_tunnel_host_blocks(
    all_ssh_hosts: &[SshHostProfile],
    snapshots: &[DaemonTunnelSnapshot],
    daemon_profile: impl Fn(&str) -> Option<SshHostProfile>,
) -> Vec<(SshHostProfile, Vec<PortForwardRule>)> {
    let mut host_blocks: Vec<(SshHostProfile, Vec<PortForwardRule>)> = Vec::new();
    let mut seen_host_ids: HashSet<String> = HashSet::new();

    for host in all_ssh_hosts {
        let mut rules = host.port_forwards.clone();
        for snap in snapshots.iter().filter(|s| s.host_id == host.id) {
            if !rules.iter().any(|r| r.id == snap.rule.id) {
                rules.push(snap.rule.clone());
            }
        }
        if !rules.is_empty() {
            seen_host_ids.insert(host.id.clone());
            host_blocks.push((host.clone(), rules));
        }
    }

    // Any active daemon rules whose host is not in `all_ssh_hosts` (for example ad-hoc
    // `ssh user@host` / quick-connect sessions, shadowed `~/.ssh/config` aliases, or deleted
    // hosts) still appear under their own host card so the Tunnels page never hides live rules.
    let mut orphan_groups: BTreeMap<String, Vec<&DaemonTunnelSnapshot>> = BTreeMap::new();
    for snap in snapshots {
        if !seen_host_ids.contains(&snap.host_id) {
            orphan_groups
                .entry(snap.host_id.clone())
                .or_default()
                .push(snap);
        }
    }
    for (host_id, snaps) in orphan_groups {
        let host = daemon_profile(&host_id).unwrap_or_else(|| {
            let first = snaps[0];
            let (user, host_port) = first
                .host_addr
                .split_once('@')
                .unwrap_or(("root", first.host_addr.as_str()));
            let (addr, port) = host_port
                .rsplit_once(':')
                .and_then(|(h, p)| p.parse::<u16>().ok().map(|port| (h, port)))
                .unwrap_or((host_port, 22));
            let mut profile = SshHostProfile::new(first.host_name.clone(), addr, user);
            profile.id = host_id.clone();
            profile.port = port;
            profile.keepalive_secs = first.keepalive_secs;
            profile
        });
        let mut rules = Vec::with_capacity(snaps.len());
        for snap in snaps {
            if !rules.iter().any(|r: &PortForwardRule| r.id == snap.rule.id) {
                rules.push(snap.rule.clone());
            }
        }
        if !rules.is_empty() {
            host_blocks.push((host, rules));
        }
    }

    host_blocks
}

fn format_uptime_short(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}秒")
    } else if secs < 3600 {
        format!("{}分{}秒", secs / 60, secs % 60)
    } else if secs < 86_400 {
        format!("{}小时{}分", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}天{}小时", secs / 86_400, (secs % 86_400) / 3600)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_daemon_tunnels_on_unsaved_or_shadowed_hosts_are_still_listed() {
        let saved = SshHostProfile::new("prod-api", "192.0.2.10", "ops");
        let adhoc_id = "quick-adhoc-host-1".to_string();
        let mut adhoc_profile = SshHostProfile::new("jump-temp", "198.51.100.14", "dev");
        adhoc_profile.id = adhoc_id.clone();
        adhoc_profile.port = 2222;

        let r1 = PortForwardRule::new_local("mysql", 13306, "127.0.0.1", 3306);
        let r2 = PortForwardRule::new_local("redis", 16379, "127.0.0.1", 6379);
        let make_snap = |rule: PortForwardRule| DaemonTunnelSnapshot {
            host_id: adhoc_id.clone(),
            host_name: adhoc_profile.name.clone(),
            host_addr: adhoc_profile.display_address(),
            keepalive_secs: 20,
            conn_state: DaemonConnState::Connected,
            reconnect_count: 0,
            connected_secs: Some(42),
            rule,
            active_conns: 1,
            bytes_tx: 1024,
            bytes_rx: 2048,
            error: None,
        };
        let snaps = vec![make_snap(r1.clone()), make_snap(r2.clone())];

        let blocks = collect_tunnel_host_blocks(&[saved], &snaps, |hid| {
            (hid == adhoc_id).then(|| adhoc_profile.clone())
        });
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].0.id, adhoc_id);
        assert_eq!(blocks[0].0.name, "jump-temp");
        assert_eq!(blocks[0].1.len(), 2);
        assert_eq!(blocks[0].1[0].bind_port, 13306);
        assert_eq!(blocks[0].1[1].bind_port, 16379);
    }

    #[test]
    fn orphan_daemon_tunnel_reconstructs_host_when_daemon_profile_unavailable() {
        let rule = PortForwardRule::new_local("web", 18080, "127.0.0.1", 8080);
        let snap = DaemonTunnelSnapshot {
            host_id: "gone-host".into(),
            host_name: "staging".into(),
            host_addr: "ubuntu@203.0.113.8:2200".into(),
            keepalive_secs: 15,
            conn_state: DaemonConnState::Connected,
            reconnect_count: 0,
            connected_secs: Some(5),
            rule,
            active_conns: 0,
            bytes_tx: 0,
            bytes_rx: 0,
            error: None,
        };
        let blocks = collect_tunnel_host_blocks(&[], &[snap], |_| None);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].0.user, "ubuntu");
        assert_eq!(blocks[0].0.host, "203.0.113.8");
        assert_eq!(blocks[0].0.port, 2200);
        assert_eq!(blocks[0].1.len(), 1);
    }

    #[test]
    fn real_persistent_daemon_with_two_adhoc_tunnels_is_never_empty() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("rt");
        let daemon = term_ssh::PersistentTunnelDaemon::new(rt.handle().clone());
        let mut adhoc = SshHostProfile::new("adhoc-node", "127.0.0.1", "ops");
        adhoc.id = "adhoc-e2e-1".into();
        adhoc.port = 1; // unreachable SSH port; local bind still succeeds immediately

        // Pick two free ephemeral local ports so the test never collides with local services.
        let p1 = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("free port 1")
            .local_addr()
            .unwrap()
            .port();
        let p2 = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("free port 2")
            .local_addr()
            .unwrap()
            .port();
        let r1 = PortForwardRule::new_local("mysql-prod", p1, "127.0.0.1", 3306);
        let r2 = PortForwardRule::new_local("redis-prod", p2, "127.0.0.1", 6379);
        let store = term_ssh::SshHostStore::load(
            std::env::temp_dir().join("tact_empty_tunnel_e2e_hosts.toml"),
            None,
        );

        rt.block_on(async {
            daemon
                .start_rule(adhoc.clone(), r1.clone(), None, false, None, store.clone())
                .await
                .expect("start r1");
            daemon
                .start_rule(adhoc.clone(), r2.clone(), None, false, None, store.clone())
                .await
                .expect("start r2");

            assert_eq!(daemon.active_rule_count(), 2);
            assert_eq!(daemon.active_host_count(), 1);
            let snaps = daemon.snapshots();
            assert_eq!(snaps.len(), 2);

            // Empty host_store (the exact failure case from the user's screenshot!)
            let blocks = collect_tunnel_host_blocks(&[], &snaps, |hid| daemon.host_profile(hid));
            assert_eq!(blocks.len(), 1);
            assert_eq!(blocks[0].0.id, "adhoc-e2e-1");
            assert_eq!(blocks[0].0.name, "adhoc-node");
            assert_eq!(blocks[0].1.len(), 2);

            daemon.stop_host("adhoc-e2e-1").await;
            assert_eq!(daemon.active_rule_count(), 0);
        });
    }
}
