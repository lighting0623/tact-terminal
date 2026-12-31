//! What happens when a window loses its connection. Everything in it stays, and goes on with a new
//! connection: by itself after a while, or as soon as the user wants it to.

use std::sync::Arc;
use std::time::Duration;

use gpui::Context;
use term_session::TerminalSession;
use term_ssh::{
    BastionMode, HostProtocol, LoginError, SshAuthMethod, SshConnectOptions, SshHostProfile,
    SshHostStore, load_secret,
};
use tokio::task::AbortHandle;
use uuid::Uuid;

use crate::tab::TerminalPane;
use crate::workspace::{UiEvent, WorkspaceView};

/// How many seconds pass before each attempt that nobody has asked for.
const WAITS: [u64; 5] = [2, 4, 8, 15, 30];

/// A connection that has held for so long is worth all of these attempts again. Without that, a host
/// that hangs up at once would be logged in to for ever.
const HELD: Duration = Duration::from_secs(20);

/// Stands above the output until the next command is run.
pub const CONNECTED_AGAIN: &str = "已重新连上";

/// How a pane gets another connection.
#[derive(Default)]
pub struct Reconnect {
    /// Attempts that nobody has asked for since the connection has held.
    tries: usize,
    /// True when the lost session had held for at least [`HELD`], so long network/VPN outages keep
    /// retrying every 30s indefinitely instead of giving up after 5 tries.
    sustained: bool,
    /// Whether there is another one if the present attempt fails.
    goes_on: bool,
    /// The number of the present attempt. What becomes of an earlier one is of no interest.
    turn: u64,
    /// Waits for its time, and connects.
    task: Option<AbortHandle>,
}

impl Reconnect {
    /// There is a new connection on its way, or going to be.
    pub fn is_going_on(&self) -> bool {
        self.task.is_some()
    }

    /// The connection has held for some time, and is gone now.
    fn lost_after(&mut self, time: Duration) {
        if time >= HELD {
            self.tries = 0;
            self.sustained = true;
        } else {
            self.sustained = false;
        }
    }

    /// How many seconds to wait for the next attempt that nobody has asked for, if there is one.
    fn next_wait(&mut self) -> Option<u64> {
        let wait = match WAITS.get(self.tries).copied() {
            Some(secs) => Some(secs),
            None if self.sustained => Some(*WAITS.last().unwrap_or(&30)),
            None => None,
        };
        self.goes_on = wait.is_some();
        self.tries += usize::from(self.goes_on);
        wait
    }

    /// Which of these attempts it is.
    fn count(&self) -> String {
        if self.sustained && self.tries > WAITS.len() {
            format!("第 {} 次 · 持续保活", self.tries)
        } else if self.sustained {
            format!("第 {} 次", self.tries)
        } else {
            format!("第 {}/{} 次", self.tries, WAITS.len())
        }
    }

    /// Another attempt takes the place of the present one. Returns its number.
    fn begin(&mut self) -> u64 {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.turn += 1;
        self.turn
    }

    /// There is no attempt any more, and none follows.
    fn stop(&mut self) {
        self.begin();
        self.goes_on = false;
    }
}

