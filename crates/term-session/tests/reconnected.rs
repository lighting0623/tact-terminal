//! What becomes of a session when its connection is lost and another one takes its place.

#[path = "../../term-ssh/tests/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use support::{FakeServer, MENU, PASSWORD, Rules, Shell, at_home};
use term_session::{SessionNotice, TerminalSession};
use term_ssh::{PortForwardRule, SshAuthMethod, SshConnectOptions, SshHostProfile, SshHostStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn server(change: impl Fn(&mut Rules)) -> FakeServer {
    let mut rules = Rules::plain("root");
    rules.shell = Shell::Working;
    change(&mut rules);
    FakeServer::start(rules).await
}

fn options(server: &FakeServer) -> SshConnectOptions {
    let mut profile = SshHostProfile::new("db-01", "", "root");
    profile.auth = SshAuthMethod::Password;
    let mut opts = server.options(profile);
    opts.password = Some(PASSWORD.into());
    opts.profile.auto_warpify = true;
    opts
}

fn hosts() -> SshHostStore {
    SshHostStore::load(at_home().join("no-hosts.toml"), None)
}

async fn connect(opts: SshConnectOptions) -> Arc<TerminalSession> {
    let rt = tokio::runtime::Handle::current();
    let session = TerminalSession::connect_ssh(opts, &hosts(), Vec::new, &rt).await;
    session.expect("logged in")
}

async fn log_in(server: &FakeServer) -> Arc<TerminalSession> {
    let session = connect(options(server)).await;
    until(&session, |session| session.is_hooked()).await;
    session
}

async fn lose(session: &TerminalSession) {
    session.write_raw(b"lose\r").expect("typed");
    until(session, |session| session.end().is_some()).await;
}

async fn log_in_again(
    session: &TerminalSession,
    server: &FakeServer,
) -> anyhow::Result<Arc<TerminalSession>> {
    let (rt, hosts) = (tokio::runtime::Handle::current(), hosts());
    let next = session.connect_again(options(server), &hosts, &rt);
    next.await
}

async fn until(session: &TerminalSession, is_so: impl Fn(&TerminalSession) -> bool) {
    let looks = async {
        while !is_so(session) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let patience = Duration::from_secs(20);
    let done = tokio::time::timeout(patience, looks).await;
    done.unwrap_or_else(|_| panic!("{:?}", shown(session)));
}

async fn run(session: &TerminalSession, command: &str) {
    let prompts = session.prompts_so_far();
    session.execute_command(command).expect("typed");
    until(session, |session| session.prompts_so_far() > prompts).await;
}

/// The number, the command, the output and the exit code of every block.
fn shown(session: &TerminalSession) -> Vec<(u64, String, String, Option<i32>)> {
    let blocks = session.blocks_snapshot().into_iter();
    blocks
        .map(|b| {
            (
                b.id.0,
                b.command.clone(),
                b.plain_output(),
                b.status.exit_code(),
            )
        })
        .collect()
}

fn block(at: u64, command: &str, output: &str, code: i32) -> (u64, String, String, Option<i32>) {
    (at, command.into(), output.into(), Some(code))
}

#[tokio::test]
async fn a_new_connection_goes_on_where_the_lost_one_was() {
    let server = server(|_| {}).await;
    let lost = log_in(&server).await;
    run(&lost, "cd /srv/it's, 数据").await;
    run(&lost, "make").await;
    lost.execute_command("wait").expect("typed");
    until(&lost, |session| session.is_command_running()).await;
    let mut notices = lost.subscribe();
    assert_eq!(lost.end(), None);
    lose(&lost).await;
    assert!(!lost.was_left());
    let mut before = vec![
        block(1, "cd /srv/it's, 数据", "", 0),
        block(2, "make", "make is done", 0),
        block(3, "wait", "waiting", 129),
    ];
    assert_eq!(shown(&lost), before);

    let next = log_in_again(&lost, &server).await.expect("logged in");
    // Nobody has to wait for anything any more, and nothing was typed that could be seen.
    assert!(next.is_hooked());
    assert_eq!(next.id, lost.id);
    assert_eq!(next.cwd(), "/srv/it's, 数据");
    assert_eq!(shown(&next), []);
    next.continue_from(&lost);
    assert_eq!(shown(&next), before);
    run(&next, "ls").await;
    before.push(block(4, "ls", "ls is done", 0));
    assert_eq!(shown(&next), before);
    let (lines, _) = next.classic_snapshot();
    let text: Vec<String> = lines.iter().map(|line| line.to_plain_text()).collect();
    let text = text.join("\n");
    let places = ["make is done", "waiting", "ls is done"].map(|part| text.find(part));
    assert!(places.is_sorted() && places[0].is_some(), "{text}");
    assert!(
        !text.contains("builtin") && !text.contains("__MT"),
        "{text}"
    );

    // The end is told of once, also if somebody has given up on it earlier.
    lost.give_up("late");
    assert_eq!(lost.end(), Some("SSH 连接已断开"));
    let mut ends = Vec::new();
    while let Ok(notice) = notices.try_recv() {
        if let SessionNotice::Disconnected(reason) = notice {
            ends.push(reason);
        }
    }
    assert_eq!(ends, ["SSH 连接已断开"]);
}

#[tokio::test]
async fn a_shell_that_is_over_at_once_does_not_take_the_place_of_another() {
    let working = server(|_| {}).await;
    let session = log_in(&working).await;
    let over = server(|rules| rules.shell = Shell::Over).await;
    let error = log_in_again(&session, &over).await.err();
    let error = error.expect("no session").to_string();
    assert!(error.contains("马上又结束了"), "{error}");
}

#[tokio::test]
async fn a_host_that_is_chosen_in_the_menu_starts_in_its_own_folder() {
    let server = server(|rules| {
        rules.name = "SSH-2.0-JumpServer";
        rules.screen = MENU;
    })
    .await;
    let session = connect(options(&server)).await;
    until(&session, |session| session.is_in_menu()).await;
    session.write_raw(b"1\r").expect("typed");
    until(&session, |session| session.is_hooked()).await;
    run(&session, "cd /srv").await;

    let next = log_in_again(&session, &server).await.expect("logged in");
    next.continue_from(&session);
    until(&next, |session| session.is_in_menu()).await;
    assert_eq!(shown(&next).len(), 1);
    next.write_raw(b"1\r").expect("typed");
    until(&next, |session| session.is_hooked()).await;
    assert_eq!(next.cwd(), "/root");
    run(&next, "ls").await;
    assert_eq!(shown(&next).last().map(|b| b.0), Some(2));
}

#[tokio::test]
async fn a_shell_without_blocks_is_sent_back_to_its_folder() {
    let server = server(|rules| rules.shell = Shell::Plain).await;
    let session = connect(options(&server)).await;
    session.write_raw(b"cd /srv/my app\r").expect("typed");
    until(&session, |session| session.cwd() == "/srv/my app").await;
    lose(&session).await;

    let next = log_in_again(&session, &server).await.expect("logged in");
    until(&next, |session| session.cwd() == "/srv/my app").await;
    assert!(!next.is_hooked());
    assert!(server.typed().contains(&"cd '/srv/my app'\r".into()));
}

#[tokio::test]
async fn nothing_stays_connected_if_nobody_waits_for_it_any_more() {
    let working = server(|_| {}).await;
    let session = log_in(&working).await;
    // The blocks that were there before are waited for.
    let plain = Arc::new(server(|rules| rules.shell = Shell::Plain).await);
    let attempt = tokio::spawn({
        let plain = Arc::clone(&plain);
        async move { log_in_again(&session, &plain).await.map(drop) }
    });
    let is_seen = |what: &str| plain.seen().iter().any(|line| line == what);
    let looks = async {
        while !is_seen("shell") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!is_seen("gone"));
        attempt.abort();
        while !is_seen("gone") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let done = tokio::time::timeout(Duration::from_secs(20), looks).await;
    done.unwrap_or_else(|_| panic!("{:?}", plain.seen()));
}

/// What comes from the other side of a port that is forwarded to it.
async fn fetch(port: u16) -> String {
    let mut text = String::new();
    if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)).await {
        let _ = stream.read_to_string(&mut text).await;
    }
    text
}

