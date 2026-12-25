//! Logging in to servers that ask for more than a password.

mod support;

use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use russh::MethodKind;
use russh::keys::known_hosts::learn_known_hosts;
use support::{
    FakeServer, MENU, PASSWORD, Rules, Turn, ask, at_home, jumpserver_asks, new_key, new_key_file,
};
use term_ssh::{
    BastionMode, LoginAsker, LoginError, LoginQuestion, SshAuthMethod, SshConnectOptions,
    SshConnection, SshHostProfile, SshHostStore, generate_totp_at, test_host_connection,
};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const SECRET: &str = "JBSWY3DPEHPK3PXP";
const CODE: &str = "246810";

// -------------------------------------------------------------------------------------------------
// Somebody who logs in
// -------------------------------------------------------------------------------------------------

/// What somebody does with a question.
#[derive(Clone, Copy)]
enum Does {
    Say(&'static [&'static str]),
    CloseIt,
    /// Leaves it open.
    Nothing,
}

#[derive(Default)]
struct Asked {
    /// `text / prompts`, with `again:` in front if the last answer was wrong.
    lines: Vec<String>,
    questions: Vec<LoginQuestion>,
}

type Notes = Arc<Mutex<Asked>>;

fn somebody(does: &'static [Does]) -> (LoginAsker, Notes) {
    let notes = Notes::default();
    let asked = Arc::clone(&notes);
    let asker = LoginAsker::new(move |question| {
        let mut asked = asked.lock();
        let prompts = question.prompts.iter().map(|prompt| {
            let choices = prompt.choices.iter().map(|choice| choice.label.as_str());
            let choices = choices.collect::<Vec<_>>().join(",");
            match (prompt.is_visible, choices.is_empty()) {
                (true, true) => prompt.text.clone(),
                (true, false) => format!("{} <{choices}>", prompt.text),
                (false, _) => format!("({})", prompt.text),
            }
        });
        let again = if question.is_retry { "again: " } else { "" };
        let prompts = prompts.collect::<Vec<_>>().join(" + ");
        let line = format!("{again}{} / {prompts}", question.text);
        asked.lines.push(line);
        match does.get(asked.lines.len() - 1) {
            Some(Does::Say(answers)) => {
                let answers = answers.iter().map(|answer| answer.to_string());
                let _ = question.reply.send(answers.collect());
            }
            Some(Does::CloseIt) => drop(question),
            Some(Does::Nothing) | None => asked.questions.push(question),
        }
    });
    (asker, notes)
}

fn at_jumpserver(user: &str) -> SshHostProfile {
    let mut profile = SshHostProfile::new("db-01", "", user);
    profile.auth = SshAuthMethod::Password;
    profile.bastion_mode = BastionMode::JumpServerDirect;
    profile.jumpserver_user = Some(user.into());
    profile.jumpserver_system_user = Some("root".into());
    profile.target_asset = Some("10.0.0.5".into());
    profile
}

fn nowhere() -> SshHostStore {
    SshHostStore::load(at_home().join("no-hosts.toml"), None)
}

async fn connect(opts: SshConnectOptions) -> Result<SshConnection, LoginError> {
    let (output, _window) = unbounded_channel();
    let connected = SshConnection::connect(opts, &nowhere(), output).await;
    connected.map_err(|err| match err.downcast::<LoginError>() {
        Ok(err) => err,
        Err(err) => panic!("{err:#}"),
    })
}

/// Logs in with the password and somebody who answers. Returns what they have been asked.
async fn log_in(
    server: &FakeServer,
    profile: SshHostProfile,
    does: &'static [Does],
) -> (Result<SshConnection, LoginError>, Vec<String>) {
    let (asker, notes) = somebody(does);
    let mut opts = server.options(profile);
    opts.password = Some(PASSWORD.into());
    opts.asker = Some(asker);
    let result = connect(opts).await;
    let lines = notes.lock().lines.clone();
    (result, lines)
}

fn failure(result: Result<SshConnection, LoginError>) -> LoginError {
    match result {
        Ok(_) => panic!("got in"),
        Err(err) => err,
    }
}

/// What the server got to know, without what comes after the login.
fn attempts(server: &FakeServer) -> Vec<String> {
    let seen = server.seen().into_iter();
    seen.take_while(|line| line != "logged in").collect()
}

