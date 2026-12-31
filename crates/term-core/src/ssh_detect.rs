/// Parsed target info from a user-typed interactive `ssh ...` command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSshCommand {
    pub raw_target: String,
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
    pub forward_agent: bool,
}

/// Parse an interactive `ssh ...` command line.
/// Returns `None` if it is not an SSH command or if it's non-interactive (e.g. `-T`, `-N`, or has a remote command).
pub fn parse_interactive_ssh_command(command: &str) -> Option<ParsedSshCommand> {
    parse_ssh_command_inner(command, false)
}

/// Parse a standalone interactive `ssh ...` command that Tact can connect natively via its
/// built-in multiplexed SSH engine (one connection for Shell + SFTP + remote completion + HUD,
/// never asking for a second SFTP password).
///
/// Returns `None` for shell pipelines/chains, explicit `command ssh` / `sudo ssh` bypasses,
/// non-interactive remote commands (`ssh host ls`), or OpenSSH-only flags (`-L`, `-R`, `-D`,
/// `-F`, `-o`, `-v`, `-S`, `-M`, `-X`, `-Y`, etc.) so those continue passing through to the
/// local OpenSSH binary unchanged.
pub fn parse_native_ssh_command(command: &str) -> Option<ParsedSshCommand> {
    let trimmed = command.trim();
    if trimmed.is_empty()
        || trimmed.contains(['|', '&', ';', '\n', '>', '<', '`'])
        || trimmed.contains("$(")
        || trimmed.starts_with("command ")
        || trimmed.starts_with("sudo ")
    {
        return None;
    }
    parse_ssh_command_inner(trimmed, true)
}

fn parse_ssh_command_inner(command: &str, native_only: bool) -> Option<ParsedSshCommand> {
    let trimmed = command.trim();
    let trimmed = if native_only {
        trimmed
    } else {
        trimmed
            .strip_prefix("command ")
            .or_else(|| trimmed.strip_prefix("sudo "))
            .unwrap_or(trimmed)
            .trim()
    };

    let tokens = split_simple_words(trimmed);
    if !matches!(tokens.first()?.as_str(), "ssh" | "ssh.exe") {
        return None;
    }

    let mut host_token: Option<String> = None;
    let mut user_flag: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut identity_file: Option<String> = None;
    let mut proxy_jump: Option<String> = None;
    let mut forward_agent = false;

    let mut i = 1;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        match tok {
            "-T" | "-N" | "-W" | "-O" | "-V" | "-G" => return None,
            "-p" => {
                i += 1;
                port = Some(tokens.get(i)?.parse::<u16>().ok().filter(|&p| p > 0)?);
            }
            "-l" => {
                i += 1;
                user_flag = Some(tokens.get(i)?.clone());
            }
            "-i" => {
                i += 1;
                identity_file = Some(tokens.get(i)?.clone());
            }
            "-J" => {
                i += 1;
                proxy_jump = Some(tokens.get(i)?.clone());
            }
            "-A" => {
                forward_agent = true;
            }
            "-4" | "-6" | "-C" | "-t" | "-tt" | "-q" => {}
            "-B" | "-b" | "-c" | "-D" | "-E" | "-e" | "-F" | "-I" | "-L" | "-m" | "-o" | "-P"
            | "-Q" | "-R" | "-S" | "-w" => {
                if native_only {
                    return None;
                }
                i += 1;
            }
            arg if arg.starts_with("-p") && arg.len() > 2 && arg[2..].chars().all(|c| c.is_ascii_digit()) => {
                port = Some(arg[2..].parse::<u16>().ok().filter(|&p| p > 0)?);
            }
            arg if arg.starts_with('-') => {
                if native_only {
                    return None;
                }
            }
            pos => {
                // Second positional arg means non-interactive remote command execution (`ssh host ls`).
                if host_token.is_some() {
                    return None;
                }
                host_token = Some(pos.to_string());
            }
        }
        i += 1;
    }

    let raw_target = host_token?;
    // The name of a user can have an `@` in it itself, as with a jump server.
    let (user_from_target, host) = if let Some((u, h)) = raw_target.rsplit_once('@') {
        (Some(u.to_string()), h.to_string())
    } else {
        (None, raw_target.clone())
    };
    if host.is_empty() {
        return None;
    }

    Some(ParsedSshCommand {
        raw_target,
        user: user_flag.or(user_from_target),
        host,
        port,
        identity_file,
        proxy_jump,
        forward_agent,
    })
}

