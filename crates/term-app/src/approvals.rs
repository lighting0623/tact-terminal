//! What Claude has to ask for before it does something in a window. The question stands in that
//! window, above its input, as long as the window is in sight or listed. Otherwise it is a dialog.

use std::time::Instant;

use gpui::{Context, FontWeight, IntoElement, div, prelude::*, px};
use term_core::CommandRisk;
use term_mcp::McpApprovalRequest;
use uuid::Uuid;

use crate::icons::{Icons, icon};
use crate::modals::{ActiveModal, ConsentGate, WorkspacePage};
use crate::render_blocks::short_path;
use crate::ui;
use crate::workspace::WorkspaceView;

impl WorkspaceView {
    /// What Claude wants to do in a session, and waits for an answer to.
    pub(crate) fn question_for(&self, session_id: Uuid) -> Option<&McpApprovalRequest> {
        let asked = self.pending_mcp_approvals.iter().map(|(asked, _)| asked);
        let mut of_session = asked.filter(|asked| asked.session_id == Some(session_id));
        of_session.next().filter(|_| self.is_in_sight(session_id))
    }

    /// Whether the window of a session is in front, or in the list next to the one that is.
    fn is_in_sight(&self, session_id: Uuid) -> bool {
        if self.page == WorkspacePage::SpacesOverview {
            return false;
        }
        let space = self.active_space_id();
        let mut tabs = self.tabs.iter().enumerate();
        let found = tabs.find(|(_, tab)| tab.pane_by_session_id(session_id).is_some());
        found.is_some_and(|(idx, tab)| {
            let in_front = self.page == WorkspacePage::Terminal && idx == self.active_tab;
            tab.space_id == space && (in_front || self.windows_at_side())
        })
    }

    fn is_asked_in_place(&self, asked: &McpApprovalRequest) -> bool {
        asked.session_id.is_some_and(|id| self.is_in_sight(id))
    }

    /// The first question that needs a dialog, if there is one.
    pub(crate) fn next_for_dialog(&self) -> Option<usize> {
        let mut asked = self.pending_mcp_approvals.iter();
        asked.position(|(asked, _)| !self.is_asked_in_place(asked))
    }

    /// The questions that are not to be seen in the windows that they are about.
    pub(crate) fn pending_approval_count(&self) -> usize {
        let asked = self.pending_mcp_approvals.iter();
        let hidden = asked.filter(|(asked, _)| !self.is_asked_in_place(asked));
        hidden.count() + usize::from(matches!(self.modal, ActiveModal::McpApproval(_)))
    }

    /// Notes which questions stand in the window in front, and since when. A click that comes right
    /// after one of them has turned up was meant for something else.
    pub(crate) fn note_questions_shown(&self) {
        let tab = self.active_tab();
        let tab = tab.filter(|_| self.page == WorkspacePage::Terminal);
        let panes = tab.map_or(&[][..], |tab| &tab.panes);
        let now = panes.iter().filter_map(|pane| self.question_for(pane.id));
        let now = now.map(|asked| asked.id).collect::<Vec<_>>();
        let mut shown = self.questions_shown.borrow_mut();
        shown.retain(|(id, _)| now.contains(id));
        for id in now {
            if !shown.iter().any(|(known, _)| *known == id) {
                shown.push((id, ConsentGate::uninvited()));
            }
        }
    }

    fn answer_question(&mut self, id: Uuid, approved: bool, cx: &mut Context<Self>) {
        let mut asked = self.pending_mcp_approvals.iter();
        let Some(at) = asked.position(|(asked, _)| asked.id == id) else {
            return;
        };
        if let Some((_, reply)) = self.pending_mcp_approvals.remove(at) {
            let _ = reply.send(approved);
        }
        cx.notify();
    }

    fn approve_question(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let is_meant = {
            let shown = self.questions_shown.borrow();
            let gate = shown.iter().find(|(known, _)| *known == id);
            gate.is_some_and(|(_, gate)| gate.accepts_click(Instant::now()))
        };
        if is_meant {
            self.answer_question(id, true, cx);
        }
    }

