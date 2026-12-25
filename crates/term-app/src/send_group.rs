//! Sending what is typed to several sessions at once.
//!
//! The sessions that take part form a group. Input goes to all of them as long as the active
//! session is one of them, so in any other session everything is as usual. A bar at the bottom
//! shows who is in, and how the last command went there.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Context, FontWeight, IntoElement, MouseButton, Pixels, canvas, div, px};
use term_core::ViewportMode;
use uuid::Uuid;

use crate::tab::TerminalPane;
use crate::ui;
use crate::workspace::WorkspaceView;

/// Height of the bar while everything fits into one row.
const SEND_BAR_H: f32 = 42.0;

#[derive(Default)]
pub struct SendGroup {
    members: HashSet<Uuid>,
    /// The last command that went to all of them, to tell its results from those of others.
    last_sent: Option<String>,
    /// How high the bar has turned out, with as many rows as the sessions need.
    bar_h: Rc<Cell<Option<Pixels>>>,
}

/// A session as far as it matters for who takes part.
#[derive(Clone, Copy)]
struct Candidate {
    id: Uuid,
    is_remote: bool,
    is_connected: bool,
    in_active_tab: bool,
}

/// Who takes part at first: the panes that are side by side on screen, or else all sessions of the
/// same kind as the active one. A command for five servers is rarely meant for the Mac as well.
fn first_members(all: &[Candidate], active: Uuid) -> HashSet<Uuid> {
    let is_remote = all.iter().any(|c| c.id == active && c.is_remote);
    let choose = |wanted: &dyn Fn(&Candidate) -> bool| -> HashSet<Uuid> {
        let connected = all.iter().filter(|c| c.is_connected || c.id == active);
        connected.filter(|c| wanted(c)).map(|c| c.id).collect()
    };
    let choices = [
        choose(&|c| c.in_active_tab),
        choose(&|c| c.is_remote == is_remote),
        choose(&|_| true),
    ];
    let several = choices.iter().position(|members| members.len() > 1);
    choices
        .into_iter()
        .nth(several.unwrap_or(2))
        .unwrap_or_default()
}

/// Tells sessions with the same name apart: `web`, `web 2`.
fn numbered(names: Vec<String>) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let number = |name: String| {
        let count = seen.entry(name.clone()).or_default();
        *count += 1;
        match *count {
            1 => name,
            n => format!("{name} {n}"),
        }
    };
    names.into_iter().map(number).collect()
}

/// What to say about a session in the bar.
#[derive(Clone, Copy, PartialEq)]
enum State {
    Ready,
    Running,
    /// The exit code of the command that was sent last.
    Done(i32),
    /// Something else is running there, which must not get a command as its input.
    Busy,
    /// Not logged in yet.
    Starting,
    /// It takes whole commands, while the active session is typed into key by key.
    OtherMode,
    Disconnected,
}

impl WorkspaceView {
    /// The sessions of this workspace with their names, in the order of the tabs.
    fn sendable_sessions(&self) -> Vec<(&TerminalPane, String)> {
        let space = self.active_space_id();
        let tabs = self.tabs.iter().filter(|t| t.space_id == space);
        let (panes, names): (Vec<_>, Vec<_>) = tabs
            .flat_map(|tab| {
                tab.panes.iter().map(move |pane| {
                    let name = if tab.is_split() {
                        let profile = pane.ssh_profile.as_ref().map(|p| p.name.clone());
                        profile.unwrap_or_else(|| pane.session.title_label())
                    } else {
                        tab.tab_title()
                    };
                    (pane, name)
                })
            })
            .unzip();
        panes.into_iter().zip(numbered(names)).collect()
    }

    pub fn can_send_to_several(&self) -> bool {
        let space = self.active_space_id();
        let tabs = self.tabs.iter().filter(|t| t.space_id == space);
        tabs.map(|t| t.panes.len()).sum::<usize>() > 1
    }

    /// Sessions that were closed leave the group. The last one has nobody left to share with.
    pub fn tidy_send_group(&mut self) {
        let is_open = |id: &Uuid| {
            self.tabs
                .iter()
                .any(|t| t.pane_by_session_id(*id).is_some())
        };
        let members = &mut self.send_group.members;
        let before = members.len();
        members.retain(is_open);
        if members.len() < before && members.len() < 2 {
            self.send_group = SendGroup::default();
        }
    }

    /// Whether what is typed into the active session goes to the group.
    pub fn sends_to_group(&self) -> bool {
        self.active_tab()
            .is_some_and(|t| self.send_group.members.contains(&t.id))
    }

    pub fn is_in_send_group(&self, session_id: Uuid) -> bool {
        self.send_group.members.contains(&session_id)
    }

    /// Where input of the active session goes: to itself, or to the group that it is in.
    pub fn input_targets(&self) -> Vec<Uuid> {
        if !self.sends_to_group() {
            return self.active_tab().map(|t| t.id).into_iter().collect();
        }
        self.sendable_sessions()
            .into_iter()
            .map(|(pane, _)| pane.id)
            .filter(|id| self.send_group.members.contains(id))
            .collect()
    }