fn is_code(_way: &str, code: &str) -> bool {
    code == CODE
}

/// What an app with the secret shows, or has just shown.
fn is_code_of_the_app(way: &str, code: &str) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a time after 1970")
        .as_secs();
    let shown =
        [now, now - 30].map(|time| generate_totp_at(SECRET, time, 30, 6).expect("a code").0);
    way == "otp" && shown.iter().any(|shown| shown == code)
}

// -------------------------------------------------------------------------------------------------
// JumpServer
// -------------------------------------------------------------------------------------------------

#[tokio::test]
async fn jumpserver_gets_the_password_and_then_the_code_that_the_user_types() {
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let (result, asked) = log_in(&server, at_jumpserver("li"), &[Does::Say(&[CODE])]).await;
    let connection = result.expect("logged in");

    assert!(connection.is_jumpserver());
    assert_eq!(asked, ["Please Enter MFA Code. / [OTP Code]:"]);
    let password = format!("password {PASSWORD}");
    let expected = ["user li@root@10.0.0.5", &password, "answer 246810"];
    assert_eq!(attempts(&server), expected);
    assert!(connection.is_alive(Duration::from_secs(5)).await);
    assert_eq!(server.commands(), Vec::<String>::new());
}

#[tokio::test]
async fn a_wrong_code_can_be_corrected_without_starting_over() {
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let does = &[Does::Say(&["000000"]), Does::Say(&[CODE])];
    let (result, asked) = log_in(&server, at_jumpserver("li"), does).await;
    assert!(result.is_ok());
    let question = "Please Enter MFA Code. / [OTP Code]:";
    assert_eq!(asked, [question.to_string(), format!("again: {question}")]);
    let passwords = server.seen();
    let passwords = passwords.iter().filter(|line| line.starts_with("password"));
    assert_eq!(passwords.count(), 1);

    let does = &[Does::Say(&["1"]), Does::Say(&["2"]), Does::Say(&["3"])];
    let (result, asked) = log_in(&server, at_jumpserver("li"), does).await;
    let refused = LoginError::AnswerRefused {
        said: String::new(),
    };
    assert_eq!((failure(result), asked.len()), (refused, 3));
}

#[tokio::test]
async fn the_user_says_which_code_it_is_going_to_be() {
    let questions = jumpserver_asks(
        &["otp", "sms"],
        |way, code| way == "sms" && code == CODE,
        false,
    );
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let does = &[Does::Say(&["2"]), Does::Say(&[CODE])];
    let (result, asked) = log_in(&server, at_jumpserver("li"), does).await;
    assert!(result.is_ok());
    let expected = [
        "Please Select MFA Option / Option> <OTP,SMS>",
        "Please Enter MFA Code. / [SMS Code]:",
    ];
    assert_eq!(asked, expected);
}

/// Not on Windows: a program cannot be given another home there, so this would go into the vault of
/// whoever runs it.
#[cfg(unix)]
#[tokio::test]
async fn a_saved_secret_answers_by_itself_but_only_what_it_can() {
    let mut profile = at_jumpserver("li");
    support::save_secret(&profile, SECRET);

    // It finds the right one of several ways.
    for ways in [&["otp"][..], &["sms", "otp"][..]] {
        let questions = jumpserver_asks(ways, is_code_of_the_app, false);
        let rules = Rules::jumpserver("li@root@10.0.0.5", Some(questions));
        let server = FakeServer::start(rules).await;
        let (result, asked) = log_in(&server, profile.clone(), &[]).await;
        assert!(result.is_ok(), "{ways:?}");
        assert_eq!(asked, Vec::<String>::new(), "{ways:?}");
    }

    // The code that comes in a message is another one.
    let questions = jumpserver_asks(&["sms"], is_code, false);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let (result, asked) = log_in(&server, profile.clone(), &[Does::Say(&[CODE])]).await;
    assert!(result.is_ok());
    assert_eq!(asked, ["Please Enter MFA Code. / [SMS Code]:"]);

    // The secret of an old phone.
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let (result, asked) = log_in(&server, profile.clone(), &[Does::Say(&[CODE])]).await;
    assert!(result.is_ok());
    assert_eq!(asked, ["again: Please Enter MFA Code. / [OTP Code]:"]);

    // Nobody is there, but nobody is needed either.
    let questions = jumpserver_asks(&["sms", "otp"], is_code_of_the_app, false);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    profile.name = "alone".into();
    let mut opts = server.options(profile);
    opts.password = Some(PASSWORD.into());
    assert!(connect(opts).await.is_ok());
}