    /// The question about a session, as it stands above its input.
    pub(crate) fn render_question(
        &self,
        session_id: Uuid,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let asked = self.question_for(session_id)?;
        let theme = self.theme;
        let id = asked.id;
        let is_grave = asked.assessment.risk == CommandRisk::HighRisk;
        let color = match is_grave {
            true => theme.accent_red,
            false => theme.accent_yellow,
        };
        let session = &self.pane_by_session_id(session_id)?.session;
        let host = session.is_ssh().then_some(asked.target_host.as_str());
        let home = session.completion_env().home_dir();
        let folder = asked.cwd.as_ref().map(|cwd| short_path(cwd, &home));
        let more = self.pending_mcp_approvals.iter();
        let more = more.filter(|(asked, _)| asked.session_id == Some(session_id));
        let more = more.count().saturating_sub(1);

        let text = div()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .text_size(px(12.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_command)
                            .child(format!("{} {}", asked.client_name, wish(&asked.tool, host))),
                    )
                    .when(asked.is_production, |el| {
                        el.child(ui::production_tag(theme))
                    })
                    .when(more > 0, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child(format!("后面还有 {more} 个")),
                        )
                    }),
            )
            .child(
                div()
                    .id("question-command")
                    .my(px(5.0))
                    // All of it can be read before it is approved, however long it is.
                    .max_h(px(168.0))
                    .overflow_y_scroll()
                    .font_family(self.settings.font_family.clone())
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_command)
                    .child(asked.command_or_detail.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(10.0))
                    .text_size(px(11.5))
                    .text_color(theme.text_muted)
                    .children(folder.map(|folder| div().child(format!("目录 {folder}"))))
                    .child(
                        div()
                            .when(is_grave, |el| el.text_color(color))
                            .child(asked.assessment.reason.clone()),
                    ),
            );
        let answers = div()
            .flex()
            .flex_shrink_0()
            .gap(px(10.0))
            .child(ui::red_btn(
                theme,
                "question-deny",
                Icons::CLOSE,
                "拒绝",
                cx.listener(move |this, _, _, cx| this.answer_question(id, false, cx)),
            ))
            .child(ui::primary_btn(
                theme,
                "question-approve",
                "批准这一次",
                cx.listener(move |this, _, _, cx| this.approve_question(id, cx)),
            ));
        Some(
            div()
                .flex_shrink_0()
                .w_full()
                .px(px(16.0))
                .py(px(12.0))
                .bg(theme.app_bg)
                .child(
                    div()
                        .occlude()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_end()
                        .gap_x(px(16.0))
                        .gap_y(px(10.0))
                        .px(px(16.0))
                        .py(px(12.0))
                        .rounded(px(9.0))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(color)
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w(px(220.0))
                                .items_center()
                                .gap(px(14.0))
                                .child(icon(Icons::SHIELD, px(18.0), color))
                                .child(text),
                        )
                        .child(answers),
                ),
        )
    }
}

/// What a tool does, to follow the name of who wants to use it. The host is left out for this Mac.
fn wish(tool: &str, host: Option<&str>) -> String {
    match (tool, host) {
        ("run_command", Some(host)) => format!("想在 {host} 上运行"),
        ("run_command", None) => "想在本机运行".to_string(),
        ("sftp_download", Some(host)) => format!("想从 {host} 下载到本机"),
        (_, Some(host)) => format!("想改 {host} 上的文件"),
        (_, None) => "想改本机的文件".to_string(),
    }
}

/// The same in one line, together with what it is about.
pub(crate) fn wish_in_short(asked: &McpApprovalRequest) -> String {
    let what = asked.command_or_detail.lines().next().unwrap_or_default();
    match asked.tool.as_str() {
        "run_command" => format!("{} 想运行 {what}", asked.client_name),
        // These begin with what is done.
        _ => format!("{} 想{what}", asked.client_name),
    }
}

#[cfg(test)]
mod tests {
    use term_core::CommandAssessment;

    use super::*;

    #[test]
    fn a_wish_says_what_is_done_and_where() {
        assert_eq!(wish("run_command", Some("db-1")), "想在 db-1 上运行");
        assert_eq!(wish("run_command", None), "想在本机运行");
        assert_eq!(wish("sftp_upload", Some("db-1")), "想改 db-1 上的文件");
        assert_eq!(wish("sftp_download", Some("db-1")), "想从 db-1 下载到本机");
    }

    #[test]
    fn a_wish_fits_into_one_line() {
        let asked = |tool: &str, what: &str| McpApprovalRequest {
            id: Uuid::new_v4(),
            session_id: None,
            client_name: "Claude".into(),
            tool: tool.into(),
            target_host: "db-1".into(),
            host_group: "测试环境".into(),
            is_production: false,
            command_or_detail: what.into(),
            cwd: None,
            assessment: CommandAssessment {
                risk: CommandRisk::StandardWrite,
                reason: String::new(),
                matched_rule: None,
            },
        };
        let long = asked("run_command", "systemctl restart web\nsleep 1");
        assert_eq!(wish_in_short(&long), "Claude 想运行 systemctl restart web");
        let file = asked("sftp_write_file", "写入 /etc/hosts（12 字节）");
        assert_eq!(wish_in_short(&file), "Claude 想写入 /etc/hosts（12 字节）");
    }
}
