//! Getting past the login of a server: what is tried in which order, and who is asked for what Tact
//! does not know.

use std::fmt;
use std::future::{Future, pending};
use std::io;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use russh::client::{AuthResult, Handle, KeyboardInteractiveAuthResponse, Prompt};
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKey, load_secret_key};
use russh::{MethodKind, MethodSet};
use tokio::io::Interest;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::{Instant, sleep};

#[cfg(unix)]
use crate::agent::connect_agent_client;
#[cfg(windows)]
use crate::agent::connect_windows_named_pipe;
use crate::client::{ClientHandler, SshConnectOptions};
use crate::profile::{SshAuthMethod, expand_tilde_path, load_secret};
use crate::totp::{generate_totp_now, load_totp_secret};
use crate::vault::load_key_passphrase;

/// How many wrong answers are put up with. JumpServer hangs up after six failures of any kind.
const MAX_REFUSALS: u8 = 3;
/// No login has this many steps, unless the server goes round in circles.
const MAX_STEPS: u8 = 12;
/// How long a server may think about an answer: an administrator may have to agree first.
const AFTER_ANSWER: Duration = Duration::from_secs(120);
/// How soon it is noticed that a server has hung up while its question is open.
const GLANCE: Duration = Duration::from_millis(300);

/// One of several ways to go on that a server offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginChoice {
    /// What has to be answered to take it.
    pub answer: String,
    pub label: String,
}

/// A line that a server wants to have filled in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginPrompt {
    pub text: String,
    /// Whether the answer may be seen while it is typed.
    pub is_visible: bool,
    pub choices: Vec<LoginChoice>,
    /// Whether something can be typed too, or only one of the choices be taken.
    pub takes_text: bool,
    /// Nothing at all is no answer to this one.
    pub is_required: bool,
}

impl LoginPrompt {
    /// What is wanted. In a terminal it is written like `[OTP Code]: `.
    pub fn label(&self) -> &str {
        let label = self.text.trim_end_matches([':', '：', '>', ' ']);
        let inside = label.strip_prefix('[').and_then(|l| l.strip_suffix(']'));
        inside.filter(|l| !l.contains(['[', ']'])).unwrap_or(label)
    }

    fn for_password() -> Self {
        Self {
            text: "密码".into(),
            is_visible: false,
            choices: Vec::new(),
            takes_text: true,
            is_required: true,
        }
    }
}

/// What a server asks before it lets the user in, and Tact cannot answer by itself.
#[derive(Debug)]
pub struct LoginQuestion {
    /// The host that asks, by the name the user has given it.
    pub host: String,
    /// What the server says about it.
    pub text: String,
    pub prompts: Vec<LoginPrompt>,
    /// The answer before this one was refused.
    pub is_retry: bool,
    /// One answer for each prompt. Dropping it gives up the login.
    pub reply: oneshot::Sender<Vec<String>>,
}

#[derive(Clone, Copy)]
enum Waiting {
    ForTheUser,
    ForTheServerSince(Instant),
}

/// Enables OS-level TCP `SO_KEEPALIVE` + `TCP_NODELAY` so NAT gateways, VPN tunnels, and stateful
/// firewalls never evict idle SSH transports or forwarded tunnel sockets.
pub(crate) fn configure_keepalive_tcp(stream: &std::net::TcpStream) {
    let _ = stream.set_nodelay(true);
    let sock = socket2::SockRef::from(stream);
    let ka = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(10));
    #[cfg(unix)]
    let ka = ka.with_retries(6);
    let _ = sock.set_tcp_keepalive(&ka);
}

/// A second view of a connection. russh does not read while it waits for an answer, so it only finds
/// out with the answer that the server has hung up.
pub(crate) struct Watch(Option<TcpStream>);

/// Default TCP dial timeout so unreachable or firewalled hosts fail fast instead of hanging for 75s+.
pub(crate) const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

impl Watch {
    pub(crate) async fn connect(host: &str, port: u16) -> io::Result<(TcpStream, Self)> {
        let tcp = tokio::time::timeout(TCP_CONNECT_TIMEOUT, TcpStream::connect((host, port)))
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("连接 {host}:{port} 超时（10s），请检查网络或防火墙"),
                )
            })??;
        let stream = tcp.into_std()?;
        configure_keepalive_tcp(&stream);
        let watched = stream.try_clone().and_then(TcpStream::from_std).ok();
        Ok((TcpStream::from_std(stream)?, Self(watched)))
    }

    /// For a connection that goes through another one.
    pub(crate) fn nothing() -> Self {
        Self(None)
    }

    async fn hung_up(&self) {
        let Some(stream) = &self.0 else {
            return pending().await;
        };
        while let Ok(ready) = stream.ready(Interest::READABLE).await {
            if ready.is_read_closed() {
                return;
            }
            sleep(GLANCE).await;
        }
    }
}