/// What `ssh` would be told about an address: `user@host`, `host:port`, or the whole command. A
/// name on its own could be anything, so it has to have a user, a port or a dot in it.
pub fn parse_ssh_address(text: &str) -> Option<ParsedSshCommand> {
    let text = text.trim();
    if text.starts_with("ssh ") {
        return parse_interactive_ssh_command(text);
    }
    let (user, place) = match text.rsplit_once('@') {
        Some((user, place)) => (Some(user), place),
        None => (None, text),
    };
    let (host, port) = match place.strip_prefix('[') {
        // An address like `[::1]:22` has colons of its own.
        Some(rest) => {
            let (host, port) = rest.split_once(']')?;
            (host, port.strip_prefix(':').filter(|port| !port.is_empty()))
        }
        None => match place.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (place, None),
        },
    };
    let port = match port {
        Some(port) => Some(port.parse::<u16>().ok().filter(|port| *port > 0)?),
        None => None,
    };
    let is_name = |text: &str, others: &str| {
        !text.is_empty()
            && !text.starts_with('-')
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || others.contains(c))
    };
    let is_v6 = host.parse::<std::net::Ipv6Addr>().is_ok();
    let is_host = is_v6 || is_name(host, "-._") && !host.starts_with('.') && !host.ends_with('.');
    let is_user = user.is_none_or(|user| is_name(user, "-._@+$"));
    let is_meant = user.is_some() || port.is_some() || is_v6 || host.contains('.');
    (is_host && is_user && is_meant).then(|| ParsedSshCommand {
        raw_target: match user {
            Some(user) => format!("{user}@{host}"),
            None => host.to_string(),
        },
        user: user.map(str::to_string),
        host: host.to_string(),
        port,
        identity_file: None,
        proxy_jump: None,
        forward_agent: false,
    })
}

