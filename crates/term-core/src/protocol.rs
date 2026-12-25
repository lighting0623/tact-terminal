use serde::{Deserialize, Serialize};

/// Custom OSC number for my-terminal shell integration hooks.
pub const MT_OSC_CODE: &str = "9999";
/// Standard FinalTerm / iTerm2 / VS Code / WezTerm prompt semantic marking OSC.
pub const OSC_133_CODE: &str = "133";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HookSignal {
    /// Emitted once after shell integration hooks activate.
    Init {
        shell: String,
        cwd: String,
        user: String,
        host: String,
        git_branch: Option<String>,
        /// `"local"` for local shell init, `"remote"` for SSH/subshell Warpify init.
        origin: String,
    },
    /// Emitted right before a user command starts executing.
    Preexec {
        command: String,
        cwd: Option<String>,
    },
    /// Emitted right after a command finishes and the prompt is ready again.
    Precmd {
        exit_code: i32,
        cwd: String,
        git_branch: Option<String>,
        user: Option<String>,
        host: Option<String>,
        origin: String,
    },
    /// Standard OSC 133 prompt start.
    PromptStart,
    /// Standard OSC 133 command execution start.
    CommandStart,
    /// Standard OSC 133 command completion.
    CommandEnd { exit_code: Option<i32> },
    /// Standard OSC 7 CWD report (`file://host/path`).
    Osc7Cwd(String),
    /// Window / tab title update (OSC 0 / OSC 2).
    Title(String),
}

/// Percent-decode sequences emitted by pure-shell parameter expansion (`%3B`, `%25`, `%0A`, etc.).
pub fn decode_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Reads what a shell tells. That does not always come in one piece, or only once.
#[derive(Debug, Default)]
pub struct MessageReader {
    /// The beginning of a message that comes in parts.
    begun: Vec<u8>,
    /// The number of the last message that was a window title.
    last_title: Vec<u8>,
    /// Another one of those has come.
    pub has_new_title: bool,
}

impl MessageReader {
    /// Far more than any command that somebody types.
    const MAX_LEN: usize = 256 * 1024;

    /// Like [`parse_osc`], but nothing comes of a part that is not the last one, or of a repetition.
    pub fn read(&mut self, params: &[&[u8]]) -> Option<HookSignal> {
        const CODE: &[u8] = MT_OSC_CODE.as_bytes();
        match params {
            [CODE, b"part", part @ ..] => {
                if self.begun.len() < Self::MAX_LEN {
                    self.begun.extend(part.join(&b';'));
                }
                None
            }
            [CODE, rest @ ..] if !self.begun.is_empty() => {
                let mut whole = std::mem::take(&mut self.begun);
                whole.extend(rest.join(&b';'));
                let fields: Vec<&[u8]> = whole.split(|&byte| byte == b';').collect();
                parse_mt_osc(&fields)
            }
            // PowerShell can only be sure to get a window title through the console of Windows, so that is
            // where its messages are.
            [_, title, number, message @ ..] if title.ends_with(b"__TACT_OSC__") => {
                // It sets the title again after a program that there was before that.
                if self.last_title == *number {
                    return None;
                }
                self.last_title = number.to_vec();
                self.has_new_title = true;
                parse_mt_osc(message)
            }
            _ => parse_osc(params),
        }
    }
}

/// Parse an OSC parameter slice (from `vte::Perform::osc_dispatch`) into a structured [`HookSignal`].
pub fn parse_osc(params: &[&[u8]]) -> Option<HookSignal> {
    let code = std::str::from_utf8(params.first()?).ok()?;

    match code {
        MT_OSC_CODE => parse_mt_osc(&params[1..]),
        OSC_133_CODE => parse_osc_133(&params[1..]),
        "7" => {
            let payload = std::str::from_utf8(params.get(1)?).ok()?;
            parse_osc_7(payload).map(HookSignal::Osc7Cwd)
        }
        "0" | "2" => {
            let title = std::str::from_utf8(params.get(1)?).ok()?;
            Some(HookSignal::Title(title.to_string()))
        }
        _ => None,
    }
}

fn parse_mt_osc(args: &[&[u8]]) -> Option<HookSignal> {
    let kind = std::str::from_utf8(args.first()?).ok()?;
    let get = |idx: usize| -> String {
        args.get(idx)
            .and_then(|b| std::str::from_utf8(b).ok())
            .map(decode_field)
            .unwrap_or_default()
    };
    let get_opt = |idx: usize| -> Option<String> {
        let s = get(idx);
        if s.is_empty() { None } else { Some(s) }
    };

    match kind {
        "init" => {
            let origin = get(6);
            Some(HookSignal::Init {
                shell: get(1),
                cwd: get(2),
                user: get(3),
                host: get(4),
                git_branch: get_opt(5),
                origin: if origin.is_empty() {
                    "local".into()
                } else {
                    origin
                },
            })
        }
        "preexec" => Some(HookSignal::Preexec {
            command: get(1),
            cwd: get_opt(2),
        }),
        "precmd" => {
            let exit_code = get(1).parse::<i32>().unwrap_or(0);
            let origin = get(6);
            Some(HookSignal::Precmd {
                exit_code,
                cwd: get(2),
                git_branch: get_opt(3),
                user: get_opt(4),
                host: get_opt(5),
                origin: if origin.is_empty() {
                    "local".into()
                } else {
                    origin
                },
            })
        }
        _ => None,
    }
}

fn parse_osc_133(args: &[&[u8]]) -> Option<HookSignal> {
    let tag = std::str::from_utf8(args.first()?).ok()?;
    match tag {
        "A" => Some(HookSignal::PromptStart),
        "C" => Some(HookSignal::CommandStart),
        "D" => {
            let code = args
                .get(1)
                .and_then(|b| std::str::from_utf8(b).ok())
                .and_then(|s| s.parse::<i32>().ok());
            Some(HookSignal::CommandEnd { exit_code: code })
        }
        _ => None,
    }
}

fn parse_osc_7(payload: &str) -> Option<String> {
    let after = payload.strip_prefix("file://")?;
    let slash = after.find('/')?;
    Some(decode_field(&after[slash..]))
}
