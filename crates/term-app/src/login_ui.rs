//! What a server asks before it lets the user in: codes, choices, confirmations. And what becomes of
//! a login that has failed.

use std::time::Instant;

use gpui::{Context, Div, KeyDownEvent, MouseButton, div, prelude::*, px};
use term_ssh::{LoginAsker, LoginError, LoginPrompt, LoginQuestion, SshHostProfile};
use uuid::Uuid;

use crate::icons::Icons;
use crate::modals::{ActiveModal, ConsentGate, PasswordPromptState};
use crate::text_field::Field;
use crate::ui;
use crate::workspace::{UiEvent, WorkspaceView};

/// Longer names of choices each get a line of their own.
const SHORT_CHOICE: usize = 12;

/// A dialog of a login, which comes up by itself and must not take the place of another one.
pub enum LoginDialog {
    Question(Box<LoginQuestion>),
    Password(Box<PasswordPromptState>),
}

pub struct LoginQuestionState {
    question: LoginQuestion,
    /// One for each prompt. Where something can only be chosen, it is what is chosen.
    answers: Vec<String>,
    focused: usize,
    gate: ConsentGate,
    /// The dialog that the login is for. It comes back after the answer.
    behind: ActiveModal,
}

impl LoginQuestionState {
    fn new(question: LoginQuestion, behind: ActiveModal) -> Self {
        let answers = question.prompts.iter().map(|prompt| {
            let first = prompt.choices.first().filter(|_| !prompt.takes_text);
            first.map_or_else(String::new, |choice| choice.answer.clone())
        });
        Self {
            answers: answers.collect(),
            question,
            focused: 0,
            gate: ConsentGate::uninvited(),
            behind,
        }
    }

    fn prompt(&self) -> Option<&LoginPrompt> {
        self.question.prompts.get(self.focused)
    }

    /// The prompt that is typed into.
    pub fn typed_prompt(&self) -> Option<usize> {
        let takes_text = self.prompt().is_some_and(|prompt| prompt.takes_text);
        takes_text.then_some(self.focused)
    }

    pub fn answer_mut(&mut self) -> Option<&mut String> {
        self.answers.get_mut(self.focused)
    }

    pub fn is_masked(&self, idx: usize) -> bool {
        let prompt = self.question.prompts.get(idx);
        prompt.is_some_and(|prompt| !prompt.is_visible)
    }

    /// The first prompt that still needs an answer, beginning behind the one that has the focus.
    fn next_open(&self) -> Option<usize> {
        let count = self.answers.len();
        let is_open = |idx: &usize| {
            self.question.prompts[*idx].is_required && self.answers[*idx].trim().is_empty()
        };
        (1..=count)
            .map(|step| (self.focused + step) % count)
            .find(is_open)
    }

    fn move_focus(&mut self, back: bool) {
        let count = self.answers.len().max(1);
        let step = if back { count - 1 } else { 1 };
        self.focused = (self.focused + step) % count;
    }

    /// Takes the choice next to the one that is taken.
    fn move_choice(&mut self, back: bool) {
        let Some(prompt) = self.prompt().filter(|prompt| !prompt.takes_text) else {
            return;
        };
        let answer = &self.answers[self.focused];
        let at = prompt.choices.iter().position(|one| one.answer == *answer);
        let last = prompt.choices.len().saturating_sub(1);
        let to = match (at, back) {
            (None, _) => 0,
            (Some(at), true) => at.saturating_sub(1),
            (Some(at), false) => (at + 1).min(last),
        };
        if let Some(choice) = prompt.choices.get(to) {
            self.answers[self.focused] = choice.answer.clone();
        }
    }

    /// Takes one of the choices of a prompt. Returns whether that was all there is to answer.
    fn choose(&mut self, idx: usize, answer: &str) -> bool {
        self.focused = idx;
        self.answers[idx] = answer.to_string();
        self.answers.len() == 1
    }
}

impl WorkspaceView {
    /// The way to this window for what a server asks.
    pub(crate) fn login_asker(&self) -> LoginAsker {
        let ui_tx = self.ui_tx.clone();
        LoginAsker::new(move |question| {
            // Without the window there is no answer either, which is the end of the login.
            let _ = ui_tx.send(UiEvent::LoginAsked(Box::new(question)));
        })
    }

    /// Asks for a password after a login that was not possible without the right one.
    pub(crate) fn ask_for_password(
        &mut self,
        profile: SshHostProfile,
        sidecar_for_tab: Option<Uuid>,
        was_refused: bool,
    ) {
        let error = match was_refused {
            true => "密码不对，请再输一次",
            false => "密钥没有通过，请输入密码",
        };
        let prompt = PasswordPromptState {
            profile,
            sidecar_for_tab,
            password: String::new(),
            save_to_vault: true,
            error: Some(error.into()),
        };
        let dialog = LoginDialog::Password(Box::new(prompt));
        self.login_dialogs.push_back(dialog);
    }