/// Also detect interactive local/container subshells (`sudo -i`, `sudo -s`, `su`, `docker exec -it ...`).
pub fn is_warpifiable_subshell_command(command: &str) -> bool {
    if parse_interactive_ssh_command(command).is_some() {
        return true;
    }
    let tokens = split_simple_words(command.trim());
    let Some(first) = tokens.first().map(String::as_str) else {
        return false;
    };
    match first {
        "su" | "bash" | "zsh" => !tokens.iter().any(|t| t == "-c"),
        "wsl" | "wsl.exe" => !tokens.iter().any(|t| {
            matches!(
                t.as_str(),
                "-e" | "--exec"
                    | "--"
                    | "-c"
                    | "-l"
                    | "--list"
                    | "--status"
                    | "-v"
                    | "--version"
                    | "-h"
                    | "--help"
                    | "--shutdown"
                    | "-t"
                    | "--terminate"
                    | "--unregister"
                    | "--import"
                    | "--export"
                    | "--install"
                    | "--update"
                    | "--set-version"
                    | "--set-default"
            )
        }),
        "sudo" => tokens
            .iter()
            .any(|t| matches!(t.as_str(), "-i" | "-s" | "su" | "bash" | "zsh")),
        "docker" | "podman" => {
            tokens.get(1).map(String::as_str) == Some("exec")
                && tokens
                    .iter()
                    .any(|t| t == "-it" || t == "-ti" || t == "-t" || t == "--tty")
        }
        "kubectl" => {
            tokens.get(1).map(String::as_str) == Some("exec")
                && tokens.iter().any(|t| t == "-it" || t == "-ti" || t == "-t")
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginPromptState {
    /// Waiting on password, passphrase, 2FA, or host-key yes/no confirmation.
    Authenticating,
    /// Remote shell prompt is visible and ready to receive our bootstrap hook!
    ShellPromptReady,
    /// JumpServer has listed its hosts, and one of them is to be chosen.
    Menu,
    /// Still printing MOTD / connecting / unknown output.
    Pending,
}

/// Inspect plain (ANSI-stripped) output of a running SSH/subshell block to decide
/// whether a remote interactive shell prompt is ready for automatic Warpify hook injection.
pub fn inspect_ssh_login_output(output: &str) -> LoginPromptState {
    let plain_output = without_escapes(output);
    let last_line = plain_output
        .lines()
        .rev()
        // What stands in front of a carriage return has been written over.
        .filter_map(|line| line.trim_end().rsplit('\r').next())
        .find(|line| !line.trim().is_empty());

    let Some(line) = last_line else {
        return LoginPromptState::Pending;
    };

    if is_menu_prompt(line) {
        return LoginPromptState::Menu;
    }
    let lower = line.to_lowercase();
    if lower.contains("password")
        || lower.contains("passphrase")
        || lower.contains("yes/no")
        || lower.contains("(yes/no")
        || lower.contains("verification code")
        || lower.contains("one-time")
        || lower.contains("confirm user presence")
        || lower.starts_with("enter ")
        || lower.starts_with("are you sure")
        || lower.ends_with("password:")
    {
        return LoginPromptState::Authenticating;
    }

    // Standard Unix shell prompt endings (note: plain_output trims trailing space!).
    // Examples:
    // - `root@ubuntu:~#`
    // - `ubuntu@ip-10-0-0-1:~$`
    // - `[root@centos ~]#`
    // - `zsh%`
    // - `~ ❯` / `➜ ~`
    // Guard against percentages like Ubuntu MOTD `Swap usage: 0%` / `Memory usage: 44%`.
    let trimmed = line.trim();
    let ends_with_zsh_prompt = trimmed
        .strip_suffix('%')
        .is_some_and(|before| !before.chars().last().is_some_and(|c| c.is_ascii_digit()));
    if trimmed.ends_with('#')
        || trimmed.ends_with('$')
        || ends_with_zsh_prompt
        || trimmed.ends_with('❯')
        || trimmed.ends_with('➜')
        || trimmed.starts_with("➜ ")
        || trimmed.ends_with('»')
        || trimmed.ends_with('λ')
    {
        // Guard against Ubuntu MOTD comments/markdown lines starting with `# ` or `* `
        if !trimmed.starts_with('*')
            && !trimmed.starts_with("http")
            && !trimmed.starts_with("=>")
            && !trimmed.starts_with("---")
        {
            return LoginPromptState::ShellPromptReady;
        }
    }

    LoginPromptState::Pending
}

/// What JumpServer's menu asks with. Older versions have some of these in brackets.
const MENU_PROMPTS: &[&str] = &[
    "Opt", "Asset", "Host", "K8S", "DB", "Protocol", "Account", "ID",
];

/// Whether the line belongs to the menu, with or without something typed after its prompt.
fn is_menu_prompt(line: &str) -> bool {
    line.split_once('>').is_some_and(|(name, typed)| {
        let in_brackets = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
        (typed.is_empty() || typed.starts_with(' '))
            && MENU_PROMPTS.contains(&in_brackets.unwrap_or(name))
    })
}

/// Follows the output of a terminal, and knows what it is waiting for at its end.
#[derive(Default)]
pub struct PromptWatch {
    tail: String,
}

impl PromptWatch {
    const TAIL: usize = 4096;

    pub fn on_output(&mut self, output: &[u8]) -> LoginPromptState {
        self.tail.push_str(&String::from_utf8_lossy(output));
        let mut start = self.tail.len().saturating_sub(Self::TAIL);
        while !self.tail.is_char_boundary(start) {
            start += 1;
        }
        self.tail.drain(..start);
        inspect_ssh_login_output(&self.tail)
    }
}

/// Leaves out what only sets colours, moves the cursor or names the window.
pub fn without_escapes(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        match c {
            '\x1b' => match rest.next() {
                Some('[') => {
                    rest.find(|c| ('@'..='~').contains(c));
                }
                Some(']' | 'P' | '_' | '^') => {
                    while let Some(c) = rest.next() {
                        if c == '\x07' || (c == '\x1b' && rest.next().is_some()) {
                            break;
                        }
                    }
                }
                // Chooses a character set, and the letter after it says which.
                Some('(' | ')') => {
                    rest.next();
                }
                _ => {}
            },
            '\x07' => {}
            c => plain.push(c),
        }
    }
    plain
}

fn split_simple_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if escape {
            cur.push(ch);
            escape = false;
            continue;
        }
        // In front of a name it is what Windows has between folders.
        let is_name = |next: &char| next.is_alphanumeric() || matches!(next, '.' | '_');
        if ch == '\\' && !in_single && !chars.peek().is_some_and(is_name) {
            escape = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}
