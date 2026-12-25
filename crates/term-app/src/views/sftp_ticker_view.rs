use std::sync::Arc;

use gpui::{Context, IntoElement, MouseButton, Render, WeakEntity, Window, div, prelude::*, px};
use term_ssh::{SftpClient, format_human_size};

use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

/// Independent GPUI child `Entity` rendering the live SFTP transfer summary strip.
///
/// Refreshed directly on 500ms `SftpRefreshTick` when transfers are in-flight so high-speed
/// uploads/downloads update speed, progress bar, and ETA locally without triggering a full
/// `WorkspaceView` window re-render.
pub struct SftpTransferTickerView {
    parent: WeakEntity<WorkspaceView>,
    pub theme: Theme,
    pub sftp: Option<Arc<SftpClient>>,
}

impl SftpTransferTickerView {
    pub fn new(parent: WeakEntity<WorkspaceView>, theme: Theme) -> Self {
        Self {
            parent,
            theme,
            sftp: None,
        }
    }

    pub fn sync_from_workspace(&mut self, theme: Theme, sftp: Option<Arc<SftpClient>>) {
        self.theme = theme;
        self.sftp = sftp;
    }

    pub fn tick(&mut self, cx: &mut Context<Self>) {
        if self.sftp.is_some() {
            cx.notify();
        }
    }
}

impl Render for SftpTransferTickerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(sftp) = self.sftp.as_ref() else {
            return div().into_any_element();
        };
        let mut going = sftp.transfers_snapshot();
        going.retain(|task| !task.status.is_finished());
        if going.is_empty() {
            return div().into_any_element();
        }
        let theme = self.theme;
        let speed: f64 = going.iter().map(|task| task.speed_bps).sum();
        let done = going.iter().map(|task| task.progress_ratio()).sum::<f32>() / going.len() as f32;
        let mut summary = format!("正在传输 {} 项，{}%", going.len(), (done * 100.0).round());
        if speed >= 1.0 {
            summary += &format!("，{}/s", format_human_size(speed as u64));
        }
        let parent_click = self.parent.clone();

        div()
            .id("sftp-goto-queue-bar")
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .cursor_pointer()
            .border_t_1()
            .border_color(theme.border_subtle)
            .hover(move |s| s.bg(theme.hover_bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, _, cx| {
                    let _ = parent_click.update(cx, |this, cx| {
                        if let Some(t) = this.active_tab_mut() {
                            t.sftp_tab = crate::tab::SftpDrawerTab::Transfers;
                        }
                        cx.notify();
                    });
                }),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_secondary)
                    .child(summary),
            )
            .child(ui::progress_bar(theme, done))
            .into_any_element()
    }
}
