use std::sync::Arc;

use gpui::{
    Context, Div, FontWeight, Hsla, IntoElement, KeyDownEvent, MouseButton, Stateful, div,
    prelude::*, px,
};
use term_core::{CommandRisk, classify_command};
use term_ssh::{
    FleetHostResult, FleetHostStatus, FleetLimits, HostProtocol, SshHostProfile, SshHostStore,
    group_fleet_outputs, group_matches_tree, run_fleet_command,
};
use tokio::sync::mpsc;

use crate::icons::{Icons, icon};
use crate::modals::{ActiveModal, ContainersModalState, PageTabKind, WorkspacePage};

use crate::host_list::group_dot;
use crate::text_field::Field;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::{UiEvent, WorkspaceView};

impl WorkspaceView {
    // -------------------------------------------------------------------------
    // Docker & Kubernetes Quick Exec Modal (On-Demand Probe)
    // -------------------------------------------------------------------------

    pub fn open_containers_modal(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let session = Arc::clone(&tab.session);
        let session_id = tab.id;
        let host_label = tab.session.title_label();

        self.ime_marked_text = None;
        self.tools_menu_open = false;
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.modal = ActiveModal::Containers(Box::new(ContainersModalState {
            session_id,
            host_label,
            query: String::new(),
            loading: true,
            snapshot: term_session::ContainerSnapshot::default(),
        }));
        cx.notify();

        let ui_tx = self.ui_tx.clone();
        self.rt.spawn(async move {
            let snapshot = session.probe_containers().await;
            let _ = ui_tx.send(UiEvent::ContainersLoaded {
                session_id,
                snapshot,
            });
        });
    }

    pub fn run_container_command(&mut self, cmd: String, cx: &mut Context<Self>) {
        if self.run_here(&cmd, cx) {
            self.modal = ActiveModal::None;
            self.ime_marked_text = None;
            self.page = WorkspacePage::Terminal;
        }
        cx.notify();
    }