/// The way to the user for what a server asks during a login. Without it nobody is there to answer.
#[derive(Clone)]
pub struct LoginAsker {
    show: Arc<dyn Fn(LoginQuestion) + Send + Sync>,
    asks_passwords: bool,
    waiting: Arc<Mutex<Option<Waiting>>>,
}

impl fmt::Debug for LoginAsker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LoginAsker")
    }
}

impl LoginAsker {
    pub fn new(show: impl Fn(LoginQuestion) + Send + Sync + 'static) -> Self {
        Self {
            show: Arc::new(show),
            asks_passwords: false,
            waiting: Arc::default(),
        }
    }

    /// Also asks for a password that is missing or wrong. Otherwise that is the end of the login,
    /// and a new one can be started with the right password.
    pub fn for_passwords_too(self) -> Self {
        Self {
            asks_passwords: true,
            ..self
        }
    }

    /// Waits for the answers, as long as the server does.
    async fn ask(
        &self,
        handle: &Handle<ClientHandler>,
        watch: &Watch,
        host: &str,
        text: &str,
        prompts: Vec<LoginPrompt>,
        is_retry: bool,
    ) -> Result<Vec<String>, LoginError> {
        let (reply, answer) = oneshot::channel();
        *self.waiting.lock() = Some(Waiting::ForTheUser);
        (self.show)(LoginQuestion {
            host: host.to_string(),
            text: text.to_string(),
            prompts,
            is_retry,
            reply,
        });
        let closed = async {
            while !handle.is_closed() {
                sleep(GLANCE).await;
            }
        };
        let answers = tokio::select! {
            answers = answer => answers.map_err(|_| LoginError::Cancelled),
            () = closed => Err(LoginError::Disconnected),
            () = watch.hung_up() => Err(LoginError::Disconnected),
        };
        *self.waiting.lock() = Some(Waiting::ForTheServerSince(Instant::now()));
        answers
    }

    /// Until when it is worth waiting, once a question has been asked.
    fn worth_waiting_until(&self) -> Option<Instant> {
        self.waiting.lock().map(|waiting| match waiting {
            Waiting::ForTheUser => Instant::now() + Duration::from_secs(1),
            Waiting::ForTheServerSince(answered) => answered + AFTER_ANSWER,
        })
    }
}

/// Gives up on `login` if the server does not get on with it. The time the user takes to answer a
/// question does not count.
pub(crate) async fn within<T>(
    limit: Duration,
    asker: Option<&LoginAsker>,
    login: impl Future<Output = T>,
) -> Option<T> {
    tokio::pin!(login);
    let mut deadline = Instant::now() + limit;
    loop {
        tokio::select! {
            done = &mut login => return Some(done),
            () = tokio::time::sleep_until(deadline) => {
                let more = asker.and_then(LoginAsker::worth_waiting_until);
                deadline = more.filter(|until| *until > Instant::now())?;
            }
        }
    }
}

/// Why a server did not let the user in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginError {
    /// It takes a password, and there is none or the wrong one.
    NeedsPassword { was_refused: bool },
    /// It takes nothing but keys, and none of those that Tact has.
    NeedsKey,
    /// The answers to what it asked were wrong. It may have said something about that.
    AnswerRefused { said: String },
    /// It asked something, and nobody was there to answer.
    Unanswered { question: String },
    /// It takes nothing that Tact can do.
    Unsupported { methods: String },
    /// It hung up in the middle.
    Disconnected,
    /// The user did not want to answer.
    Cancelled,
}

impl fmt::Display for LoginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NeedsPassword { was_refused: true } => f.write_str("密码不对"),
            Self::NeedsPassword { was_refused: false } => f.write_str("需要输入密码"),
            Self::NeedsKey => f.write_str("服务器只接受密钥，这台电脑上的密钥都没有通过"),
            Self::AnswerRefused { said } if said.is_empty() => f.write_str("验证没有通过"),
            Self::AnswerRefused { said } => write!(f, "验证没有通过（{said}）"),
            Self::Unanswered { question } => {
                write!(f, "服务器在问「{question}」，要有人来回答")
            }
            Self::Unsupported { methods } => {
                write!(f, "服务器要求的登录方式 Tact 不支持（{methods}）")
            }
            Self::Disconnected => f.write_str("登录还没有完成，服务器就断开了连接"),
            Self::Cancelled => f.write_str("已取消登录"),
        }
    }
}

impl std::error::Error for LoginError {}

impl LoginError {
    /// Whether it would be the same the next time, unless the user does something about it.
    pub fn needs_the_user(&self) -> bool {
        !matches!(self, Self::Disconnected)
    }
}

