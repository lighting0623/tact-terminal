//! JumpServer keeps a record of every command that is run beside the shell. Tact may only run one
//! there when the user wants something that takes it.

#[path = "../../term-ssh/tests/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use support::{FakeServer, MENU, PASSWORD, Rules, at_home};
use term_completer::{CompletionEngine, CompletionEnv, CompletionResult};
use term_session::TerminalSession;
use term_ssh::{CpuDeltaState, SshAuthMethod, SshHostProfile, SshHostStore};

async fn log_in(name: &'static str) -> (FakeServer, Arc<TerminalSession>) {
    let mut rules = Rules::jumpserver("alice@root@10.0.0.5", None);
    rules.name = name;
    let server = FakeServer::start(rules).await;
    // It is known by what the server calls itself, whatever the host is saved as.
    let mut profile = SshHostProfile::new("db-01", "", "alice@root@10.0.0.5");
    profile.auth = SshAuthMethod::Password;
    let mut opts = server.options(profile);
    opts.password = Some(PASSWORD.into());
    let store = SshHostStore::load(at_home().join("no-hosts.toml"), None);
    let rt = tokio::runtime::Handle::current();
    let session = TerminalSession::connect_ssh(opts, &store, Vec::new, &rt).await;
    (server, session.expect("logged in"))
}

async fn complete(line: &str, env: &Arc<dyn CompletionEnv>) -> CompletionResult {
    let engine = CompletionEngine::new();
    engine.complete(line, line.len(), "/root", env).await
}

fn names(result: &CompletionResult) -> Vec<&str> {
    let items = result.items.iter();
    items.map(|item| item.insert_text.as_str()).collect()
}

#[tokio::test]
async fn jumpserver_gets_no_command_that_nobody_asked_for() {
    let (server, session) = log_in("SSH-2.0-JumpServer").await;
    assert!(session.is_recorded());
    assert!(!session.is_behind_menu());

    // Somebody types a few lines.
    let env = session.completion_env();
    let quiet = env
        .quiet()
        .expect("a way to look things up without a trace");
    assert!(!quiet.knows_commands());
    for line in [
        "",
        "g",
        "git checkout ",
        "docker exec ",
        "systemctl restart ",
    ] {
        let quiet = env.quiet().expect("a new one for each time");
        assert!(complete(line, &quiet).await.is_partial, "{line}");
    }
    // Files do not take a command.
    let quiet = env.quiet().expect("a new one for each time");
    let files = complete("cat re", &quiet).await;
    assert_eq!(names(&files), ["releases/", "readme.txt"]);
    assert!(!files.is_partial);
    // The computer wakes up.
    assert!(session.ping_ssh_alive().await);
    assert_eq!(server.commands(), [""; 0]);

    // Tab was pressed: once is enough for a while, also for what is typed after it.
    for _ in 0..3 {
        let branches = complete("git checkout ", &env).await;
        assert!(names(&branches).contains(&"main"), "{:?}", names(&branches));
        assert!(!branches.is_partial);
    }
    let quiet = env.quiet().expect("a new one for each time");
    let known = complete("git checkout ma", &quiet).await;
    assert_eq!(names(&known), ["main"]);
    let commands = server.commands();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(commands[0].contains("git"), "{commands:?}");

    // The user looks at the branch, and has the host measured.
    session.probe_prompt_context().await.expect("an answer");
    let mut state = CpuDeltaState::default();
    session.sample_remote_metrics(&mut state, true).await;
    assert_eq!(server.commands().len(), 3);
}

#[tokio::test]
async fn other_servers_are_asked_all_the_time() {
    let (server, session) = log_in("SSH-2.0-OpenSSH_9.8").await;
    assert!(!session.is_recorded());
    let env = session.completion_env();
    assert!(env.quiet().is_none());
    let branches = complete("git checkout ", &env).await;
    assert!(names(&branches).contains(&"main"));
    assert_eq!(server.commands().len(), 1);
}

#[tokio::test]
async fn every_host_that_is_chosen_in_the_menu_gets_blocks() {
    let mut rules = Rules::jumpserver("alice", None);
    rules.screen = MENU;
    let server = FakeServer::start(rules).await;
    let mut profile = SshHostProfile::new("jump", "", "alice");
    profile.auth = SshAuthMethod::Password;
    let mut opts = server.options(profile);
    opts.password = Some(PASSWORD.into());
    opts.profile.auto_warpify = true;
    let store = SshHostStore::load(at_home().join("no-hosts.toml"), None);
    let rt = tokio::runtime::Handle::current();
    let session = TerminalSession::connect_ssh(opts, &store, Vec::new, &rt).await;
    let session = session.expect("logged in");
    let a_moment = || tokio::time::sleep(Duration::from_millis(250));

    a_moment().await;
    assert!(session.is_behind_menu() && session.is_in_menu());
    assert_eq!(server.typed(), [""; 0]);
    for visit in 1..=2 {
        session.write_raw(b"1\r").expect("typed");
        a_moment().await;
        assert!(session.is_hooked() && !session.is_in_menu(), "{visit}");
        assert_eq!(session.host_key(), "jump/db-01");
        let typed = server.typed();
        assert!(typed.last().expect("the request").contains("__MT_HOOKED"));
        // Another prompt of the same shell is nothing new.
        session.write_raw(b"exit\r").expect("typed");
        a_moment().await;
        assert!(!session.is_hooked() && session.is_in_menu(), "{visit}");
        assert_eq!(session.host_key(), "jump");
        assert_eq!(server.typed().len(), 3 * visit);
    }
    assert_eq!(server.commands(), [""; 0]);
}