    pub fn render_containers_modal(
        &self,
        st: &ContainersModalState,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let q = st.query.trim().to_lowercase();
        let is_hit = |texts: [&str; 3]| texts.iter().any(|text| text.to_lowercase().contains(&q));
        let snapshot = &st.snapshot;
        let docker = snapshot
            .docker
            .iter()
            .filter(|c| is_hit([&c.name, &c.image, &c.id]))
            .enumerate()
            .map(|(i, c)| {
                let into = format!(
                    "docker exec -it {} sh -c 'command -v bash >/dev/null 2>&1 && exec bash || exec sh'",
                    c.id
                );
                let logs = format!("docker logs -f --tail 200 {}", c.id);
                let id = c.id.clone();
                self.render_container_row(("docker", i), &c.name, &c.image, &c.status, into, logs, cx)
                    .child(ui::icon_btn(
                        theme,
                        format!("docker-cp-{i}"),
                        Icons::COPY,
                        format!("复制容器 ID（{}）", c.id),
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.copy_text(id.clone(), "已复制容器 ID", cx);
                        }),
                    ))
            })
            .collect::<Vec<_>>();
        let pods = snapshot
            .k8s
            .iter()
            .filter(|p| is_hit([&p.name, &p.namespace, ""]))
            .enumerate()
            .map(|(i, p)| {
                let into = format!(
                    "kubectl exec -it -n {} {} -- sh -c 'command -v bash >/dev/null 2>&1 && exec bash || exec sh'",
                    p.namespace, p.name
                );
                let logs = format!("kubectl logs -f --tail=200 -n {} {}", p.namespace, p.name);
                let about = format!("{} · 就绪 {}", p.namespace, p.ready);
                self.render_container_row(("pod", i), &p.name, &about, &p.status, into, logs, cx)
            })
            .collect::<Vec<_>>();
        let part = |title: &'static str, missing: Option<&'static str>, rows: Vec<Div>| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_secondary)
                        .child(format!("{title} ({})", rows.len())),
                )
                .children(missing.map(|text| {
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.text_muted)
                        .child(text)
                }))
                .children(rows)
        };
        let docker_missing = match () {
            _ if !docker.is_empty() => None,
            _ if !snapshot.docker.is_empty() => Some("没有匹配的容器"),
            _ if snapshot.docker_available => Some("当前没有运行中的 Docker 容器"),
            _ => Some("未检测到 docker 命令"),
        };
        let pods_missing = match () {
            _ if !pods.is_empty() => None,
            _ if !snapshot.k8s.is_empty() => Some("没有匹配的 Pod"),
            _ if snapshot.k8s_available => Some("未发现运行中的 Pod（或当前无集群上下文）"),
            _ => Some("未检测到 kubectl 命令"),
        };

        ui::modal_sheet(theme, 660.0)
            .max_h(self.modal_max_h(580.0))
            .child(
                ui::modal_title(
                    theme,
                    Icons::BOX,
                    format!("Docker / K8s 容器直达 · {}", st.host_label),
                )
                .flex_shrink_0()
                .child(ui::secondary_icon_btn(
                    theme,
                    "containers-refresh",
                    Icons::REFRESH,
                    "刷新",
                    cx.listener(|this, _, _, cx| this.open_containers_modal(cx)),
                ))
                .child(self.close_btn("关闭", cx)),
            )
            .child(
                ui::input_box(theme, true)
                    .flex_shrink_0()
                    .child(icon(Icons::SEARCH, px(12.0), theme.text_muted))
                    .child(self.render_field(
                        Field::ContainerQuery,
                        &st.query,
                        "筛选容器名、镜像、Namespace 或 Pod…",
                        14.0,
                        cx,
                    )),
            )
            .child(
                div()
                    .id("containers-scroll")
                    .flex_1()
                    .min_h(px(260.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .map(|el| match st.loading {
                        true => el.child(ui::empty_state(
                            theme,
                            "正在探测当前主机的 Docker 容器与 Kubernetes Pods…",
                            "",
                        )),
                        false => el
                            .child(part("Docker 容器", docker_missing, docker))
                            .child(part("Kubernetes Pods", pods_missing, pods)),
                    }),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_container_row(
        &self,
        (kind, i): (&'static str, usize),
        name: &str,
        about: &str,
        status: &str,
        into: String,
        logs: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .px_3()
            .py(px(7.0))
            .rounded(ui::CONTROL_RADIUS)
            .bg(theme.app_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_family(self.settings.font_family.clone())
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(name.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child(div().min_w_0().truncate().child(about.to_string()))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(container_status_color(theme, status))
                                    .child(status.to_string()),
                            ),
                    ),
            )
            .child(
                ui::primary_btn(
                    theme,
                    format!("{kind}-exec-{i}"),
                    "进入 Shell",
                    cx.listener(move |this, _, _, cx| this.run_container_command(into.clone(), cx)),
                )
                .h(ui::SMALL_H)
                .px_2()
                .rounded(px(5.0))
                .text_size(px(11.0)),
            )
            .child(ui::row_action(
                theme,
                format!("{kind}-logs-{i}"),
                "日志",
                cx.listener(move |this, _, _, cx| this.run_container_command(logs.clone(), cx)),
            ))
    }

    // -------------------------------------------------------------------------
    // Fleet Run (Multi-Host Group Parallel Execution & Output Diff Clustering)
    // -------------------------------------------------------------------------

    /// Open the batch page, or go back to it.
    pub fn open_fleet_run_page(&mut self, cx: &mut Context<Self>) {
        let was_open = self
            .open_page_tabs
            .iter()
            .any(|t| t.kind == PageTabKind::FleetRun);
        self.fleet.page_shown(was_open);
        self.open_page_tab(PageTabKind::FleetRun, cx);
    }

    pub fn trigger_fleet_run(&mut self, force_prod: bool, cx: &mut Context<Self>) {
        if self.fleet.running {
            self.show_toast("这一轮还没执行完，结束后才能再次执行", cx);
            return;
        }
        let cmd = self.fleet.command.trim().to_string();
        if cmd.is_empty() {
            self.fleet.notice = Some(("先输入要执行的命令".into(), true));
            cx.notify();
            return;
        }
        let store_guard = self.host_store.read();
        let all_hosts = store_guard.all_hosts();
        let targets: Vec<(SshHostProfile, bool)> = all_hosts
            .into_iter()
            .filter(|h| {
                self.fleet.selected_host_ids.contains(&h.id) && h.protocol == HostProtocol::Ssh
            })
            .map(|h| {
                let prod = store_guard.is_host_production(&h);
                (h, prod)
            })
            .collect();
        drop(store_guard);

        if targets.is_empty() {
            self.fleet.notice = Some(("先勾选要执行的主机".into(), true));
            cx.notify();
            return;
        }

        // Production safety guard for write/high-risk commands on production targets
        let prod_count = targets.iter().filter(|(_, p)| *p).count();
        if !force_prod && prod_count > 0 && self.settings.prod_safety_guard {
            let assessment = classify_command(&cmd);
            if matches!(
                assessment.risk,
                CommandRisk::StandardWrite | CommandRisk::HighRisk
            ) {
                self.fleet.pending_prod_warning = Some(format!(
                    "其中 {} 台是生产主机，而这条命令会改动它们：{}",
                    prod_count, assessment.reason
                ));
                cx.notify();
                return;
            }
        }

        let rows = targets
            .iter()
            .map(|(h, prod)| FleetHostResult::pending(h, *prod))
            .collect();
        let Some(run_id) = self.fleet.begin(rows) else {
            return;
        };

        let concurrency = self.fleet.concurrency;
        let agent_socket = self.effective_agent_socket_opt();
        let ui_tx = self.ui_tx.clone();
        let store_snapshot = SshHostStore::load_default();

        self.rt.spawn(async move {
            let (tx, mut rx) = mpsc::unbounded_channel::<FleetHostResult>();
            let ui_tx_fwd = ui_tx.clone();
            let fwd = tokio::spawn(async move {
                while let Some(res) = rx.recv().await {
                    if ui_tx_fwd
                        .send(UiEvent::FleetHostUpdate {
                            run_id,
                            result: res,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            // In a task of its own, so that the run is over afterwards whatever happens in there.
            let run = tokio::spawn(run_fleet_command(
                targets,
                store_snapshot,
                cmd,
                concurrency,
                FleetLimits::default(),
                agent_socket,
                tx,
            ));
            let _ = run.await;
            let _ = fwd.await;
            let _ = ui_tx.send(UiEvent::FleetRunFinished { run_id });
        });
        cx.notify();
    }

    pub fn export_fleet_results_markdown(&mut self, cx: &mut Context<Self>) {
        if self.fleet.results.is_empty() {
            return;
        }
        let mut md = format!("# 运维巡检报告\n\n- 命令：`{}`\n\n", self.fleet.command);
        for r in &self.fleet.results {
            let status = match r.status {
                FleetHostStatus::Success => "成功",
                FleetHostStatus::Failed => "失败",
                FleetHostStatus::Running => "运行中",
                FleetHostStatus::Pending => "等待",
            };
            md.push_str(&format!(
                "## {} ({}) — {} · {}ms\n\n```text\n{}\n```\n\n",
                r.host_name,
                r.address,
                status,
                r.duration_ms,
                r.combined_preview()
            ));
        }
        let dir = dirs::download_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
        let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let path = dir.join(format!("fleet_report_{ts}.md"));
        match std::fs::write(&path, md) {
            Ok(()) => {
                self.fleet.notice = Some((format!("已导出到 {}", path.display()), false));
            }
            Err(e) => {
                self.fleet.notice = Some((format!("导出失败：{e}"), true));
            }
        }
        cx.notify();
    }

    pub fn handle_fleet_page_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        if ev.keystroke.key == "enter" {
            cx.stop_propagation();
            // A key held down repeats, and must not start one run after the other.
            if !ev.is_held {
                self.trigger_fleet_run(false, cx);
            }
        }
    }

    pub fn render_fleet_run_page(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(self.theme.app_bg)
            .child(self.render_fleet_hosts(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(self.render_fleet_command(cx))
                    .child(self.render_fleet_results(cx)),
            )
    }

    /// What is to be run, and on how many hosts.
    fn render_fleet_command(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        const PRESETS: [(&str, &str); 5] = [
            ("负载", "uptime"),
            ("磁盘", "df -h /"),
            ("内存", "free -h"),
            (
                "容器",
                "docker ps --format 'table {{.Names}}\\t{{.Status}}'",
            ),
            ("异常服务", "systemctl --failed --no-pager"),
        ];
        let theme = self.theme;
        let fleet = &self.fleet;
        let count = fleet.selected_host_ids.len();
        let presets = PRESETS.into_iter().enumerate().map(|(i, (label, cmd))| {
            ui::suggestion(
                theme,
                ("fleet-preset", i),
                label,
                fleet.command == cmd,
                cx.listener(move |this, _, _, cx| {
                    this.fleet.command = cmd.to_string();
                    this.fleet.pending_prod_warning = None;
                    cx.notify();
                }),
            )
        });
        let presets = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child("常用巡检："),
            )
            .children(presets);
        let warning = fleet.pending_prod_warning.clone().map(|warning| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(8.0))
                .bg(theme.err_chip_bg)
                .border_1()
                .border_color(theme.accent_red.opacity(0.5))
                .text_size(px(12.0))
                .text_color(theme.accent_red)
                .child(icon(Icons::SHIELD, px(14.0), theme.accent_red))
                .child(div().flex_1().min_w_0().child(warning))
                .child(ui::secondary_btn(
                    theme,
                    "fleet-prod-cancel",
                    "取消",
                    cx.listener(|this, _, _, cx| {
                        this.fleet.pending_prod_warning = None;
                        cx.notify();
                    }),
                ))
                .child(ui::danger_btn(
                    theme,
                    "fleet-force-prod",
                    "确认生产执行",
                    cx.listener(|this, _, _, cx| this.trigger_fleet_run(true, cx)),
                ))
        });
        let notice = fleet.notice.clone().map(|(msg, is_err)| {
            let (bg, color) = match is_err {
                true => (theme.err_chip_bg, theme.accent_red),
                false => (theme.chosen_bg, theme.chosen_text),
            };
            div()
                .px_3()
                .py_2()
                .rounded(ui::CONTROL_RADIUS)
                .bg(bg)
                .text_size(px(12.0))
                .text_color(color)
                .child(msg)
        });
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px_5()
            .pt_5()
            .pb(px(14.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        ui::input_box(theme, true)
                            .flex_1()
                            .h(px(40.0))
                            .px(px(14.0))
                            .rounded(px(9.0))
                            .bg(theme.card_bg)
                            .font_family(self.settings.font_family.clone())
                            .text_size(px(13.0))
                            .child(icon(Icons::TERMINAL, px(14.0), theme.accent_blue))
                            .child(self.render_field(
                                Field::FleetCommand,
                                &fleet.command,
                                "输入要在勾选的主机上执行的命令…",
                                16.0,
                                cx,
                            )),
                    )
                    // It looks inactive without hosts and during a run, but still says why.
                    .child(
                        ui::primary_icon_btn(
                            theme,
                            "fleet-run-btn",
                            Icons::PLAY,
                            match (fleet.running, count) {
                                (true, _) => "执行中…".to_string(),
                                (false, 0) => "并发执行".to_string(),
                                (false, n) => format!("在 {n} 台上并发执行"),
                            },
                            cx.listener(|this, _, _, cx| this.trigger_fleet_run(false, cx)),
                        )
                        .h(px(40.0))
                        .when(count == 0 || fleet.running, |el| el.opacity(0.5)),
                    ),
            )
            .child(presets)
            .children(warning)
            .children(notice)
    }

    /// The SSH hosts by group, to tick.
    fn render_fleet_hosts(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let ticked = &self.fleet.selected_host_ids;
        let (groups, hosts) = {
            let store = self.host_store.read();
            let mut hosts = store.all_hosts();
            hosts.retain(|h| h.protocol == HostProtocol::Ssh);
            (store.tree_groups(), hosts)
        };
        let all_ids: Vec<String> = hosts.iter().map(|h| h.id.clone()).collect();
        let is_all = !all_ids.is_empty() && all_ids.iter().all(|id| ticked.contains(id));
        let has_hosts = !hosts.is_empty();

        let mut rows = Vec::new();
        for (i, group) in groups.into_iter().enumerate() {
            let ids: Vec<String> = hosts
                .iter()
                .filter(|h| group_matches_tree(&h.group, &group.name))
                .map(|h| h.id.clone())
                .collect();
            // A group without a single SSH host has nothing to tick.
            if ids.is_empty() {
                continue;
            }
            let indent = group.depth() as f32 * 14.0;
            let count = ids.len();
            let is_ticked = ids.iter().all(|id| ticked.contains(id));
            rows.push(
                fleet_tick_row(theme, ("fleet-group", i), is_ticked, indent)
                    .mt(px(6.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.fleet.toggle_hosts(&ids);
                            cx.notify();
                        }),
                    )
                    .child(group_dot(&group))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(group.leaf_name().to_string()),
                    )
                    .when(group.is_production, |el| {
                        el.child(ui::production_tag(theme))
                    })
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.text_muted)
                            .child(count.to_string()),
                    ),
            );
            for host in hosts.iter().filter(|h| h.group == group.name) {
                let id = host.id.clone();
                let is_ticked = ticked.contains(&id);
                rows.push(
                    div()
                        .id(("fleet-host", rows.len()))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(10.0))
                        .ml(px(indent))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(match is_ticked {
                            true => theme.accent_warp,
                            false => theme.border_subtle,
                        })
                        .hover(move |s| s.border_color(theme.accent_warp))
                        .child(ui::checkbox(theme, is_ticked))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.fleet.toggle_hosts(std::slice::from_ref(&id));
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
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.text_command)
                                        .child(host.name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(self.settings.font_family.clone())
                                        .text_size(px(10.5))
                                        .text_color(theme.text_muted)
                                        .child(host.display_address()),
                                ),
                        ),
                );
            }
        }

        div()
            .id("fleet-host-list")
            .w(self.page_rail_w(264.0))
            .flex_shrink_0()
            .h_full()
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border_subtle)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .p_3()
            .map(|el| match has_hosts {
                true => el.child(
                    fleet_tick_row(theme, ("fleet-all", 0), is_all, 0.0)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.fleet.toggle_hosts(&all_ids);
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_command)
                                .child("全部主机"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(format!("已选 {} 台", ticked.len())),
                        ),
                ),
                false => el.child(ui::empty_state(theme, "还没有 SSH 主机", "")),
            })
            .children(rows)
    }

    fn render_fleet_results(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let fleet = &self.fleet;
        let results = &fleet.results;
        let count = |status: FleetHostStatus| results.iter().filter(|r| r.status == status).count();
        let failed = count(FleetHostStatus::Failed);
        let done = failed + count(FleetHostStatus::Success);

        // What differs from the rest is what one is after, so every output can be looked at alone.
        let outputs = group_fleet_outputs(results);
        let filters = (outputs.len() > 1).then(|| {
            let choice = |i: usize, label: String, hash: Option<u64>| {
                ui::suggestion(
                    theme,
                    ("fleet-output", i),
                    label,
                    fleet.filter_hash == hash,
                    cx.listener(move |this, _, _, cx| {
                        this.fleet.filter_hash = hash;
                        cx.notify();
                    }),
                )
            };
            let of_hosts = outputs.iter().enumerate().map(|(i, (hash, names))| {
                let label = match names.as_slice() {
                    [only] => only.clone(),
                    [first, ..] => format!("{first} 等 {} 台", names.len()),
                    [] => String::new(),
                };
                choice(i + 1, label, Some(*hash))
            });
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(choice(0, "全部".into(), None))
                .child("输出相同的：")
                .children(of_hosts)
        });
        let summary = (!results.is_empty()).then(|| {
            let total = results.len();
            let state = match (fleet.running, outputs.len()) {
                (true, _) => format!("完成 {done} / {total}"),
                (false, 1) if total > 1 => format!("{total} 台的输出都一样"),
                (false, _) => format!("共 {total} 台"),
            };
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap_2()
                .px_5()
                .pb_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .child(state)
                        .when(failed > 0, |el| {
                            el.child(
                                div()
                                    .text_color(theme.accent_red)
                                    .child(format!("{failed} 台失败")),
                            )
                        })
                        .child(div().flex_1())
                        .child(ui::row_action(
                            theme,
                            "fleet-export-md",
                            "导出报告",
                            cx.listener(|this, _, _, cx| this.export_fleet_results_markdown(cx)),
                        )),
                )
                .children(filters)
        });
        let rows = results
            .iter()
            .filter(|r| fleet.filter_hash.is_none_or(|hash| r.output_hash == hash))
            .enumerate()
            .map(|(i, r)| self.render_fleet_result(i, r, cx).into_any_element())
            .collect::<Vec<_>>();

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .children(summary)
            .child(
                div()
                    .id("fleet-results-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .px_5()
                    .pb_5()
                    .when(rows.is_empty(), |el| {
                        el.child(ui::empty_state(
                            theme,
                            "勾选左侧主机并输入巡检命令，按 Enter 或点击「并发执行」开始",
                            "",
                        ))
                    })
                    .children(rows),
            )
    }

    fn render_fleet_result(
        &self,
        i: usize,
        result: &FleetHostResult,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let hover = gpui::SharedString::from(format!("fleet-result-{i}"));
        let host_id = result.host_id.clone();
        let (state, color) = match (&result.status, result.exit_code) {
            (FleetHostStatus::Pending, _) => ("等待中".to_string(), theme.text_muted),
            (FleetHostStatus::Running, _) => ("执行中…".to_string(), theme.accent_blue),
            (FleetHostStatus::Success, _) => ("成功".to_string(), theme.accent_green),
            (FleetHostStatus::Failed, Some(code)) if result.error.is_none() => {
                (format!("退出码 {code}"), theme.accent_red)
            }
            (FleetHostStatus::Failed, _) => ("失败".to_string(), theme.accent_red),
        };
        let is_over = matches!(
            result.status,
            FleetHostStatus::Success | FleetHostStatus::Failed
        );
        let has_failed = result.status == FleetHostStatus::Failed;
        div()
            .group(hover.clone())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(9.0))
            .bg(theme.card_bg)
            .border_1()
            .border_color(match has_failed {
                true => theme.accent_red,
                false => theme.border_subtle,
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_command)
                            .child(result.host_name.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(self.settings.font_family.clone())
                            .text_size(px(10.5))
                            .child(result.address.clone()),
                    )
                    .child(ui::tag(state, color.opacity(0.13), color).text_size(px(11.0)))
                    .child(div().flex_1())
                    .child(
                        ui::row_action(
                            theme,
                            format!("fleet-open-ssh-{i}"),
                            "打开 SSH",
                            cx.listener(move |this, _, _, cx| {
                                let hosts = this.host_store.read().all_hosts();
                                if let Some(host) = hosts.into_iter().find(|h| h.id == host_id) {
                                    this.start_ssh_connect(host, None, cx);
                                }
                            }),
                        )
                        .opacity(0.0)
                        .group_hover(hover, |s| s.opacity(1.0)),
                    )
                    .when(result.duration_ms > 0, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .child(ui::duration_label(result.duration_ms)),
                        )
                    }),
            )
            .when(is_over, |el| {
                el.child(
                    div()
                        .font_family(self.settings.font_family.clone())
                        .text_size(px(12.0))
                        .text_color(theme.text_primary)
                        .child(result.combined_preview()),
                )
            })
    }
}