impl Drop for Reconnect {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The computer was asleep if the clock on the wall is ahead of the one that stands still meanwhile.
pub fn has_slept(wall_secs: f64, awake_secs: f64) -> bool {
    (wall_secs - awake_secs).abs() >= 12.0 || wall_secs >= 15.0
}

/// Whether nobody is needed to log in. A menu-only bastion host or one without a stored TOTP secret
/// would only count failed logins, and lock the account in the end.
pub fn can_log_in_alone(host: &SshHostProfile) -> bool {
    let is_direct_target = match host.bastion_mode {
        BastionMode::Direct | BastionMode::ProxyJumpChain => true,
        BastionMode::JumpServerDirect => {
            host.target_asset
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                && host
                    .jumpserver_system_user
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
        }
    };
    let has_key = match host.auth {
        SshAuthMethod::Password => load_secret(&host.id).is_some(),
        SshAuthMethod::Auto | SshAuthMethod::Agent | SshAuthMethod::PrivateKey => true,
    };
    let totp_ok = !host.has_totp || term_ssh::load_totp_secret(&host.id).is_some();
    host.protocol == HostProtocol::Ssh && is_direct_target && totp_ok && has_key
}

impl WorkspaceView {
    /// Connections do not always survive it when the computer sleeps, and nobody would notice until
    /// something is typed.
    pub fn handle_system_wake(&self) {
        self.shared.tunnel_daemon.notify_wake();
        let panes = self.tabs.iter().flat_map(|tab| &tab.panes);
        for pane in panes.filter(|pane| pane.session.is_native_ssh() && pane.ssh_profile.is_some()) {
            let session = Arc::clone(&pane.session);
            if self.settings.ssh_auto_reconnect && session.end().is_none() {
                self.rt.spawn(async move {
                    if !session.ping_ssh_alive().await {
                        session.give_up("电脑休眠过，连接断了");
                    }
                });
            }
        }
    }

    /// Periodically probes active SSH sessions so silent NAT/firewall blackhole drops are detected
    /// and transparently reconnected even when the user is not typing.
    pub fn probe_idle_ssh_sessions(&self) {
        if !self.settings.ssh_auto_reconnect {
            return;
        }
        let panes = self.tabs.iter().flat_map(|tab| &tab.panes);
        for pane in panes.filter(|p| {
            p.session.is_native_ssh() && p.ssh_profile.is_some() && p.disconnected_msg.is_none()
        }) {
            let session = Arc::clone(&pane.session);
            if session.end().is_none() {
                self.rt.spawn(async move {
                    if !session.ping_ssh_alive().await && !session.ping_ssh_alive().await {
                        session.give_up("SSH 心跳超时，正在自动重连");
                    }
                });
            }
        }
    }

    /// The shell of a pane is gone. Unless the user has ended it, it comes back by itself if it can.
    pub(crate) fn on_lost(&mut self, id: Uuid, reason: String) {
        let is_wanted = self.settings.ssh_auto_reconnect;
        let pane = self.pane_by_session_id_mut(id);
        // It could also be the end of a connection that another one has taken the place of.
        let is_news = |pane: &&mut TerminalPane| {
            pane.disconnected_msg.is_none() && pane.session.end().is_some()
        };
        let Some(pane) = pane.filter(is_news) else {
            return;
        };
        pane.reconnect.lost_after(pane.opened_at.elapsed());
        pane.lose(reason);
        let can_log_in = pane.session.is_native_ssh()
            && pane.ssh_profile.as_ref().is_some_and(can_log_in_alone);
        if is_wanted && can_log_in && !pane.session.was_left() {
            self.reconnect_later(id, "");
        }
    }

    /// Waits for the next attempt, or gives up after the last. `said` comes before what is shown.
    fn reconnect_later(&mut self, id: Uuid, said: &str) {
        let Some(pane) = self.pane_by_session_id_mut(id) else {
            return;
        };
        let Some(secs) = pane.reconnect.next_wait() else {
            pane.reconnect.stop();
            let text = format!("重连了 {} 次都没有成功", WAITS.len());
            pane.status_banner = Some((text, true));
            return;
        };
        let count = pane.reconnect.count();
        let text = format!("{said}{secs} 秒后重新连接（{count}）…");
        pane.status_banner = Some((text, false));
        self.connect_again(id, Some(Duration::from_secs(secs)));
    }

    /// Reconnects at once, whatever is going on by itself.
    pub(crate) fn reconnect_now(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_by_session_id_mut(id) {
            pane.status_banner = Some(("正在重新连接…".into(), false));
            self.connect_again(id, None);
        }
        cx.notify();
    }

    pub(crate) fn stop_reconnecting(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_by_session_id_mut(id) {
            pane.reconnect.stop();
            pane.status_banner = None;
            self.show_toast("不再自动重连", cx);
        }
        cx.notify();
    }