    pub(crate) fn login_failed(
        &mut self,
        connect_id: Option<u64>,
        profile: SshHostProfile,
        error: &anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        self.finish_connecting(connect_id);
        let reason = error.downcast_ref::<LoginError>();
        if let Some(LoginError::NeedsPassword { was_refused }) = reason {
            self.ask_for_password(profile, None, *was_refused);
            return;
        }
        self.start_window = None;
        self.upload_wanted = None;
        if reason != Some(&LoginError::Cancelled) {
            self.show_connect_error(&profile, error, cx);
        }
    }

    pub(crate) fn show_connect_error(
        &mut self,
        profile: &SshHostProfile,
        error: &anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        let msg = format!("连接 {} 失败：{error:#}", profile.name);
        if let Some(tab) = self.active_tab_mut() {
            tab.status_banner = Some((msg.clone(), true));
        }
        self.show_toast(msg, cx);
    }

    /// Brings up the next dialog of a login if there is room for it, and takes away a question that
    /// nobody waits for any more. Returns whether anything has changed.
    pub(crate) fn show_login_dialog(&mut self) -> bool {
        self.login_dialogs.retain(|dialog| match dialog {
            LoginDialog::Question(question) => !question.reply.is_closed(),
            LoginDialog::Password(_) => true,
        });
        let is_over = matches!(
            &self.modal,
            ActiveModal::LoginQuestion(st) if st.question.reply.is_closed()
        );
        if is_over {
            self.take_modal();
        }
        let is_free = match (&self.modal, self.login_dialogs.front()) {
            (ActiveModal::None, _) => true,
            // The login is for what was begun there.
            (ActiveModal::KeyDeploy(st), Some(LoginDialog::Question(_))) => st.busy_host.is_some(),
            _ => false,
        };
        let Some(dialog) = self.login_dialogs.pop_front_if(|_| is_free) else {
            return is_over;
        };
        self.modal_anim_seq = self.modal_anim_seq.wrapping_add(1);
        self.ime_marked_text = None;
        self.modal = match dialog {
            LoginDialog::Password(prompt) => ActiveModal::PasswordPrompt(prompt),
            LoginDialog::Question(question) => {
                let behind = std::mem::replace(&mut self.modal, ActiveModal::None);
                ActiveModal::LoginQuestion(Box::new(LoginQuestionState::new(*question, behind)))
            }
        };
        true
    }

    /// Closes the dialog, whatever it is. A question that is dropped with it is not answered.
    pub(crate) fn take_modal(&mut self) -> ActiveModal {
        self.ime_marked_text = None;
        let mut modal = std::mem::replace(&mut self.modal, ActiveModal::None);
        if let ActiveModal::LoginQuestion(st) = &mut modal {
            self.modal = std::mem::replace(&mut st.behind, ActiveModal::None);
        }
        modal
    }

    /// Sends the answers, or goes on to a prompt that has none yet.
    fn answer_login(&mut self, cx: &mut Context<Self>) {
        let ActiveModal::LoginQuestion(st) = &mut self.modal else {
            return;
        };
        cx.notify();
        if !st.gate.accepts_click(Instant::now()) {
            return;
        }
        if let Some(open) = st.next_open() {
            st.focused = open;
            return;
        }
        if let ActiveModal::LoginQuestion(st) = self.take_modal() {
            // The server may have given up in the meantime. The login says so itself.
            let _ = st.question.reply.send(st.answers);
        }
    }