/// A row with a checkbox in the list of hosts.
fn fleet_tick_row(
    theme: Theme,
    id: (&'static str, usize),
    is_ticked: bool,
    indent: f32,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .min_w_0()
        .h(px(26.0))
        .pl(px(6.0 + indent))
        .pr_2()
        .rounded(ui::CONTROL_RADIUS)
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(theme.text_primary)
        .hover(move |s| s.bg(theme.hover_bg))
        .child(ui::checkbox(theme, is_ticked))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContainerHealth {
    Healthy,
    Pending,
    Stopped,
    Failing,
}

/// Classify a Docker status line (`Up 6 days (healthy)`, `Exited (137) 2 hours ago`) or a Kubernetes
/// pod phase (`Running`, `CrashLoopBackOff`).
fn container_health(status: &str) -> ContainerHealth {
    let s = status.trim().to_ascii_lowercase();
    let failing = [
        "unhealthy",
        "backoff",
        "error",
        "failed",
        "oomkilled",
        "evicted",
        "dead",
    ];
    if failing.iter().any(|k| s.contains(k)) {
        ContainerHealth::Failing
    } else if s.starts_with("exited") {
        if s.starts_with("exited (0)") {
            ContainerHealth::Stopped
        } else {
            ContainerHealth::Failing
        }
    } else if s.starts_with("completed") {
        ContainerHealth::Stopped
    } else if s.contains("paused") || s.contains("starting") {
        ContainerHealth::Pending
    } else if s.starts_with("up") || s.starts_with("running") {
        ContainerHealth::Healthy
    } else {
        ContainerHealth::Pending
    }
}

fn container_status_color(theme: Theme, status: &str) -> Hsla {
    match container_health(status) {
        ContainerHealth::Healthy => theme.text_muted,
        ContainerHealth::Pending => theme.accent_yellow,
        ContainerHealth::Stopped => theme.text_muted,
        ContainerHealth::Failing => theme.accent_red,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modals::FleetRunState;
    use std::collections::HashSet;

    #[test]
    fn container_health_reads_docker_and_k8s_statuses() {
        use ContainerHealth::*;
        for (status, want) in [
            ("Up 37 days", Healthy),
            ("Up 6 days (healthy)", Healthy),
            ("Up 2 minutes (unhealthy)", Failing),
            ("Up 4 seconds (health: starting)", Pending),
            ("Up 3 hours (Paused)", Pending),
            ("Exited (0) 2 hours ago", Stopped),
            ("Exited (137) 2 hours ago", Failing),
            ("Restarting (1) 5 seconds ago", Pending),
            ("Running", Healthy),
            ("Completed", Stopped),
            ("ContainerCreating", Pending),
            ("CrashLoopBackOff", Failing),
        ] {
            assert_eq!(container_health(status), want, "{status}");
        }
    }

    #[test]
    fn a_batch_run_starts_without_any_host() {
        let mut fleet = FleetRunState::default();
        fleet.page_shown(false);
        assert!(fleet.selected_host_ids.is_empty());

        // Going back to the open page keeps the ticks, opening it anew does not.
        fleet.toggle_hosts(&["prod-1".into()]);
        fleet.page_shown(true);
        assert!(fleet.selected_host_ids.contains("prod-1"));
        fleet.page_shown(false);
        assert!(fleet.selected_host_ids.is_empty());
    }

    #[test]
    fn a_confirmation_counts_only_for_the_hosts_it_was_asked_for() {
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<HashSet<_>>();
        let mut fleet = FleetRunState::default();
        // Whatever changes the ticks, a question already asked is void afterwards.
        let mut check = |toggled: &[&str], ticked: &[&str]| {
            fleet.pending_prod_warning = Some("2 台生产主机".into());
            fleet.notice = Some(("先勾选要执行的主机".into(), true));
            fleet.toggle_hosts(&toggled.iter().map(|id| id.to_string()).collect::<Vec<_>>());
            assert_eq!(fleet.selected_host_ids, ids(ticked));
            assert!(fleet.pending_prod_warning.is_none() && fleet.notice.is_none());
        };
        check(&["a"], &["a"]);
        // A group is ticked as a whole, also when some of it is ticked already.
        check(&["a", "b", "c"], &["a", "b", "c"]);
        check(&["b"], &["a", "c"]);
        check(&["b", "c"], &["a", "b", "c"]);
        check(&["b", "c"], &["a"]);
        check(&["a"], &[]);
    }

    #[test]
    fn a_run_cannot_be_started_twice() {
        let rows = |n: usize| {
            (0..n)
                .map(|_| {
                    FleetHostResult::pending(&SshHostProfile::new("web", "127.0.0.1", "me"), false)
                })
                .collect::<Vec<_>>()
        };
        let mut fleet = FleetRunState::default();
        let first = fleet.begin(rows(3)).unwrap();
        // Enter pressed again: nothing starts, and the page goes on showing the same run.
        assert_eq!(fleet.begin(rows(1)), None);
        assert_eq!((fleet.run_id, fleet.results.len()), (first, 3));
        // An earlier run that reports back late does not open the door.
        assert!(!fleet.finish(first.wrapping_sub(1)));
        assert_eq!(fleet.begin(rows(1)), None);

        assert!(fleet.finish(first));
        let second = fleet.begin(rows(1)).unwrap();
        assert_ne!(first, second);
        // Ticking hosts for the next round does not end the one that is going.
        fleet.toggle_hosts(&["a".into()]);
        fleet.page_shown(false);
        assert!(fleet.running);
    }
}