/// Logs in as the user of the host. JumpServer is told apart, since it locks the account after a
/// few failures.
pub(crate) async fn log_in(
    handle: &mut Handle<ClientHandler>,
    watch: &Watch,
    opts: &SshConnectOptions,
    is_jumpserver: bool,
) -> Result<(), LoginError> {
    let id = &opts.profile.id;
    let mut login = Login {
        user: opts.profile.effective_ssh_user(),
        password: opts.password.clone().or_else(|| load_secret(id)),
        totp_secret: opts.totp_secret.clone().or_else(|| load_totp_secret(id)),
        is_jumpserver,
        methods: MethodSet::client_supported(),
        tried_password: false,
        tried_keys: false,
        offered_keys: Vec::new(),
        rsa_hash: None,
        asks_nothing: false,
        was_password_refused: false,
        password_prompts: Vec::new(),
        has_chosen: false,
        has_sent_code: false,
        has_answered: false,
        refusals: 0,
        was_answer_refused: false,
        said: String::new(),
        handle,
        watch,
        opts,
    };
    let mut progress = login.start().await?;
    for _ in 0..MAX_REFUSALS {
        let done = login.run_from(progress).await;
        let asker = opts.asker.as_ref().filter(|asker| asker.asks_passwords);
        let (Err(LoginError::NeedsPassword { was_refused }), Some(asker)) = (&done, asker) else {
            return done;
        };
        let host = &opts.profile.name;
        let prompts = vec![LoginPrompt::for_password()];
        let typed = asker.ask(login.handle, login.watch, host, "", prompts, *was_refused);
        let next_pw = typed.await?.into_iter().next();
        login.retry_with_password(next_pw);
        progress = Progress::Refused;
    }
    login.run_from(progress).await
}

/// What came of one attempt.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    LoggedIn,
    /// It was right, but the server wants something more.
    Accepted,
    Refused,
}

#[derive(Clone, Copy)]
enum Step {
    Password,
    Keys,
    Questions,
}

struct Login<'a> {
    handle: &'a mut Handle<ClientHandler>,
    watch: &'a Watch,
    opts: &'a SshConnectOptions,
    user: String,
    password: Option<String>,
    totp_secret: Option<String>,
    is_jumpserver: bool,
    /// What the server takes as the next step.
    methods: MethodSet,
    tried_password: bool,
    tried_keys: bool,
    offered_keys: Vec<PublicKey>,
    /// How RSA keys have to be used here, once that is known.
    rsa_hash: Option<Option<HashAlg>>,
    /// It says that it asks questions, but then it refuses without any.
    asks_nothing: bool,
    was_password_refused: bool,
    /// Prompts that got the known password. Whoever asks the same again did not like it.
    password_prompts: Vec<String>,
    has_chosen: bool,
    has_sent_code: bool,
    /// The user was there and has answered something.
    has_answered: bool,
    refusals: u8,
    /// The user has not been told yet that an answer was wrong.
    was_answer_refused: bool,
    /// What the server has said since the last answer.
    said: String,
}