#[tokio::test]
async fn an_administrator_may_have_to_agree() {
    let questions = jumpserver_asks(&["otp"], is_code, true);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let does = &[Does::Say(&[CODE]), Does::Say(&["y"])];
    let (result, asked) = log_in(&server, at_jumpserver("li"), does).await;
    assert!(result.is_ok());
    let expected = "Please wait for your admin to confirm. / Do you want to continue [Y/n]? :";
    assert_eq!(asked[1..], [expected]);
    // The password is nobody's answer to that.
    assert_eq!(attempts(&server)[2..], ["answer 246810", "answer y"]);

    let does = &[Does::Say(&[CODE]), Does::CloseIt];
    let (result, _) = log_in(&server, at_jumpserver("li"), does).await;
    assert_eq!(failure(result), LoginError::Cancelled);
}

#[tokio::test]
async fn a_key_is_followed_by_the_code_too() {
    let (file, key) = new_key_file();
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let mut rules = Rules::jumpserver("li@root@10.0.0.5", Some(questions));
    rules.keys.push(key);
    let server = FakeServer::start(rules).await;
    let mut profile = at_jumpserver("li");
    profile.auth = SshAuthMethod::PrivateKey;
    profile.identity_file = Some(file);
    let (asker, notes) = somebody(&[Does::Say(&[CODE])]);
    let mut opts = server.options(profile);
    opts.asker = Some(asker);
    assert!(connect(opts).await.is_ok());
    assert_eq!(notes.lock().lines, ["Please Enter MFA Code. / [OTP Code]:"]);
}

#[tokio::test]
async fn jumpserver_is_not_bothered_with_failed_logins() {
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", None)).await;
    let (file, _) = new_key_file();
    let mut profile = at_jumpserver("li");
    profile.auth = SshAuthMethod::Auto;
    profile.identity_file = Some(file);

    // The password comes first, and if it is wrong, that is it.
    let mut opts = server.options(profile.clone());
    opts.password = Some("wrong".into());
    let wrong = LoginError::NeedsPassword { was_refused: true };
    assert_eq!(connect(opts).await.err(), Some(wrong));
    let expected = ["user li@root@10.0.0.5", "password wrong"];
    assert_eq!(attempts(&server), expected);

    // It is recognized by its name, however the host has been set up.
    let mut plain = SshHostProfile::new("menu", "", "li@root@10.0.0.5");
    plain.identity_file = profile.identity_file;
    let mut opts = server.options(plain);
    opts.password = Some(PASSWORD.into());
    let connection = connect(opts).await.expect("logged in");
    assert!(connection.is_jumpserver());
    assert!(!server.seen().contains(&"key".to_string()));
}

#[tokio::test]
async fn names_with_an_at_sign_reach_jumpserver_in_one_piece() {
    let server = FakeServer::start(Rules::jumpserver("li@corp.com#root#10.0.0.5", None)).await;
    let (result, _) = log_in(&server, at_jumpserver("li@corp.com"), &[]).await;
    assert!(result.is_ok());
}

// -------------------------------------------------------------------------------------------------
// Nobody there, and other ends
// -------------------------------------------------------------------------------------------------

#[tokio::test]
async fn without_anybody_there_the_question_is_the_error() {
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let mut opts = server.options(at_jumpserver("li"));
    opts.password = Some(PASSWORD.into());
    let err = connect(opts).await.err().expect("not let in");
    let expected = LoginError::Unanswered {
        question: "OTP Code".into(),
    };
    assert_eq!(err, expected);
    assert!(err.to_string().contains("「OTP Code」"));
    // Nothing has been made up.
    assert!(!server.seen().iter().any(|line| line.starts_with("answer")));
}

