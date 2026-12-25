//! Brings blocks to a shell that can only be reached by typing: one at the far end of an SSH
//! connection, or one nested in a local shell (`sudo -i`, `docker exec -it … sh`).
//!
//! The hook script is several kilobytes long, and must not simply be typed at the prompt. A shell
//! without a line editor (dash, ksh) takes its input through the terminal's line buffer, which holds
//! 1 KB on macOS and 4 KB on Linux; busybox ash has an editor, but stops at 2 KB. A longer line jams
//! them for good, and the session never reacts again. So it takes two steps:
//!
//! 1. [`RemoteHookInstaller::begin`] returns one short line that every shell puts up with. Only bash
//!    and zsh answer it, and then wait in a silent `read` instead of returning to their prompt.
//! 2. [`RemoteHookInstaller::on_output`] recognizes that answer and returns the script for this very
//!    shell. It goes straight into the waiting `read`: no length limit, no echo, no history entry.
//!
//! Every other shell carries on as if nothing had happened.

use std::time::{Duration, Instant};

use base64::Engine;

use crate::hooks::{BASH_HOOK_SCRIPT, ZSH_HOOK_SCRIPT};

/// The line typed first, ending in a newline. At 255 bytes it fits the smallest line buffer POSIX
/// allows, so it may also be typed ahead of a shell that is still starting.
///
/// - The leading space keeps it out of the history where the shell is configured that way.
/// - `: __MT_HOOKED __MT_ORIGIN` does nothing. It is the handle for [`crate::bootstrap_echo`].
/// - bash and zsh define `UID`; fish and csh do not, and never get to look inside the quotes, where
///   they would stumble over the syntax.
/// - tmux and screen swallow the answer, along with everything the hook would report later.
/// - `-d` makes `read` bypass the line buffer. It gives up after three seconds, in case the answer
///   got lost on the way.
/// - Anything the user typed in the meantime ends up in front of the script and is cut off, never
///   run.
pub(crate) const REQUEST: &str = concat!(
    " : __MT_HOOKED __MT_ORIGIN; test -z \"$UID\" || eval '",
    "test \"${BASH_VERSION-$ZSH_VERSION}\" && test -z \"${TMUX-}${STY-}\" && ",
    "printf \"\\033]9999;ready;%s\\007\" \"${BASH_VERSION-}\" && ",
    "read -rsd, -t3 __mt && ",
    "case $__mt in *__MT_O*)eval \"__MT_O${__mt#*__MT_O}\";esac'\n",
);

/// Start of the answer. The bash version follows, or nothing for zsh, and then a BEL.
const ANSWER: &[u8] = b"\x1b]9999;ready;";
const ANSWER_END: u8 = 0x07;

/// Far more than any answer needs. Whatever is longer is something else.
const ANSWER_MAX_LEN: usize = 128;

/// How long an answer is waited for. Shells can be slow to start, but output that merely looks like
/// an answer must not have a script typed into it hours later.
const ANSWER_WINDOW: Duration = Duration::from_secs(60);

/// Installs the shell hook in two steps; see the [module documentation](self).
#[derive(Debug, Default)]
pub struct RemoteHookInstaller {
    /// Set from typing the request until the shell has answered.
    asked_at: Option<Instant>,
    /// Tail of the output so far: an answer may arrive in pieces.
    tail: Vec<u8>,
    /// Where the first shell that answers goes, before it says for the first time where it is.
    start_in: Option<String>,
}

impl RemoteHookInstaller {
    /// Wait this long before typing the script, so that the shell has arrived at its `read`. Before
    /// that macOS keeps no more than 1 KB of it, and the rest of the way takes longer on a computer
    /// that is busy.
    pub const SCRIPT_DELAY: Duration = Duration::from_millis(120);

    /// The first shell that gets the hook goes to this folder. If there is no such folder, it stays
    /// where it is.
    pub fn starting_in(folder: Option<String>) -> Self {
        Self {
            start_in: folder,
            ..Self::default()
        }
    }

    /// Start over, and return the line to type.
    pub fn begin(&mut self) -> Vec<u8> {
        self.asked_at = Some(Instant::now());
        self.tail.clear();
        REQUEST.as_bytes().to_vec()
    }

    /// Pass in all output of the shell. Once it contains the answer, returns the script to type.
    pub fn on_output(&mut self, output: &[u8]) -> Option<Vec<u8>> {
        if self.asked_at?.elapsed() > ANSWER_WINDOW {
            *self = Self::default();
            return None;
        }
        self.tail.extend_from_slice(output);

        while let Some(start) = find(&self.tail, ANSWER) {
            self.tail.drain(..start);
            let version = &self.tail[ANSWER.len()..];
            match version.iter().position(|&b| b == ANSWER_END) {
                Some(end) if end <= ANSWER_MAX_LEN => {
                    let script = if end == 0 {
                        ZSH_HOOK_SCRIPT
                    } else {
                        BASH_HOOK_SCRIPT
                    };
                    let folder = std::mem::take(self).start_in;
                    return Some(typed_script(script, folder.as_deref()));
                }
                None if version.len() <= ANSWER_MAX_LEN => return None,
                _ => drop(self.tail.drain(..ANSWER.len())),
            }
        }
        let keep = self.tail.len().min(ANSWER.len() - 1);
        self.tail.drain(..self.tail.len() - keep);
        None
    }
}