impl Login<'_> {
    /// Everybody asks `none` once per connection to learn which auth methods the server accepts.
    async fn start(&mut self) -> Result<Progress, LoginError> {
        let asked = self.handle.authenticate_none(&self.user).await;
        self.note(asked).await
    }

    /// Reset password-attempt state for a user-supplied retry on the same SSH handle without
    /// repeating `authenticate_none` or re-offering already-rejected keys (which would otherwise
    /// exceed OpenSSH's default `MaxAuthTries 6`).
    fn retry_with_password(&mut self, password: Option<String>) {
        self.password = password;
        self.tried_password = false;
        self.was_password_refused = false;
        self.password_prompts.clear();
        self.refusals = 0;
        self.was_answer_refused = false;
        self.asks_nothing = false;
        self.has_answered = false;
        self.has_chosen = false;
        self.has_sent_code = false;
        self.said.clear();
    }

    async fn run_from(&mut self, mut progress: Progress) -> Result<(), LoginError> {
        for _ in 0..MAX_STEPS {
            if progress == Progress::LoggedIn {
                return Ok(());
            }
            progress = match self.next_step() {
                Some(Step::Password) => self.send_password().await?,
                Some(Step::Keys) => self.offer_keys().await?,
                Some(Step::Questions) => self.answer_questions().await?,
                None => break,
            };
        }
        match progress {
            Progress::LoggedIn => Ok(()),
            Progress::Accepted | Progress::Refused => Err(self.what_is_missing()),
        }
    }

    fn next_step(&self) -> Option<Step> {
        let password = self.takes(MethodKind::Password) && !self.tried_password;
        let password = (password && self.password.is_some()).then_some(Step::Password);
        // JumpServer takes a key it does not know for a failed login, and locks the account after a
        // few of those. One failure is enough.
        let may_offer = !self.is_jumpserver || !self.was_password_refused;
        let keys = self.takes(MethodKind::PublicKey) && !self.tried_keys && may_offer;
        let keys = keys.then_some(Step::Keys);
        let first = match self.is_jumpserver || self.opts.password.is_some() {
            true => password.or(keys),
            false => keys.or(password),
        };
        // What was wrong once does not get better, unless the user has a better answer.
        let may_try = match self.opts.asker {
            Some(_) if !self.has_only_sent_password() => self.refusals < MAX_REFUSALS,
            _ => self.refusals == 0,
        };
        let questions = self.takes(MethodKind::KeyboardInteractive) && !self.asks_nothing;
        first.or((questions && may_try).then_some(Step::Questions))
    }

    fn takes(&self, method: MethodKind) -> bool {
        self.methods.contains(&method)
    }

    async fn note<E>(&mut self, result: Result<AuthResult, E>) -> Result<Progress, LoginError> {
        match result {
            Ok(AuthResult::Success) => Ok(Progress::LoggedIn),
            Ok(AuthResult::Failure {
                remaining_methods,
                partial_success,
            }) => Ok(self.note_failure(remaining_methods, partial_success)),
            Err(_) => {
                // It takes a moment until a connection that has ended is known to be closed.
                sleep(Duration::from_millis(50)).await;
                match self.handle.is_closed() {
                    true => Err(self.hung_up()),
                    // The agent did not want to use a key, for example.
                    false => Ok(Progress::Refused),
                }
            }
        }
    }

    fn note_failure(&mut self, methods: MethodSet, was_right: bool) -> Progress {
        self.methods = methods;
        if !was_right {
            return Progress::Refused;
        }
        // The next step may be of the same kind: two keys, for example.
        self.tried_password = false;
        self.tried_keys = false;
        self.asks_nothing = false;
        self.was_password_refused = false;
        self.password_prompts.clear();
        self.has_sent_code = false;
        self.has_answered = false;
        self.refusals = 0;
        Progress::Accepted
    }

    /// Some servers hang up after a few keys that they do not know. A password is still worth a try.
    fn hung_up(&self) -> LoginError {
        let has_password = self.tried_password || self.password.is_some();
        match self.offered_keys.is_empty() || has_password {
            true => LoginError::Disconnected,
            false => LoginError::NeedsPassword { was_refused: false },
        }
    }

    async fn send_password(&mut self) -> Result<Progress, LoginError> {
        self.tried_password = true;
        let password = self.password.clone().unwrap_or_default();
        let sent = self.handle.authenticate_password(&self.user, password);
        let sent = sent.await;
        let progress = self.note(sent).await?;
        self.was_password_refused = progress == Progress::Refused;
        Ok(progress)
    }

    // ---------------------------------------------------------------------------------------------
    // Keys
    // ---------------------------------------------------------------------------------------------

    /// Offers one key after the other until one of them is right.
    async fn offer_keys(&mut self) -> Result<Progress, LoginError> {
        self.tried_keys = true;
        let auth = &self.opts.profile.auth;
        if matches!(auth, SshAuthMethod::Auto | SshAuthMethod::Agent) {
            let progress = self.offer_agent_keys().await?;
            if progress != Progress::Refused {
                return Ok(progress);
            }
        }
        if matches!(auth, SshAuthMethod::Auto | SshAuthMethod::PrivateKey) {
            return self.offer_key_files().await;
        }
        Ok(Progress::Refused)
    }

    #[cfg(unix)]
    async fn offer_agent_keys(&mut self) -> Result<Progress, LoginError> {
        match connect_agent_client(self.opts.agent_socket.as_deref()).await {
            Ok((_, agent)) => self.offer_keys_of(agent).await,
            Err(_) => Ok(Progress::Refused),
        }
    }

    #[cfg(windows)]
    async fn offer_agent_keys(&mut self) -> Result<Progress, LoginError> {
        let socket = self.opts.agent_socket.as_deref();
        let is_pageant = socket.is_some_and(|name| name.trim().eq_ignore_ascii_case("pageant"));
        if !is_pageant && let Ok((_, agent)) = connect_windows_named_pipe(socket).await {
            let progress = self.offer_keys_of(agent).await?;
            if progress != Progress::Refused {
                return Ok(progress);
            }
        }
        match AgentClient::connect_pageant().await {
            Ok(agent) => self.offer_keys_of(agent).await,
            Err(_) => Ok(Progress::Refused),
        }
    }

    async fn offer_keys_of<S>(&mut self, mut agent: AgentClient<S>) -> Result<Progress, LoginError>
    where
        S: AgentStream + Unpin + Send,
    {
        for identity in agent.request_identities().await.unwrap_or_default() {
            let key = identity.public_key().into_owned();
            if !self.may_offer(&key) {
                continue;
            }
            let hash = self.hash_for(&key).await;
            let offered = self
                .handle
                .authenticate_publickey_with(&self.user, key, hash, &mut agent)
                .await;
            let progress = self.note(offered).await?;
            if progress != Progress::Refused {
                return Ok(progress);
            }
        }
        Ok(Progress::Refused)
    }

    async fn offer_key_files(&mut self) -> Result<Progress, LoginError> {
        let files = match (&self.opts.profile.identity_file, dirs::home_dir()) {
            (Some(file), _) => vec![expand_tilde_path(file)],
            (None, Some(home)) => ["id_ed25519", "id_ecdsa", "id_rsa"]
                .map(|name| home.join(".ssh").join(name))
                .to_vec(),
            (None, None) => Vec::new(),
        };
        for file in files.into_iter().filter(|file| file.exists()) {
            let given = self.opts.passphrase.clone();
            let given = given.filter(|text| !text.is_empty());
            let passphrase = given.or_else(|| load_key_passphrase(&file));
            let Ok(key) = load_secret_key(&file, passphrase.as_deref()) else {
                continue;
            };
            if !self.may_offer(key.public_key()) {
                continue;
            }
            let hash = self.hash_for(key.public_key()).await;
            let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
            let offered = self.handle.authenticate_publickey(&self.user, key).await;
            let progress = self.note(offered).await?;
            if progress != Progress::Refused {
                return Ok(progress);
            }
        }
        Ok(Progress::Refused)
    }

    /// Every key is offered once. JumpServer only gets a few of those that nobody has chosen for
    /// it, and a single one if nobody has asked for this login.
    fn may_offer(&mut self, key: &PublicKey) -> bool {
        let is_chosen = self.opts.profile.auth != SshAuthMethod::Auto;
        let max = match (self.is_jumpserver, self.opts.asker.is_some()) {
            (true, false) => 1,
            (true, true) if !is_chosen => 3,
            _ => usize::MAX,
        };
        let is_new = self.offered_keys.len() < max && !self.offered_keys.contains(key);
        let may_offer = is_new && self.takes(MethodKind::PublicKey);
        if may_offer {
            self.offered_keys.push(key.clone());
        }
        may_offer
    }

    /// Some servers no longer take RSA keys the old way. Finding out may take a second.
    async fn hash_for(&mut self, key: &PublicKey) -> Option<HashAlg> {
        if !key.algorithm().is_rsa() {
            return None;
        }
        if self.rsa_hash.is_none() {
            let supported = self.handle.best_supported_rsa_hash().await;
            self.rsa_hash = Some(supported.ok().flatten().flatten());
        }
        self.rsa_hash.flatten()
    }

    // ---------------------------------------------------------------------------------------------
    // Questions
    // ---------------------------------------------------------------------------------------------

    /// Goes through what the server asks until it has made up its mind.
    async fn answer_questions(&mut self) -> Result<Progress, LoginError> {
        let mut silent_rounds = 0;
        let mut has_asked = false;
        let start = self
            .handle
            .authenticate_keyboard_interactive_start(&self.user, None::<String>);
        let mut response = start.await;
        loop {
            let (text, prompts) = match response {
                Ok(KeyboardInteractiveAuthResponse::Success) => return Ok(Progress::LoggedIn),
                Ok(KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods,
                    partial_success,
                }) => {
                    let progress = self.note_failure(remaining_methods, partial_success);
                    if progress == Progress::Refused && has_asked {
                        self.refusals += 1;
                        self.was_answer_refused = true;
                        self.was_password_refused = self.has_only_sent_password();
                    } else if progress == Progress::Refused {
                        self.asks_nothing = true;
                    }
                    return Ok(progress);
                }
                Ok(KeyboardInteractiveAuthResponse::InfoRequest {
                    instructions,
                    prompts,
                    ..
                }) => (readable(&instructions), prompts),
                Err(_) => return Err(LoginError::Disconnected),
            };
            let text = text.trim();
            if !text.is_empty() && !self.said.ends_with(text) {
                if !self.said.is_empty() {
                    self.said.push('\n');
                }
                self.said.push_str(text);
            }
            let answers = if prompts.is_empty() {
                // It only wanted to say something.
                silent_rounds += 1;
                if silent_rounds > MAX_STEPS {
                    return Err(self.what_is_missing());
                }
                Vec::new()
            } else {
                has_asked = true;
                self.answers_to(prompts).await?
            };
            let answer = self
                .handle
                .authenticate_keyboard_interactive_respond(answers);
            response = answer.await;
        }
    }

    /// One answer for each prompt. The user is only asked for what Tact does not know.
    async fn answers_to(&mut self, prompts: Vec<Prompt>) -> Result<Vec<String>, LoginError> {
        let said = std::mem::take(&mut self.said);
        let mut answers = Vec::with_capacity(prompts.len());
        let mut open = Vec::new();
        for prompt in &prompts {
            let (wanted, text) = Wanted::of(&said, &readable(&prompt.prompt));
            let known = self.known_answer(&wanted, &text, &said)?;
            if known.is_none() {
                // Some servers also take a code in the place of a choice.
                let takes_text =
                    !matches!(wanted, Wanted::Choice(_)) || Wanted::of_line(&text) == Wanted::Code;
                open.push(LoginPrompt {
                    text,
                    is_visible: prompt.echo,
                    is_required: wanted != Wanted::Other,
                    choices: match wanted {
                        Wanted::Choice(choices) => choices,
                        Wanted::Password | Wanted::Code | Wanted::Other => Vec::new(),
                    },
                    takes_text,
                });
            }
            answers.push(known);
        }
        if !open.is_empty() {
            let mut typed = self.ask_the_user(&said, open).await?.into_iter();
            for answer in answers.iter_mut().filter(|answer| answer.is_none()) {
                *answer = typed.next();
            }
        }
        Ok(answers.into_iter().map(Option::unwrap_or_default).collect())
    }

    /// The answer, if it is a password or a code that has been saved for this host.
    fn known_answer(
        &mut self,
        wanted: &Wanted,
        prompt: &str,
        said: &str,
    ) -> Result<Option<String>, LoginError> {
        match wanted {
            Wanted::Password => {
                let is_first = self.password_prompts.is_empty();
                let is_again = self.password_prompts.iter().any(|asked| asked == prompt);
                match self.password.clone() {
                    Some(password) if is_first => {
                        self.password_prompts.push(prompt.to_string());
                        Ok(Some(password))
                    }
                    Some(_) if is_again && self.has_only_sent_password() => {
                        Err(LoginError::NeedsPassword { was_refused: true })
                    }
                    // Another password, or it is not clear what was wrong.
                    Some(_) => Ok(None),
                    None => Err(LoginError::NeedsPassword { was_refused: false }),
                }
            }
            Wanted::Code if !is_sent_to_the_user(&format!("{said} {prompt}")) => {
                let secret = self.totp_secret.take();
                let code = secret.and_then(|secret| generate_totp_now(&secret).ok());
                self.has_sent_code |= code.is_some();
                Ok(code.map(|(code, _)| code))
            }
            Wanted::Choice(choices) if self.totp_secret.is_some() && !self.has_chosen => {
                let chosen = choice_of_an_app(choices);
                self.has_chosen |= chosen.is_some();
                Ok(chosen.map(|choice| choice.answer.clone()))
            }
            Wanted::Code | Wanted::Choice(_) | Wanted::Other => Ok(None),
        }
    }

    async fn ask_the_user(
        &mut self,
        said: &str,
        prompts: Vec<LoginPrompt>,
    ) -> Result<Vec<String>, LoginError> {
        let opts = self.opts;
        let Some(asker) = &opts.asker else {
            let asked = prompts.iter().map(LoginPrompt::label);
            return Err(LoginError::Unanswered {
                question: asked.collect::<Vec<_>>().join(" "),
            });
        };
        let is_retry = std::mem::take(&mut self.was_answer_refused);
        let host = &opts.profile.name;
        let asked = asker.ask(self.handle, self.watch, host, said, prompts, is_retry);
        let answers = asked.await?;
        self.has_answered = true;
        Ok(answers)
    }

    fn has_only_sent_password(&self) -> bool {
        !self.password_prompts.is_empty() && !self.has_sent_code && !self.has_answered
    }

    /// Nothing is left to try.
    fn what_is_missing(&self) -> LoginError {
        if self.was_password_refused {
            return LoginError::NeedsPassword { was_refused: true };
        }
        if self.refusals > 0 {
            return LoginError::AnswerRefused {
                said: self.said.clone(),
            };
        }
        if self.takes(MethodKind::Password) {
            return LoginError::NeedsPassword { was_refused: false };
        }
        if self.takes(MethodKind::PublicKey) {
            return LoginError::NeedsKey;
        }
        let methods = self.methods.iter().map(String::from);
        LoginError::Unsupported {
            methods: methods.collect::<Vec<_>>().join("、"),
        }
    }
}