    /// The names of those `sessions` that `wanted` applies to.
    pub fn names_of(
        &self,
        sessions: &[Uuid],
        wanted: impl Fn(&TerminalPane) -> bool,
    ) -> Vec<String> {
        self.sendable_sessions()
            .into_iter()
            .filter(|(pane, _)| sessions.contains(&pane.id) && wanted(pane))
            .map(|(_, name)| name)
            .collect()
    }

    /// Switches sending to several sessions on or off, or lets the active session join in.
    pub fn toggle_send_group(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.active_tab().map(|t| t.id) else {
            return;
        };
        let sessions = self.sendable_sessions();
        let exists_here = sessions
            .iter()
            .any(|(pane, _)| self.send_group.members.contains(&pane.id));
        if self.send_group.members.contains(&active) {
            self.send_group = SendGroup::default();
        } else if exists_here {
            self.send_group.members.insert(active);
        } else {
            let candidates: Vec<Candidate> = sessions
                .iter()
                .map(|(pane, _)| Candidate {
                    id: pane.id,
                    is_remote: pane.session.is_ssh(),
                    is_connected: pane.disconnected_msg.is_none(),
                    in_active_tab: self.is_session_visible(pane.id),
                })
                .collect();
            let members = first_members(&candidates, active);
            if members.len() < 2 {
                self.show_toast("再打开一个窗口，就可以同时发送命令了", cx);
                return;
            }
            self.send_group = SendGroup {
                members,
                ..Default::default()
            };
        }
        cx.notify();
    }

    fn toggle_send_member(&mut self, session_id: Uuid, cx: &mut Context<Self>) {
        let members = &mut self.send_group.members;
        if !members.remove(&session_id) {
            members.insert(session_id);
        }
        cx.notify();
    }

    fn send_to_all(&mut self, cx: &mut Context<Self>) {
        let sessions = self.sendable_sessions();
        let connected = sessions.iter().map(|(pane, _)| pane);
        let ids: Vec<Uuid> = connected
            .filter(|pane| pane.disconnected_msg.is_none())
            .map(|pane| pane.id)
            .collect();
        self.send_group.members.extend(ids);
        cx.notify();
    }

    /// Remembers what was sent, so that the bar can show how it went.
    pub fn sent_to_group(&mut self, command: &str) {
        self.send_group.last_sent = Some(command.to_string());
    }

    /// Passes keys on to the program in the active session, and to those in the rest of the group.
    ///
    /// A session at its prompt gets none of them: they would pile up there unseen, in front of the
    /// next command.
    pub fn write_raw_input(&self, bytes: &[u8]) {
        let Some(active) = self.active_tab() else {
            return;
        };
        let full_screen = active.session.viewport_mode() == ViewportMode::AltScreen;
        for id in self.input_targets() {
            let Some(pane) = self.pane_by_session_id(id) else {
                continue;
            };
            let mode = pane.session.viewport_mode();
            let takes_keys = match mode {
                ViewportMode::Blocks => pane.session.is_command_running(),
                ViewportMode::Classic => !pane.is_starting(),
                ViewportMode::AltScreen => true,
            };
            let is_alike = (mode == ViewportMode::AltScreen) == full_screen;
            if id == active.id || (takes_keys && is_alike) {
                let _ = pane.session.write_raw(bytes);
                // One wants to see where it goes.
                pane.scroll_handle.scroll_to_bottom();
            }
        }
    }

    /// The shell of the active session has no blocks, so there is no input line in front of it.
    fn types_key_by_key(&self) -> bool {
        self.active_tab().is_some_and(|tab| {
            tab.session.viewport_mode() == ViewportMode::Classic && !tab.is_starting()
        })
    }

    fn send_state(&self, pane: &TerminalPane) -> State {
        if pane.disconnected_msg.is_some() {
            return State::Disconnected;
        }
        let mode = pane.session.viewport_mode();
        if self.types_key_by_key() && mode == ViewportMode::Blocks && !pane.is_busy() {
            return State::OtherMode;
        }
        let last_sent = self.send_group.last_sent.as_deref();
        let last = pane.session.last_command();
        let last = last.filter(|last| Some(last.command.as_str()) == last_sent);
        match last.map(|last| last.status.exit_code()) {
            Some(None) => State::Running,
            Some(Some(exit_code)) => State::Done(exit_code),
            None if pane.is_busy() => State::Busy,
            None if pane.is_starting() => State::Starting,
            None => State::Ready,
        }
    }

    /// The room that the bar takes away from the terminal above it.
    pub fn send_bar_h(&self) -> f32 {
        match self.sends_to_group() {
            true => self.send_group.bar_h.get().map_or(SEND_BAR_H, f32::from),
            false => 0.0,
        }
    }