#[tokio::test]
async fn closing_the_question_gives_up_the_login() {
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let (result, asked) = log_in(&server, at_jumpserver("li"), &[Does::CloseIt]).await;
    assert_eq!((failure(result), asked.len()), (LoginError::Cancelled, 1));
}

#[tokio::test]
async fn the_question_is_gone_when_the_server_is() {
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let mut rules = Rules::jumpserver("li@root@10.0.0.5", Some(questions));
    rules.patience = Some(Duration::from_millis(400));
    let server = FakeServer::start(rules).await;
    let (asker, notes) = somebody(&[Does::Nothing]);
    let mut opts = server.options(at_jumpserver("li"));
    opts.password = Some(PASSWORD.into());
    opts.asker = Some(asker);
    let waited = tokio::time::timeout(Duration::from_secs(5), connect(opts)).await;
    let result = waited.expect("noticed that the server has hung up");
    assert_eq!(result.err(), Some(LoginError::Disconnected));
    assert!(notes.lock().questions[0].reply.is_closed());
}

#[tokio::test]
async fn testing_a_host_asks_too() {
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let server = FakeServer::start(Rules::jumpserver("li@root@10.0.0.5", Some(questions))).await;
    let (asker, notes) = somebody(&[Does::Say(&[CODE])]);
    let mut opts = server.options(at_jumpserver("li"));
    opts.password = Some(PASSWORD.into());
    opts.asker = Some(asker);
    let tested = test_host_connection(opts, nowhere()).await;
    assert!(tested.is_ok(), "{tested:?}");
    assert_eq!(notes.lock().lines.len(), 1);
    // It does not open anything there.
    assert_eq!(server.seen().last().map(String::as_str), Some("logged in"));
}

// -------------------------------------------------------------------------------------------------
// Other servers
// -------------------------------------------------------------------------------------------------

/// A Linux server with an authenticator in its PAM configuration. It asks for everything line by
/// line and only says at the end whether that was right.
fn pam_asks(answers: &[Vec<String>]) -> Turn {
    match answers {
        [] => ask("", &[("Password: ", false)]),
        [_] => ask("", &[("Verification code: ", false)]),
        [password, code, ..] => match password[0] == PASSWORD && code[0] == CODE {
            true => Turn::LetIn,
            false => Turn::Refuse,
        },
    }
}

fn linux(conversation: fn(&[Vec<String>]) -> Turn) -> Rules {
    Rules {
        methods: &[
            MethodKind::PublicKey,
            MethodKind::Password,
            MethodKind::KeyboardInteractive,
        ],
        password: None,
        conversation: Some(Arc::new(conversation)),
        ..Rules::plain("li")
    }
}

#[tokio::test]
async fn a_known_password_is_filled_in_where_it_is_asked_for() {
    let server = FakeServer::start(linux(pam_asks)).await;
    let profile = SshHostProfile::new("web", "", "li");
    let (result, asked) = log_in(&server, profile.clone(), &[Does::Say(&[CODE])]).await;
    let connection = result.expect("logged in");
    assert_eq!(asked, [" / (Verification code:)"]);
    assert!(!connection.is_jumpserver());

    // It does not say what was wrong, so the user has to look at both.
    let does = &[
        Does::Say(&["1"]),
        Does::Say(&[PASSWORD]),
        Does::Say(&[CODE]),
    ];
    let (result, asked) = log_in(&server, profile, does).await;
    assert!(result.is_ok());
    let expected = [
        " / (Verification code:)",
        "again:  / (Password:)",
        " / (Verification code:)",
    ];
    assert_eq!(asked, expected);
}

#[tokio::test]
async fn a_wrong_password_is_called_one() {
    let only_password = |answers: &[Vec<String>]| match answers {
        [] => ask("", &[("Password: ", false)]),
        _ => Turn::Refuse,
    };
    let server = FakeServer::start(linux(only_password)).await;
    let profile = SshHostProfile::new("web", "", "li");
    let (result, asked) = log_in(&server, profile.clone(), &[]).await;
    let wrong = LoginError::NeedsPassword { was_refused: true };
    assert_eq!(failure(result), wrong);
    assert_eq!(asked, Vec::<String>::new());
    let answers = server.seen();
    let answers = answers.iter().filter(|line| line.starts_with("answer"));
    assert_eq!(answers.count(), 1);

    // Nothing is known yet.
    let (asker, _) = somebody(&[]);
    let mut opts = server.options(profile);
    opts.asker = Some(asker);
    let missing = LoginError::NeedsPassword { was_refused: false };
    assert_eq!(connect(opts).await.err(), Some(missing));
}