// -------------------------------------------------------------------------------------------------
// What a prompt is about
// -------------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
enum Wanted {
    /// The password of the account.
    Password,
    /// A code that is only good for this login.
    Code,
    Choice(Vec<LoginChoice>),
    Other,
}

impl Wanted {
    /// Also returns the prompt without the choices that were listed in it.
    fn of(said: &str, prompt: &str) -> (Self, String) {
        let (choices, rest) = choices_in(prompt);
        if choices.len() > 1 {
            return (Self::Choice(choices), rest);
        }
        let prompt = prompt.trim().to_string();
        let wanted = Self::of_line(&prompt);
        let (choices, _) = choices_in(said);
        if wanted == Self::Other && choices.len() > 1 {
            return (Self::Choice(choices), prompt);
        }
        (wanted, prompt)
    }

    fn of_line(prompt: &str) -> Self {
        // The names of users and hosts mean nothing.
        let words = prompt.split_whitespace().filter(|word| !word.contains('@'));
        let mut text = words.collect::<Vec<_>>().join(" ").to_lowercase();
        let is_code = contains_any(&text, CODE_WORDS);
        // These are codes too, whatever they are called.
        for name in CODES_CALLED_PASSWORDS {
            text = text.replace(name, "");
        }
        let is_password = contains_any(&text, &["password", "passwd", "密码", "口令"]);
        match (is_code, is_password) {
            (true, false) => Self::Code,
            (false, true) if !is_about_a_change(&text) => Self::Password,
            // Both in one line, or something that only the user can know.
            _ => Self::Other,
        }
    }
}