    /// Makes a new connection for a pane. Without a `wait` it is the user who wants it, and who can be
    /// asked for a password then.
    fn connect_again(&mut self, id: Uuid, wait: Option<Duration>) {
        let is_attended = wait.is_none();
        let asker = is_attended.then(|| self.login_asker().for_passwords_too());
        let agent_socket = self.effective_agent_socket_opt();
        let forwards_agent = self.settings.ssh_forward_agent_default;
        let (ui_tx, rt) = (self.ui_tx.clone(), self.rt.clone());
        let Some(pane) = self.pane_by_session_id_mut(id) else {
            return;
        };
        let Some(profile) = pane.ssh_profile.clone() else {
            return;
        };
        let (cols, rows) = pane.last_grid_size;
        let opts = SshConnectOptions {
            forward_agent: profile.forward_agent || forwards_agent,
            profile,
            password: None,
            totp_secret: None,
            passphrase: None,
            cols: cols.clamp(36, 300) as u32,
            rows: rows.clamp(10, 120) as u32,
            trust_on_first_use: true,
            agent_socket,
            asker,
            start_in: None,
        };
        let lost = Arc::clone(&pane.session);
        let turn = pane.reconnect.begin();
        let on_rt = rt.clone();
        let attempt = rt.spawn(async move {
            if let Some(wait) = wait {
                tokio::time::sleep(wait).await;
                let _ = ui_tx.send(UiEvent::ReconnectBegins { pane: id, turn });
            }
            let hosts = SshHostStore::load_default();
            let _ = ui_tx.send(match lost.connect_again(opts, &hosts, &on_rt).await {
                Ok(session) => UiEvent::Reconnected {
                    pane: id,
                    turn,
                    session,
                },
                Err(error) => UiEvent::ReconnectFailed {
                    pane: id,
                    turn,
                    error,
                    is_attended,
                },
            });
        });
        pane.reconnect.task = Some(attempt.abort_handle());
    }

    /// The pane that is waiting for what comes of this attempt.
    fn reconnecting(&mut self, id: Uuid, turn: u64) -> Option<&mut TerminalPane> {
        let pane = self.pane_by_session_id_mut(id)?;
        (pane.reconnect.turn == turn).then_some(pane)
    }

    pub(crate) fn on_reconnect_begins(&mut self, id: Uuid, turn: u64) {
        if let Some(pane) = self.reconnecting(id, turn) {
            let text = format!("正在重新连接（{}）…", pane.reconnect.count());
            pane.status_banner = Some((text, false));
        }
    }

    pub(crate) fn on_reconnect_failed(
        &mut self,
        id: Uuid,
        turn: u64,
        error: &anyhow::Error,
        is_attended: bool,
    ) {
        let Some(pane) = self.reconnecting(id, turn) else {
            return;
        };
        let login = error.downcast_ref::<LoginError>();
        let reason = login.map_or_else(|| format!("{error:#}"), ToString::to_string);
        // Without the user, another attempt would be one more failed login and nothing else.
        if pane.reconnect.goes_on && !login.is_some_and(LoginError::needs_the_user) {
            let said = is_attended.then(|| format!("没连上：{reason}。"));
            self.reconnect_later(id, &said.unwrap_or_default());
            return;
        }
        pane.reconnect.stop();
        pane.status_banner = match login {
            Some(LoginError::Cancelled) => None,
            _ if is_attended => Some((format!("重新连接失败：{reason}"), true)),
            _ => Some((format!("没能自动重新连接：{reason}"), true)),
        };
    }