#[tokio::test]
async fn the_old_password_is_not_taken_for_the_new_one() {
    let expired = |answers: &[Vec<String>]| match answers {
        [] => ask("", &[("Password: ", false)]),
        [_] => ask("Your password has expired.", &[]),
        [_, _] => ask(
            "",
            &[("New password: ", false), ("Retype new password: ", false)],
        ),
        [.., new] => match new[0] == "better" && new[1] == "better" {
            true => Turn::LetIn,
            false => Turn::Refuse,
        },
    };
    let server = FakeServer::start(linux(expired)).await;
    let does = &[Does::Say(&["better", "better"])];
    let (result, asked) = log_in(&server, SshHostProfile::new("web", "", "li"), does).await;
    assert!(result.is_ok());
    let expected = "Your password has expired. / (New password:) + (Retype new password:)";
    assert_eq!(asked, [expected]);
}

#[tokio::test]
async fn a_server_may_want_a_key_and_a_password() {
    let (file, key) = new_key_file();
    let mut rules = Rules::plain("li");
    rules.methods = &[MethodKind::PublicKey];
    rules.then = &[MethodKind::Password];
    rules.keys.push(key);
    let server = FakeServer::start(rules).await;
    let mut profile = SshHostProfile::new("web", "", "li");
    profile.identity_file = Some(file);
    let (result, _) = log_in(&server, profile.clone(), &[]).await;
    assert!(result.is_ok());
    let password = format!("password {PASSWORD}");
    assert_eq!(
        attempts(&server),
        ["user li", "key", "password correct horse"]
    );
    assert_eq!(password, "password correct horse");

    // Without the key there is nothing that a password would be good for.
    profile.identity_file = Some(new_key_file().0);
    let (result, _) = log_in(&server, profile, &[]).await;
    assert_eq!(failure(result), LoginError::NeedsKey);
}

#[tokio::test]
async fn a_host_on_the_way_asks_for_itself() {
    let target = FakeServer::start(Rules::plain("root")).await;
    let questions = jumpserver_asks(&["otp"], is_code, false);
    let mut rules = Rules::plain("li");
    rules.then = &[MethodKind::KeyboardInteractive];
    rules.conversation = Some(questions);
    let gate = FakeServer::start(rules).await;

    let mut store = SshHostStore::load(at_home().join("with-a-gate.toml"), None);
    let on_the_way = gate.options(SshHostProfile::new("gate", "", "li")).profile;
    store.upsert(on_the_way).expect("saved");
    let mut profile = SshHostProfile::new("web", "", "root");
    profile.auth = SshAuthMethod::Password;
    profile.proxy_jump = Some("gate".into());

    let (asker, notes) = somebody(&[
        Does::Say(&["wrong"]),
        Does::Say(&[PASSWORD]),
        Does::Say(&[CODE]),
    ]);
    let mut opts = target.options(profile);
    opts.password = Some(PASSWORD.into());
    opts.asker = Some(asker);
    let (output, _window) = unbounded_channel();
    let connected = SshConnection::connect(opts.clone(), &store, output).await;
    assert!(connected.is_ok(), "{:?}", connected.err());
    let expected = [
        " / (密码)",
        "again:  / (密码)",
        "Please Enter MFA Code. / [OTP Code]:",
    ];
    assert_eq!(notes.lock().lines, expected);
    assert_eq!(attempts(&target), ["user root", "password correct horse"]);

    // Its troubles are not those of the host behind it.
    opts.asker = None;
    let (output, _window) = unbounded_channel();
    let refused = SshConnection::connect(opts, &store, output).await;
    let err = refused.err().expect("not let through");
    assert!(err.downcast_ref::<LoginError>().is_none());
    assert_eq!(err.to_string(), "跳板机「gate」登录失败：需要输入密码");
}

// -------------------------------------------------------------------------------------------------
// The shell behind it
// -------------------------------------------------------------------------------------------------