    /// Keys that do not edit an answer.
    pub(crate) fn handle_login_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let ActiveModal::LoginQuestion(st) = &mut self.modal else {
            return;
        };
        let key = ev.keystroke.key.to_lowercase();
        match key.as_str() {
            // One that is still held down was meant for what was there before.
            "enter" if !ev.is_held => self.answer_login(cx),
            "tab" => st.move_focus(ev.keystroke.modifiers.shift),
            "left" | "up" => st.move_choice(true),
            "right" | "down" => st.move_choice(false),
            _ => {
                let choices = st.prompt().filter(|prompt| !prompt.takes_text);
                let is_one = choices.is_some_and(|prompt| {
                    let mut choices = prompt.choices.iter();
                    choices.any(|choice| choice.answer == key)
                });
                if is_one && st.choose(st.focused, &key) {
                    self.answer_login(cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn render_login_question(
        &self,
        st: &LoginQuestionState,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let question = &st.question;
        let title = format!("登录验证 · {}", question.host);
        let prompts = question.prompts.iter().enumerate();
        let prompts: Vec<_> = prompts
            .map(|(idx, prompt)| self.render_login_prompt(st, idx, prompt, cx))
            .collect();
        ui::modal_sheet(theme, 420.0)
            .child(ui::modal_title(theme, Icons::KEY, title))
            .when(question.is_retry, |el| {
                el.child(ui::error_strip(theme, "没有通过，请再试一次"))
            })
            .when(!question.text.is_empty(), |el| {
                el.child(ui::body_text(theme, question.text.clone()))
            })
            .children(prompts)
            .child(
                ui::button_row(theme, "Enter 继续 · Esc 取消")
                    .child(self.close_btn("取消", cx))
                    .child(ui::primary_btn(
                        theme,
                        "login-answer",
                        "继续",
                        cx.listener(|this, _, _, cx| this.answer_login(cx)),
                    )),
            )
    }

    fn render_login_prompt(
        &self,
        st: &LoginQuestionState,
        idx: usize,
        prompt: &LoginPrompt,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let answer = &st.answers[idx];
        let is_long = |label: &str| label.chars().count() > SHORT_CHOICE;
        let in_a_row = !prompt.choices.iter().any(|choice| is_long(&choice.label));
        let tiles = (0usize..).zip(&prompt.choices).map(|(at, choice)| {
            let is_chosen = !prompt.takes_text && choice.answer == *answer;
            let picked = choice.answer.clone();
            ui::tile(
                theme,
                ("login-choice", idx * 100 + at),
                None,
                choice.label.clone(),
                is_chosen,
                cx.listener(move |this, _, _, cx| {
                    if let ActiveModal::LoginQuestion(st) = &mut this.modal
                        && st.gate.accepts_click(Instant::now())
                        && st.choose(idx, &picked)
                    {
                        this.answer_login(cx);
                    }
                    cx.notify();
                }),
            )
        });
        let tiles: Vec<_> = tiles.collect();
        let choices = match in_a_row {
            _ if tiles.is_empty() => None,
            true => Some(ui::tiles().children(tiles)),
            false => {
                let lines = tiles.into_iter().map(|tile| ui::tiles().child(tile));
                Some(div().flex().flex_col().gap(px(7.0)).children(lines))
            }
        };
        let input = prompt.takes_text.then(|| {
            let field = Field::LoginAnswer(idx);
            self.dialog_input(field, st.focused == idx, answer, "", cx)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let ActiveModal::LoginQuestion(st) = &mut this.modal {
                            st.focused = idx;
                        }
                        cx.notify();
                    }),
                )
        });
        let below = div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .children(choices)
            .children(input);
        match prompt.label() {
            "" => below,
            label => ui::labeled(theme, label.to_string(), below),
        }
    }
}

#[cfg(test)]
mod tests {
    use term_ssh::LoginChoice;
    use tokio::sync::oneshot;

    use super::*;

    fn prompt(text: &str, choices: &[&str]) -> LoginPrompt {
        let choices = (1..).zip(choices).map(|(at, label)| LoginChoice {
            answer: at.to_string(),
            label: label.to_string(),
        });
        LoginPrompt {
            text: text.into(),
            is_visible: true,
            choices: choices.collect(),
            takes_text: true,
            is_required: true,
        }
    }

    fn asked(prompts: Vec<LoginPrompt>) -> LoginQuestionState {
        let question = LoginQuestion {
            host: "db-01".into(),
            text: String::new(),
            prompts,
            is_retry: false,
            reply: oneshot::channel().0,
        };
        LoginQuestionState::new(question, ActiveModal::None)
    }

    #[test]
    fn one_of_several_ways_is_taken_with_the_arrows() {
        let mut ways = prompt("Option", &["OTP", "SMS", "Email"]);
        ways.takes_text = false;
        let mut st = asked(vec![ways]);
        // Enter alone takes the first one.
        assert_eq!((st.answers[0].as_str(), st.next_open()), ("1", None));
        assert_eq!(st.typed_prompt(), None);
        st.move_choice(true);
        assert_eq!(st.answers[0], "1");
        for expected in ["2", "3", "3"] {
            st.move_choice(false);
            assert_eq!(st.answers[0], expected);
        }
        assert!(st.choose(0, "2"));
        assert_eq!(st.answers, ["2"]);
    }

    #[test]
    fn a_code_can_be_typed_in_the_place_of_a_choice() {
        let mut st = asked(vec![prompt("Passcode or option", &["Push", "Phone"])]);
        // Nothing is chosen before the user does.
        assert_eq!((st.answers[0].as_str(), st.next_open()), ("", Some(0)));
        assert_eq!(st.typed_prompt(), Some(0));
        st.move_choice(false);
        assert_eq!(st.answers[0], "");
        st.answers[0] = "246810".into();
        assert_eq!(st.next_open(), None);
    }

    #[test]
    fn enter_goes_on_until_everything_is_filled_in() {
        let mut note = prompt("Note", &[]);
        note.is_required = false;
        let mut st = asked(vec![prompt("New", &[]), note, prompt("Again", &[])]);
        st.answers[0] = "better".into();
        assert_eq!(st.next_open(), Some(2));
        st.focused = 2;
        assert_eq!(st.next_open(), Some(2));
        st.answers[2] = "better".into();
        assert_eq!(st.next_open(), None);
        st.move_focus(false);
        assert_eq!(st.focused, 0);
        st.move_focus(true);
        assert_eq!(st.focused, 2);
        // With more than one prompt, a choice does not send the rest.
        assert!(!st.choose(1, "1"));
    }
}