const CODE_WORDS: &[&str] = &[
    "code",
    "otp",
    "mfa",
    "2fa",
    "one-time",
    "one time",
    "token",
    "authenticator",
    "验证码",
    "动态",
    "一次性",
    "令牌",
    "二次验证",
    "两步验证",
    "双因素",
    "双因子",
];

const CODES_CALLED_PASSWORDS: &[&str] = &[
    "one-time password",
    "one time password",
    "otp password",
    "动态密码",
    "动态口令",
    "一次性密码",
    "一次性口令",
];

/// What a server sends is meant for a terminal, and is shown in a dialog.
fn readable(text: &str) -> String {
    let text = term_core::without_escapes(text);
    let text = text.chars().map(|c| if c == '\t' { ' ' } else { c });
    text.filter(|&c| c == '\n' || !c.is_control()).collect()
}

fn contains_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

/// Whether a password has to be changed. Which one is wanted then is for the user to say.
fn is_about_a_change(text: &str) -> bool {
    let mut words = text.split(|c: char| !c.is_alphanumeric());
    let changes = ["new", "retype", "again", "change", "current", "old"];
    words.any(|word| changes.contains(&word))
        || contains_any(
            text,
            &["新", "旧", "原密码", "当前", "再次", "再输", "重新", "确认"],
        )
}