/// Logs in with what turns on blocks, and waits for as long as that may take. The last thing is what
/// gets to the window.
async fn open_shell(
    rules: Rules,
    profile: SshHostProfile,
) -> (FakeServer, SshConnection, UnboundedReceiver<Vec<u8>>) {
    let server = FakeServer::start(rules).await;
    let mut opts = server.options(profile);
    opts.password = Some(PASSWORD.into());
    opts.profile.auto_warpify = true;
    let (output, window) = unbounded_channel();
    let connected = SshConnection::connect(opts, &nowhere(), output).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    (server, connected.expect("logged in"), window)
}

#[tokio::test]
async fn nothing_is_typed_into_the_menu_of_jumpserver() {
    let mut rules = Rules::jumpserver("alice", None);
    rules.screen = MENU;
    let mut profile = at_jumpserver("alice");
    profile.target_asset = None;
    let (server, connection, _window) = open_shell(rules, profile).await;
    assert_eq!(server.typed(), [""; 0]);

    // A command would not get on to the host either.
    assert!(connection.shows_menu());
    let run = connection.exec_capture("uptime", "", Duration::from_secs(1));
    let refused = run.await.expect_err("nowhere to run it").to_string();
    assert!(refused.contains("菜单"), "{refused}");
    assert_eq!(server.commands(), [""; 0]);

    // What follows is for the session, which knows when the menu is back.
    connection.write_bytes(b"1\r").expect("typed");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(server.typed(), ["1\r"]);
}

#[tokio::test]
async fn blocks_are_turned_on_as_soon_as_there_is_a_prompt() {
    let rules = Rules::jumpserver("alice@root@10.0.0.5", None);
    let (server, connection, _window) = open_shell(rules, at_jumpserver("alice")).await;
    assert!(!connection.shows_menu());
    let typed = server.typed();
    assert_eq!(typed.len(), 1, "{typed:?}");
    assert!(typed[0].contains("__MT_HOOKED"), "{typed:?}");

    // JumpServer may still be busy, and other servers may have a prompt that nobody knows.
    let mut rules = Rules::jumpserver("alice@root@10.0.0.5", None);
    rules.screen = "Do you want to continue [Y/n]? : ";
    let (server, _connection, _window) = open_shell(rules, at_jumpserver("alice")).await;
    assert_eq!(server.typed(), [""; 0]);
    let mut rules = Rules::plain("alice");
    rules.screen = "~ > ";
    let mut profile = SshHostProfile::new("web", "", "alice");
    profile.auth = SshAuthMethod::Password;
    let (server, _connection, _window) = open_shell(rules, profile).await;
    assert_eq!(server.typed().len(), 1);
}

#[tokio::test]
async fn a_secret_that_is_not_saved_yet_is_used_for_the_test() {
    let asks = jumpserver_asks(&["otp"], is_code_of_the_app, false);
    let server = FakeServer::start(Rules::jumpserver("alice@root@10.0.0.5", Some(asks))).await;
    let (asker, notes) = somebody(&[Does::CloseIt]);
    let mut opts = server.options(at_jumpserver("alice"));
    opts.password = Some(PASSWORD.into());
    opts.totp_secret = Some(SECRET.into());
    opts.asker = Some(asker);
    let tested = test_host_connection(opts, nowhere()).await;
    tested.expect("it can log in");
    assert_eq!(notes.lock().lines, [""; 0]);
}

#[tokio::test]
async fn a_server_that_is_not_the_same_as_before_gets_nothing() {
    let server = FakeServer::start(Rules::plain("alice")).await;
    let before = new_key();
    learn_known_hosts("127.0.0.1", server.port, before.public_key()).expect("noted down");
    let mut profile = SshHostProfile::new("web", "", "alice");
    profile.auth = SshAuthMethod::Password;
    let mut opts = server.options(profile);
    opts.password = Some(PASSWORD.into());
    let (output, _window) = unbounded_channel();
    let refused = SshConnection::connect(opts, &nowhere(), output).await;
    let reason = format!("{:#}", refused.err().expect("refused"));
    let line = format!("[127.0.0.1]:{}", server.port);
    assert!(
        reason.contains("身份和上次不一样") && reason.contains(&line),
        "{reason}"
    );
    assert_eq!(server.seen(), [""; 0]);
}
