//! A server to log in to that lives inside the tests. It can ask what JumpServer asks, in the same
//! words, and it keeps a record of everything that is done to it.

// Not every test needs all of it.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use base64::Engine;
use parking_lot::Mutex;
use russh::keys::ssh_key::LineEnding;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Response, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet, SshId};
use russh_sftp::protocol::{
    Attrs, File, FileAttributes, Handle, Name, SftpHandle, SftpString, Status, StatusCode,
};
use term_ssh::{SshConnectOptions, SshHostProfile, store_totp_secret, vault_path};

pub const PASSWORD: &str = "correct horse";

/// Gives this test program a home of its own, so that it neither reads nor writes what belongs to
/// whoever runs it: saved passwords, known hosts, keys and the key agent.
pub fn at_home() -> PathBuf {
    static HOME: LazyLock<PathBuf> = LazyLock::new(|| {
        let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(concat!("home-of-", env!("CARGO_CRATE_NAME")));
        // What the last run has left there.
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".ssh")).expect("a home for the tests");
        // SAFETY: every test calls this first, and all but one of them wait here.
        unsafe {
            std::env::set_var("HOME", &home);
            #[cfg(windows)]
            std::env::set_var("USERPROFILE", &home);
            std::env::remove_var("SSH_AUTH_SOCK");
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        assert_eq!(
            std::env::home_dir().as_deref(),
            Some(home.as_path()),
            "test home isolation failed"
        );
        home
    });
    HOME.clone()
}

/// Saves what the codes of a host are made from.
pub fn save_secret(profile: &SshHostProfile, secret: &str) {
    let home = at_home();
    assert!(vault_path().starts_with(home), "that is a real vault");
    store_totp_secret(&profile.id, secret).expect("saved");
    // Whatever opens the vault before there is this home gets hold of the real one.
    assert!(vault_path().is_file(), "it went into a real vault");
}