/// `script` in a form that survives typing, to be run in `folder`. The comma ends the `read` that takes
/// it in, and must not occur anywhere else; `__MT_O…` is where the shell starts running it.
fn typed_script(script: &str, folder: Option<&str>) -> Vec<u8> {
    let go_there = folder.map(|folder| {
        let folder = folder.replace('\'', r"'\''");
        format!("builtin cd '{folder}' >/dev/null 2>&1\n")
    });
    let script = go_there.unwrap_or_default() + script;
    let encoded = base64::engine::general_purpose::STANDARD.encode(script);
    format!(
        "__MT_ORIGIN=remote; unset __MT_HOOKED; __mt={encoded}; \
         eval \"$(printf %s \"$__mt\" | base64 -d 2>/dev/null || \
         printf %s \"$__mt\" | base64 -D 2>/dev/null)\"; unset __mt,"
    )
    .into_bytes()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASH_ANSWER: &[u8] = b"\x1b]9999;ready;5.2.21(1)-release\x07";
    const ZSH_ANSWER: &[u8] = b"\x1b]9999;ready;\x07";

    fn asked() -> RemoteHookInstaller {
        let mut hook = RemoteHookInstaller::default();
        assert_eq!(hook.begin(), REQUEST.as_bytes());
        hook
    }

    #[test]
    fn request_is_one_plain_line_that_fits_any_line_buffer() {
        assert!(REQUEST.len() <= 255, "{} bytes", REQUEST.len());
        assert!(REQUEST.starts_with(' ') && REQUEST.ends_with("'\n"));
        assert!(
            REQUEST[..REQUEST.len() - 1]
                .bytes()
                .all(|b| (0x20..0x7f).contains(&b))
        );
    }

    #[test]
    fn typed_script_ends_the_read_exactly_once() {
        for script in [BASH_HOOK_SCRIPT, ZSH_HOOK_SCRIPT] {
            for folder in [None, Some("/srv/a, b"), Some("/数据/it's\n\"$HOME\"")] {
                let typed = typed_script(script, folder);
                assert_eq!(typed.iter().position(|&b| b == b','), Some(typed.len() - 1));
                assert!(typed.starts_with(b"__MT_O"));
                assert!(typed.iter().all(|b| (0x20..0x7f).contains(b)));
            }
        }
    }

    #[test]
    fn only_the_first_shell_goes_to_the_folder() {
        let folder = Some("/srv/www".to_string());
        let mut hook = RemoteHookInstaller::starting_in(folder.clone());
        for folder in [folder.as_deref(), None] {
            hook.begin();
            let script = hook.on_output(BASH_ANSWER);
            assert_eq!(script, Some(typed_script(BASH_HOOK_SCRIPT, folder)));
        }
    }

    /// Runs what gets typed, in those shells that this computer has.
    #[cfg(unix)]
    #[test]
    fn a_shell_goes_to_the_folder_whatever_its_name_is() {
        let base = std::env::temp_dir().join(format!("tact-hook-{}", std::process::id()));
        let folder = base.join("it's, \"$HOME\" `x` \\ 数据");
        std::fs::create_dir_all(&folder).unwrap();
        for shell in ["bash", "zsh"] {
            for (folder, expected) in [(&folder, &folder), (&base.join("missing"), &"/".into())] {
                let mut typed = typed_script("printf %s \"$PWD\"", folder.to_str());
                typed.pop();
                let done = std::process::Command::new(shell)
                    .args(["-c", std::str::from_utf8(&typed).unwrap()])
                    .current_dir("/")
                    .output();
                if let Ok(done) = done {
                    let there = String::from_utf8(done.stdout).unwrap();
                    assert_eq!(there, expected.to_str().unwrap(), "{shell}");
                }
            }
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn each_shell_gets_its_own_script_once() {
        for (answer, script) in [
            (BASH_ANSWER, BASH_HOOK_SCRIPT),
            (ZSH_ANSWER, ZSH_HOOK_SCRIPT),
        ] {
            let mut hook = asked();
            assert_eq!(hook.on_output(b"Last login: Mon\r\n$ "), None);
            assert_eq!(hook.on_output(answer), Some(typed_script(script, None)));
            assert_eq!(hook.on_output(answer), None);
        }
    }

    #[test]
    fn answer_is_found_wherever_it_is_cut_in_two() {
        let output = [b"$ ".as_slice(), BASH_ANSWER, b"more"].concat();
        for cut in 0..=output.len() {
            let mut hook = asked();
            let (first, second) = output.split_at(cut);
            let script = hook.on_output(first).or_else(|| hook.on_output(second));
            let expected = typed_script(BASH_HOOK_SCRIPT, None);
            assert_eq!(script, Some(expected), "cut at {cut}");
        }
        let mut hook = asked();
        let last = output.len() - b"more".len() - 1;
        for (i, byte) in output.iter().enumerate() {
            let script = hook.on_output(std::slice::from_ref(byte));
            assert_eq!(script.is_some(), i == last, "byte {i}");
        }
    }

    #[test]
    fn echo_of_the_request_is_not_an_answer() {
        let mut hook = asked();
        assert_eq!(hook.on_output(REQUEST.as_bytes()), None);
        assert_eq!(hook.on_output(b"sh: 1: UID: parameter not set\r\n$ "), None);
        assert!(hook.on_output(ZSH_ANSWER).is_some());
    }

    #[test]
    fn unasked_and_oversized_answers_are_ignored() {
        let mut hook = RemoteHookInstaller::default();
        assert_eq!(hook.on_output(BASH_ANSWER), None);

        let mut hook = asked();
        assert_eq!(hook.on_output(ANSWER), None);
        assert_eq!(hook.on_output(&[b'x'; 4096]), None);
        assert!(hook.tail.len() < ANSWER.len());
        assert!(hook.on_output(BASH_ANSWER).is_some());

        let mut hook = asked();
        hook.asked_at = Instant::now().checked_sub(ANSWER_WINDOW * 2);
        assert_eq!(hook.on_output(BASH_ANSWER), None);
    }
}