/// Whether the code comes in a message. The one of an app would be wrong then.
fn is_sent_to_the_user(text: &str) -> bool {
    let ways = [
        "sms",
        "mail",
        "text message",
        "phone call",
        "短信",
        "邮件",
        "邮箱",
        "手机验证码",
        "语音",
        "电话",
    ];
    contains_any(&text.to_lowercase(), &ways)
}

/// The way to log in with the code of an app, if it is clear which one that is.
fn choice_of_an_app(choices: &[LoginChoice]) -> Option<&LoginChoice> {
    let is_plain =
        |choice: &&LoginChoice| ["otp", "totp"].contains(&choice.label.to_lowercase().as_str());
    let is_similar = |choice: &&LoginChoice| {
        let label = choice.label.to_lowercase();
        contains_any(&label, &["otp", "authenticator", "动态", "验证器"])
            && !is_sent_to_the_user(&label)
    };
    let mut similar = choices.iter().filter(is_similar);
    choices
        .iter()
        .find(is_plain)
        .or(match (similar.next(), similar.next()) {
            (Some(choice), None) => Some(choice),
            _ => None,
        })
}

/// The numbered lines of a text, like `1. OTP`, and what is left without them.
fn choices_in(text: &str) -> (Vec<LoginChoice>, String) {
    let mut choices: Vec<LoginChoice> = Vec::new();
    let mut rest = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let found = numbered(line);
        match found.filter(|choice| choice.answer == (choices.len() + 1).to_string()) {
            Some(choice) => choices.push(choice),
            None => rest.push(line),
        }
    }
    (choices, rest.join("\n"))
}