pub fn new_key() -> PrivateKey {
    let mut seed = [0; 32];
    seed[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    seed[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    PrivateKey::from(Ed25519Keypair::from_seed(&seed))
}

/// Puts a new key into a file that a host can be told to use.
pub fn new_key_file() -> (String, PublicKey) {
    let key = new_key();
    let file = at_home().join(format!("key-{}", uuid::Uuid::new_v4()));
    let text = key.to_openssh(LineEnding::LF).expect("the text of the key");
    std::fs::write(&file, text.as_bytes()).expect("a file for the key");
    (file.display().to_string(), key.public_key().clone())
}

/// What a server does next in a conversation, given all the answers it has got so far.
pub enum Turn {
    Ask {
        text: &'static str,
        prompts: Vec<(String, bool)>,
    },
    LetIn,
    /// That was right, but now it wants one of these.
    GoOnWith(&'static [MethodKind]),
    Refuse,
}

pub type Conversation = Arc<dyn Fn(&[Vec<String>]) -> Turn + Send + Sync>;

pub fn ask(text: &'static str, prompts: &[(&str, bool)]) -> Turn {
    Turn::Ask {
        text,
        prompts: prompts
            .iter()
            .map(|(prompt, is_visible)| (prompt.to_string(), *is_visible))
            .collect(),
    }
}

/// The questions of JumpServer (KoKo, `pkg/auth/user_auth.go`): which code, the code itself, and
/// whether to wait for an administrator.
pub fn jumpserver_asks(
    ways: &'static [&'static str],
    is_right: impl Fn(&str, &str) -> bool + Send + Sync + 'static,
    needs_admin: bool,
) -> Conversation {
    Arc::new(move |answers| {
        let mut answers = answers
            .iter()
            .map(|lines| lines.first().map_or("", String::as_str));
        let mut way = (ways.len() == 1).then(|| ways[0]);
        let mut tries = 0;
        while way.is_none() {
            if tries > 3 {
                return Turn::Refuse;
            }
            let lines = (1..).zip(ways);
            let lines = lines.map(|(at, way)| format!("{at}. {}\n", way.to_uppercase()));
            let question = format!("\n{}Option> ", lines.collect::<String>());
            let Some(answer) = answers.next() else {
                return ask("Please Select MFA Option", &[(&question, true)]);
            };
            tries += 1;
            let at = answer.parse::<usize>().unwrap_or(0);
            way = at.checked_sub(1).and_then(|at| ways.get(at)).copied();
        }
        let way = way.unwrap_or_default();
        let code = loop {
            let question = format!("[{} Code]: ", way.to_uppercase());
            match answers.next() {
                None => return ask("Please Enter MFA Code.", &[(&question, true)]),
                Some("") => {}
                Some(code) => break code,
            }
        };
        if !is_right(way, code) {
            return Turn::Refuse;
        }
        if !needs_admin {
            return Turn::LetIn;
        }
        loop {
            let question = "Do you want to continue [Y/n]? : ";
            match answers.next().map(str::to_lowercase).as_deref() {
                None => {
                    return ask(
                        "Please wait for your admin to confirm.",
                        &[(question, true)],
                    );
                }
                Some("yes" | "y" | "") => return Turn::LetIn,
                Some("no" | "n") => return Turn::Refuse,
                Some(_) => {}
            }
        }
    })
}

#[derive(Clone)]
pub struct Rules {
    /// What the server calls itself.
    pub name: &'static str,
    /// The login name that it knows.
    pub user: String,
    /// What it takes at the beginning.
    pub methods: &'static [MethodKind],
    pub password: Option<&'static str>,
    pub keys: Vec<PublicKey>,
    /// What it wants after the first right password or key.
    pub then: &'static [MethodKind],
    pub conversation: Option<Conversation>,
    /// How long it waits for the login before it hangs up.
    pub patience: Option<Duration>,
    /// Whether it has files to show.
    pub has_files: bool,
    /// What is on the screen before the first key.
    pub screen: &'static str,
    pub shell: Shell,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Shell {
    /// Has blocks as soon as it is asked for them, and nothing else.
    Simple,
    /// Goes where the script for the blocks takes it, and runs what is typed, more or less.
    Working,
    /// Has no blocks, but says where it is, as fish does.
    Plain,
    /// Ends right after the login.
    Over,
}

pub const PROMPT: &str = "\x1b[?2004h[root@db-01 ~]# ";
/// The end of the menu of JumpServer. An asset is chosen by its number.
pub const MENU: &str = "\t10) 输入 q 退出.\r\nOpt> ";

/// The shell says that it has blocks now.
pub const HOOKED: &str = "\x1b]9999;init;bash;/root;root;db-01;;remote\x07";
/// It could have some.
const READY: &str = "\x1b]9999;ready;5.2.21(1)-release\x07";

impl Rules {
    /// JumpServer with an account that has to give a code after the password.
    pub fn jumpserver(user: &str, conversation: Option<Conversation>) -> Self {
        Self {
            name: "SSH-2.0-JumpServer",
            user: user.into(),
            methods: &[MethodKind::Password, MethodKind::PublicKey],
            password: Some(PASSWORD),
            keys: Vec::new(),
            then: match conversation {
                Some(_) => &[MethodKind::KeyboardInteractive],
                None => &[],
            },
            conversation,
            patience: None,
            has_files: true,
            screen: PROMPT,
            shell: Shell::Simple,
        }
    }

    pub fn plain(user: &str) -> Self {
        Self {
            name: "SSH-2.0-OpenSSH_9.8",
            ..Self::jumpserver(user, None)
        }
    }
}

pub struct FakeServer {
    pub port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

impl FakeServer {
    pub async fn start(rules: Rules) -> Self {
        at_home();
        let config = Arc::new(server::Config {
            server_id: SshId::Standard(rules.name.into()),
            auth_rejection_time: Duration::ZERO,
            max_auth_attempts: 6,
            keys: vec![new_key()],
            ..Default::default()
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await;
        let listener = listener.expect("a port");
        let port = listener.local_addr().expect("its number").port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let server = Self {
            port,
            seen: Arc::clone(&seen),
        };
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let is_in = Arc::new(Mutex::new(false));
                let visit = Visit {
                    methods: rules.methods.to_vec(),
                    rules: rules.clone(),
                    seen: Arc::clone(&seen),
                    answers: Vec::new(),
                    passed: 0,
                    is_in: Arc::clone(&is_in),
                    channel: None,
                    is_with_files: None,
                    folder: "/root".into(),
                };
                let config = Arc::clone(&config);
                let patience = rules.patience;
                tokio::spawn(async move {
                    let started = server::start_stream(config, stream, visit).await;
                    let Ok((_handle, session)) = started else {
                        return;
                    };
                    tokio::pin!(session);
                    let too_long = async {
                        match patience {
                            Some(patience) => tokio::time::sleep(patience).await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        _ = &mut session => return,
                        () = too_long => {}
                    }
                    // Otherwise the connection ends here.
                    if *is_in.lock() {
                        let _ = session.await;
                    }
                });
            }
        });
        server
    }

    /// What has been done to the server until now, in order.
    pub fn seen(&self) -> Vec<String> {
        self.seen.lock().clone()
    }

    /// The commands that were run beside the shell. JumpServer keeps a record of each of them.
    pub fn commands(&self) -> Vec<String> {
        let seen = self.seen().into_iter();
        seen.filter_map(|line| line.strip_prefix("exec ").map(str::to_string))
            .collect()
    }

    /// What was typed into the shell.
    pub fn typed(&self) -> Vec<String> {
        let seen = self.seen().into_iter();
        seen.filter_map(|line| line.strip_prefix("typed ").map(str::to_string))
            .collect()
    }

    /// How to log in to it as the user of `profile`, with nobody there to answer.
    pub fn options(&self, mut profile: SshHostProfile) -> SshConnectOptions {
        profile.host = "127.0.0.1".into();
        profile.port = self.port;
        profile.auto_warpify = false;
        SshConnectOptions {
            profile,
            password: None,
            totp_secret: None,
            passphrase: None,
            cols: 80,
            rows: 24,
            trust_on_first_use: true,
            agent_socket: Some("/nowhere/agent.sock".into()),
            forward_agent: false,
            asker: None,
            start_in: None,
        }
    }
}

struct Visit {
    rules: Rules,
    methods: Vec<MethodKind>,
    seen: Arc<Mutex<Vec<String>>>,
    /// The answers of the conversation that is going on.
    answers: Vec<Vec<String>>,
    /// Steps of the login that are done.
    passed: usize,
    is_in: Arc<Mutex<bool>>,
    channel: Option<Channel<Msg>>,
    is_with_files: Option<ChannelId>,
    /// Where the shell is.
    folder: String,
}

impl Visit {
    fn note(&self, line: impl Into<String>) {
        self.seen.lock().push(line.into());
    }

    fn refuse(&self) -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(MethodSet::from(&self.methods[..])),
            partial_success: false,
        }
    }

    fn accept(&mut self) -> Auth {
        self.passed += 1;
        match self.passed == 1 && !self.rules.then.is_empty() {
            true => self.go_on_with(self.rules.then),
            false => {
                *self.is_in.lock() = true;
                Auth::Accept
            }
        }
    }

    fn go_on_with(&mut self, methods: &'static [MethodKind]) -> Auth {
        self.methods = methods.to_vec();
        Auth::Reject {
            proceed_with_methods: Some(MethodSet::from(methods)),
            partial_success: true,
        }
    }

    fn knows(&self, user: &str, method: MethodKind) -> bool {
        user == self.rules.user && self.methods.contains(&method)
    }

    /// What a [`Shell::Plain`] prints. `None` if the whole connection is lost.
    fn run_plainly(&mut self, typed: &str) -> Option<String> {
        let command = typed.trim_end();
        if let Some(folder) = command.strip_prefix("cd ") {
            self.folder = folder.trim_matches('\'').into();
        }
        let said = format!(
            "{command}\r\n\x1b]7;file://db-01{}\x07{PROMPT}",
            self.folder
        );
        (command != "lose").then_some(said)
    }

    /// The same for a [`Shell::Working`].
    fn run(&mut self, typed: &str) -> Option<String> {
        if typed.starts_with(" : __MT_HOOKED") {
            return Some(READY.into());
        }
        if let Some(rest) = typed.split_once("__mt=").map(|(_, rest)| rest) {
            let encoded = rest.split(';').next().unwrap_or_default();
            let script = base64::engine::general_purpose::STANDARD.decode(encoded);
            let script = String::from_utf8(script.expect("a script")).expect("text");
            if let Some(rest) = script.strip_prefix("builtin cd '") {
                let folder = rest.split("' >").next().unwrap_or_default();
                self.folder = folder.replace(r"'\''", "'");
            }
            let hooked = HOOKED.replacen("/root", &self.folder, 1);
            return Some(format!("{hooked}{PROMPT}"));
        }
        let command = typed.trim_end();
        let begun = format!(
            "{command}\r\n\x1b]9999;preexec;{command};{}\x07",
            self.folder
        );
        let output = match command.split_once(' ') {
            _ if command == "lose" => return None,
            _ if command == "wait" => return Some(begun + "waiting"),
            Some(("cd", folder)) => {
                self.folder = folder.into();
                String::new()
            }
            _ => format!("{command} is done\r\n"),
        };
        let over = format!("\x1b]9999;precmd;0;{};;root;db-01;remote\x07", self.folder);
        Some(begun + &output + &over + PROMPT)
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        self.note("gone");
    }
}

impl server::Handler for Visit {
    type Error = russh::Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        self.note(format!("user {user}"));
        Ok(self.refuse())
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        self.note(format!("password {password}"));
        let is_right = self.rules.password == Some(password);
        match is_right && self.knows(user, MethodKind::Password) {
            true => Ok(self.accept()),
            false => Ok(self.refuse()),
        }
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        self.note("key");
        let is_known = self.rules.keys.contains(offer.public_key);
        match is_known && self.knows(user, MethodKind::PublicKey) {
            true => Ok(Auth::Accept),
            false => Ok(self.refuse()),
        }
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(self.accept())
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        match response {
            None => self.answers.clear(),
            Some(lines) => {
                let lines = lines.map(|line| String::from_utf8_lossy(&line).into_owned());
                let lines: Vec<String> = lines.collect();
                self.note(format!("answer {}", lines.join(" | ")));
                self.answers.push(lines);
            }
        }
        let conversation = self.rules.conversation.clone();
        let is_known = self.knows(user, MethodKind::KeyboardInteractive);
        let turn = match conversation.filter(|_| is_known) {
            Some(conversation) => conversation(&self.answers),
            None => Turn::Refuse,
        };
        Ok(match turn {
            Turn::Ask { text, prompts } => Auth::Partial {
                name: user.to_string().into(),
                instructions: text.into(),
                prompts: prompts
                    .into_iter()
                    .map(|(prompt, is_visible)| (prompt.into(), is_visible))
                    .collect(),
            },
            Turn::LetIn => {
                *self.is_in.lock() = true;
                Auth::Accept
            }
            Turn::GoOnWith(methods) => self.go_on_with(methods),
            Turn::Refuse => self.refuse(),
        })
    }

    async fn auth_succeeded(&mut self, _session: &mut Session) -> Result<(), Self::Error> {
        self.note("logged in");
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channel = Some(channel);
        reply.accept().await;
        Ok(())
    }

    /// The way to another server through this one.
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _from_host: &str,
        _from_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.note(format!("on to {host}:{port}"));
        let port = u16::try_from(port).unwrap_or_default();
        let mut target = tokio::net::TcpStream::connect((host, port)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut target).await;
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _cols: u32,
        _rows: u32,
        _width: u32,
        _height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.note("shell");
        session.channel_success(channel)?;
        session.data(channel, self.rules.screen)?;
        match self.rules.shell {
            Shell::Over => session.close(channel),
            _ => Ok(()),
        }
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.is_with_files == Some(channel) {
            return Ok(());
        }
        let typed = String::from_utf8_lossy(data).into_owned();
        self.note(format!("typed {typed}"));
        match typed.as_str() {
            "1\r" if self.rules.screen == MENU => session.data(channel, format!("1\r\n{PROMPT}")),
            "exit\r" if self.rules.screen == MENU => {
                session.data(channel, format!("exit\r\n{MENU}"))
            }
            typed if matches!(self.rules.shell, Shell::Working | Shell::Plain) => {
                let printed = match self.rules.shell {
                    Shell::Plain => self.run_plainly(typed),
                    _ => self.run(typed),
                };
                match printed {
                    Some(printed) => session.data(channel, printed),
                    None => Err(russh::Error::Disconnect),
                }
            }
            request if request.contains("__MT_HOOKED") => session.data(channel, HOOKED),
            _ => Ok(()),
        }
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.note(format!("exec {}", String::from_utf8_lossy(command)));
        session.channel_success(channel)?;
        session.data(channel, "main\n")?;
        session.exit_status_request(channel, 0)?;
        session.eof(channel)?;
        session.close(channel)
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.note(format!("subsystem {name}"));
        let stream = self.channel.take_if(|_| self.rules.has_files);
        let Some(stream) = stream else {
            return session.channel_failure(channel);
        };
        session.channel_success(channel)?;
        self.is_with_files = Some(channel);
        russh_sftp::server::run(stream.into_stream(), Files { is_read: false }).await;
        Ok(())
    }
}