    pub(crate) fn on_reconnected(
        &mut self,
        id: Uuid,
        turn: u64,
        session: Arc<TerminalSession>,
        cx: &mut Context<Self>,
    ) {
        if self.reconnecting(id, turn).is_none() {
            // The window was closed, or nobody wanted to wait for it any longer.
            session.close();
            return;
        }
        self.subscribe_session_notices(&session);
        let hosts = Arc::clone(&self.host_store);
        let Some(pane) = self.pane_by_session_id_mut(id) else {
            return;
        };
        pane.reconnect.stop();
        pane.go_on_with(Arc::clone(&session));
        let host = pane.ssh_profile.as_ref();
        pane.is_production = host.is_some_and(|host| hosts.read().is_host_production(host));
        let folder = match pane.sftp_follow_cwd {
            true => session.cwd(),
            false => pane.sftp_cwd.clone(),
        };
        self.sync_session_registry();
        self.poll_prompt_context_of(id);
        self.refresh_sftp_dir(id, folder, cx);
        self.trigger_telemetry_poll();
        // An upload that was cut off can be taken up again now.
        if let Some(pane) = self.pane_by_session_id(id) {
            self.load_start_page(pane);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_so_many_attempts_are_made_unasked() {
        let mut reconnect = Reconnect::default();
        let mut waits = Vec::new();
        while let Some(secs) = reconnect.next_wait() {
            assert!(reconnect.goes_on);
            waits.push((secs, reconnect.count()));
        }
        assert_eq!(waits.len(), 5);
        assert_eq!(waits[0], (2, "第 1/5 次".into()));
        assert_eq!(waits[4], (30, "第 5/5 次".into()));
        assert!(!reconnect.goes_on && !reconnect.is_going_on());

        // A host that hangs up right after the login does not get more of them.
        reconnect.lost_after(Duration::from_secs(1));
        assert_eq!(reconnect.next_wait(), None);

        // Once a session has held, network outages keep retrying at 30s indefinitely.
        reconnect.lost_after(HELD);
        assert_eq!(reconnect.next_wait(), Some(2));
        assert_eq!(reconnect.next_wait(), Some(4));
        assert_eq!(reconnect.next_wait(), Some(8));
        assert_eq!(reconnect.next_wait(), Some(15));
        assert_eq!(reconnect.next_wait(), Some(30));
        assert_eq!(reconnect.next_wait(), Some(30));
        assert!(reconnect.count().contains("持续保活"));
    }

    #[tokio::test]
    async fn an_attempt_ends_when_another_begins_or_the_window_is_closed() {
        let mut reconnect = Reconnect::default();
        let attempt = |reconnect: &mut Reconnect| {
            let turn = reconnect.begin();
            let task = tokio::spawn(std::future::pending::<()>());
            reconnect.task = Some(task.abort_handle());
            (turn, task)
        };
        let (first, by_itself) = attempt(&mut reconnect);
        let (second, asked_for) = attempt(&mut reconnect);
        assert!(by_itself.await.unwrap_err().is_cancelled());
        assert!(first != second && reconnect.turn == second);
        assert!(reconnect.is_going_on());

        reconnect.stop();
        assert!(asked_for.await.unwrap_err().is_cancelled());
        assert!(reconnect.turn != second && !reconnect.is_going_on());

        let (_, last) = attempt(&mut reconnect);
        drop(reconnect);
        assert!(last.await.unwrap_err().is_cancelled());
    }

    #[test]
    fn sleep_is_told_from_a_busy_computer() {
        assert!(!has_slept(0.5, 0.5));
        assert!(has_slept(45.0, 0.5));
        assert!(has_slept(20.0, 20.0));
    }

    #[test]
    fn nobody_is_locked_out_by_logins_that_need_the_user() {
        let mut direct = SshHostProfile::new("web-01", "10.0.0.1", "root");
        direct.auth = SshAuthMethod::Agent;
        assert!(can_log_in_alone(&direct));

        let mut bastion = direct.clone();
        bastion.bastion_mode = BastionMode::JumpServerDirect;
        assert!(!can_log_in_alone(&bastion));

        let mut with_code = direct.clone();
        with_code.has_totp = true;
        assert!(!can_log_in_alone(&with_code));
    }
}