fn numbered(line: &str) -> Option<LoginChoice> {
    let line = line.trim_start_matches(['[', '(']);
    let digits = line.find(|c: char| !c.is_ascii_digit())?;
    let (answer, label) = line.split_at(digits);
    let label = label.strip_prefix(['.', ')', ']', ':', '、'])?.trim();
    (!answer.is_empty() && !label.is_empty()).then(|| LoginChoice {
        answer: answer.to_string(),
        label: label.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_can_be_shown_as_a_label() {
        let labels = [
            ("[OTP Code]: ", "OTP Code"),
            ("验证码：", "验证码"),
            ("Option> ", "Option"),
            ("Continue [Y/n]? :", "Continue [Y/n]?"),
            ("[a] or [b]:", "[a] or [b]"),
            (": ", ""),
        ];
        for (text, label) in labels {
            let mut prompt = LoginPrompt::for_password();
            prompt.text = text.into();
            assert_eq!(prompt.label(), label, "{text:?}");
        }
    }

    #[test]
    fn what_a_server_says_is_only_text() {
        let coloured = "\x1b[1;31mPlease\tEnter\x1b[0m\r\nMFA Code\x07\x08: ";
        assert_eq!(readable(coloured), "Please Enter\nMFA Code: ");
        assert_eq!(readable("\x1b]0;title\x07验证码："), "验证码：");
    }

    #[test]
    fn a_prompt_says_what_it_wants() {
        let passwords = [
            "Password: ",
            "li@web's password: ",
            "(li@10.0.0.5) Password for li@otp.example.com:",
            "密码：",
            "请输入登录口令",
        ];
        let codes = [
            "[OTP Code]: ",
            "[SMS Code]: ",
            "Verification code: ",
            "One-time password (OATH) for `li': ",
            "Enter MFA token",
            "请输入动态口令",
            "短信验证码：",
        ];
        let others = [
            "Password & verification code: ",
            "New password: ",
            "Retype new UNIX password: ",
            "(current) UNIX password: ",
            "请输入新密码",
            "Do you want to continue [Y/n]? : ",
            "exit now",
        ];
        let of = |prompt: &str| Wanted::of("", prompt).0;
        assert!(passwords.iter().all(|text| of(text) == Wanted::Password));
        assert!(codes.iter().all(|text| of(text) == Wanted::Code));
        assert!(others.iter().all(|text| of(text) == Wanted::Other));
    }

    #[test]
    fn choices_are_found_in_what_the_server_says() {
        let labels = |wanted: Wanted| match wanted {
            Wanted::Choice(choices) => choices
                .into_iter()
                .map(|choice| format!("{}={}", choice.answer, choice.label))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        // JumpServer
        let (wanted, rest) = Wanted::of("Please Select MFA Option", "\n1. OTP\n2. SMS\nOption> ");
        assert_eq!(rest, "Option>");
        assert_eq!(labels(wanted), ["1=OTP", "2=SMS"]);
        // Duo, which takes a code at the same place
        let duo = "Duo two-factor login for li\n\nEnter a passcode or select one of the following \
                   options:\n\n 1. Duo Push to XXX-1234\n 2. SMS passcodes to XXX-1234\n\n\
                   Passcode or option (1-2): ";
        let (wanted, rest) = Wanted::of("", duo);
        assert!(rest.ends_with("Passcode or option (1-2):"));
        assert_eq!(Wanted::of_line(&rest), Wanted::Code);
        let expected = ["1=Duo Push to XXX-1234", "2=SMS passcodes to XXX-1234"];
        assert_eq!(labels(wanted), expected);
        // In front of the prompt
        let (wanted, rest) = Wanted::of("[1] 短信\n[2] 动态口令", "请选择: ");
        assert_eq!((labels(wanted).len(), rest.as_str()), (2, "请选择:"));
        // One number does not make a choice.
        let (wanted, _) = Wanted::of("1. Read the rules", "Verification code: ");
        assert_eq!(wanted, Wanted::Code);
    }

    #[test]
    fn a_saved_secret_only_takes_what_is_made_for_it() {
        let choice = |labels: &[&str]| {
            let choices = (1..).zip(labels).map(|(at, label)| LoginChoice {
                answer: at.to_string(),
                label: label.to_string(),
            });
            let choices: Vec<LoginChoice> = choices.collect();
            choice_of_an_app(&choices).map(|choice| choice.answer.clone())
        };
        assert_eq!(choice(&["SMS", "OTP"]).as_deref(), Some("2"));
        assert_eq!(choice(&["OTP_RADIUS", "OTP"]).as_deref(), Some("2"));
        assert_eq!(choice(&["短信", "动态口令"]).as_deref(), Some("2"));
        assert_eq!(choice(&["SMS OTP", "Email OTP"]), None);
        assert_eq!(
            choice(&["Google Authenticator", "Other Authenticator"]),
            None
        );
        assert_eq!(choice(&["SMS", "Face"]), None);
    }

    #[tokio::test]
    async fn the_clock_stands_still_while_the_user_thinks() {
        let limit = Duration::from_millis(100);
        let login = || sleep(Duration::from_millis(300));
        assert!(within(limit, None, login()).await.is_none());
        let asker = LoginAsker::new(|_| {});
        assert!(within(limit, Some(&asker), login()).await.is_none());
        *asker.waiting.lock() = Some(Waiting::ForTheUser);
        assert!(within(limit, Some(&asker), login()).await.is_some());
        *asker.waiting.lock() = Some(Waiting::ForTheServerSince(Instant::now()));
        assert!(within(limit, Some(&asker), login()).await.is_some());
    }
}