/// A home directory with a folder and a file in it, and nothing else.
struct Files {
    is_read: bool,
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn realpath(&mut self, id: u32, _path: SftpString) -> Result<Name, Self::Error> {
        let files = vec![File::dummy("/root")];
        Ok(Name { id, files })
    }

    async fn opendir(&mut self, id: u32, _path: SftpString) -> Result<Handle, Self::Error> {
        self.is_read = false;
        let handle = "dir".to_string().into();
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, _handle: SftpHandle) -> Result<Name, Self::Error> {
        if std::mem::replace(&mut self.is_read, true) {
            return Err(StatusCode::Eof);
        }
        let files = vec![
            File::new("releases", folder()),
            File::new("readme.txt", file()),
        ];
        Ok(Name { id, files })
    }

    async fn close(&mut self, id: u32, _handle: SftpHandle) -> Result<Status, Self::Error> {
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }

    async fn stat(&mut self, id: u32, _path: SftpString) -> Result<Attrs, Self::Error> {
        let attrs = folder();
        Ok(Attrs { id, attrs })
    }
}

fn folder() -> FileAttributes {
    with_mode(0o040_755)
}

fn file() -> FileAttributes {
    with_mode(0o100_644)
}

fn with_mode(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode),
        ..FileAttributes::empty()
    }
}