    /// The bar with the sessions that take part. Each can be clicked to leave it out.
    pub fn render_send_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = self.theme;
        let sessions = self.sendable_sessions();
        let members = &self.send_group.members;
        let count = sessions
            .iter()
            .filter(|(pane, _)| members.contains(&pane.id))
            .count();
        let is_complete = count == sessions.len();
        let boxes: Vec<_> = sessions
            .into_iter()
            .enumerate()
            .map(|(at, (pane, name))| {
                let id = pane.id;
                let is_in = members.contains(&id);
                let (note, is_bad) = match self.send_state(pane) {
                    State::Disconnected => ("已断开".to_string(), false),
                    _ if !is_in => (String::new(), false),
                    State::Busy => ("运行中，会跳过".to_string(), false),
                    State::Starting => ("正在登录，会跳过".to_string(), false),
                    State::OtherMode => ("块模式，会跳过".to_string(), false),
                    State::Running => ("运行中…".to_string(), false),
                    State::Done(0) => ("完成".to_string(), false),
                    State::Done(code) => (format!("退出码 {code}"), true),
                    State::Ready => (String::new(), false),
                };
                ui::chip(theme, ("send-member", at), is_in)
                    .max_w(px(260.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.toggle_send_member(id, cx)),
                    )
                    .when(is_in, |el| el.child(ui::check_mark(theme)))
                    .child(div().min_w_0().truncate().child(name))
                    .when(pane.is_production, |el| {
                        el.child(ui::dot(6.0, theme.accent_red))
                    })
                    .when(!note.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(match is_bad {
                                    true => theme.accent_red,
                                    false => theme.text_muted,
                                })
                                .child(note),
                        )
                    })
            })
            .collect();

        let bar = div()
            .id("send-bar")
            .flex_shrink_0()
            .flex()
            .items_start()
            .gap_4()
            .min_h(px(SEND_BAR_H))
            .px(px(16.0))
            .py(px(8.0))
            .bg(theme.sidebar_bg)
            .border_t_1()
            .border_color(theme.border_subtle)
            .text_size(px(12.0))
            .child(
                div()
                    .id("send-members")
                    .flex()
                    .flex_1()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .min_w_0()
                    .max_h(px(110.0))
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex_shrink_0()
                            .pr_1()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_command)
                            .child(format!("同时发送到 {count} 个窗口")),
                    )
                    .children(boxes),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .h(px(25.0))
                    .when(!is_complete, |el| {
                        el.child(ui::row_action(
                            theme,
                            "send-to-all",
                            "全选",
                            cx.listener(|this, _, _, cx| this.send_to_all(cx)),
                        ))
                    })
                    .child(ui::row_action(
                        theme,
                        "send-group-off",
                        "关闭",
                        cx.listener(|this, _, _, cx| {
                            this.send_group = SendGroup::default();
                            cx.notify();
                        }),
                    )),
            );

        let bar_h = Rc::clone(&self.send_group.bar_h);
        let view = cx.entity();
        let measure = canvas(
            move |bounds, _, cx| {
                let height = Some(bounds.size.height);
                if bar_h.replace(height) != height {
                    // The terminal has to be fitted into the rest once more.
                    cx.defer(move |cx| view.update(cx, |_, cx| cx.notify()));
                }
            },
            |_, _, _, _| {},
        );
        div()
            .relative()
            .flex_shrink_0()
            .child(bar)
            .child(measure.absolute().size_full())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(n: u128, is_remote: bool, in_active_tab: bool) -> Candidate {
        Candidate {
            id: Uuid::from_u128(n),
            is_remote,
            is_connected: true,
            in_active_tab,
        }
    }

    fn members(all: &[Candidate], active: u128) -> Vec<u128> {
        let members = first_members(all, Uuid::from_u128(active));
        let mut members: Vec<u128> = members.into_iter().map(|id| id.as_u128()).collect();
        members.sort();
        members
    }

    #[test]
    fn servers_do_not_drag_the_local_terminal_along() {
        // A local tab and three servers, one of which has dropped out.
        let mut all = [
            session(1, false, false),
            session(2, true, true),
            session(3, true, false),
            session(4, true, false),
        ];
        all[3].is_connected = false;
        assert_eq!(members(&all, 2), [2, 3]);
        // From the local tab there is no other one of its kind, so it is all of them.
        let all = all.map(|c| Candidate {
            in_active_tab: c.id.as_u128() == 1,
            ..c
        });
        assert_eq!(members(&all, 1), [1, 2, 3]);
    }

    #[test]
    fn panes_side_by_side_come_first() {
        let all = [
            session(1, true, true),
            session(2, false, true),
            session(3, true, false),
        ];
        assert_eq!(members(&all, 1), [1, 2]);
    }

    #[test]
    fn a_single_session_has_nobody_to_join() {
        assert_eq!(members(&[session(1, true, true)], 1).len(), 1);
    }

    #[test]
    fn the_same_host_twice_can_be_told_apart() {
        let names = ["web", "db", "web", "web"].map(String::from).to_vec();
        assert_eq!(numbered(names), ["web", "db", "web 2", "web 3"]);
    }
}