#[tokio::test]
async fn what_was_forwarded_is_so_again() {
    let there = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let target = there.local_addr().expect("its number").port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = there.accept().await {
            let _ = stream.write_all(b"hello").await;
        }
    });
    let mut rules = Vec::new();
    for name in ["by itself", "by hand", "not at all"] {
        // It is free again when the next line is done.
        let free = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = free.local_addr().expect("its number").port();
        rules.push(PortForwardRule::new_local(name, port, "127.0.0.1", target));
    }
    rules[0].auto_start = true;
    let ports: Vec<u16> = rules.iter().map(|rule| rule.bind_port).collect();

    let server = server(|_| {}).await;
    let options = || {
        let mut opts = options(&server);
        opts.profile.port_forwards = vec![rules[0].clone()];
        opts
    };
    let lost = connect(options()).await;
    until(&lost, |session| session.is_hooked()).await;
    let tunnels = lost.tunnels().expect("tunnels");
    tunnels.start_rule(rules[1].clone()).await.expect("started");
    tunnels.add_or_update_rule(rules[2].clone());
    until(&lost, |_| tunnels.statuses()[0].running).await;
    assert_eq!(fetch(ports[0]).await, "hello");
    assert_eq!(fetch(ports[1]).await, "hello");
    lose(&lost).await;

    let (rt, hosts) = (tokio::runtime::Handle::current(), hosts());
    let next = lost.connect_again(options(), &hosts, &rt).await;
    let next = next.expect("logged in");
    let tunnels = next.tunnels().expect("tunnels");
    until(&next, |_| tunnels.statuses()[0].running).await;
    let running: Vec<bool> = tunnels.statuses().iter().map(|t| t.running).collect();
    assert_eq!(running, [true, true, false]);
    assert_eq!(fetch(ports[0]).await, "hello");
    assert_eq!(fetch(ports[1]).await, "hello");
}
