//! Lightweight, zero-dependency shell integration hook scripts for both local
//! shells (via ZDOTDIR / --rcfile / fish -C) and remote SSH/subshells (typed in
//! upon connect, see [`crate::remote_hook`]).
//!
//! All hooks emit `OSC 9999` with pure-shell percent-encoded fields plus `OSC 133`,
//! carrying an `origin` tag (`local` or `remote`) so nested SSH/subshell transitions
//! cleanly enter and exit remote Warp Block mode.

/// Zsh hook script sourced after user's `.zshrc`.
///
/// `PROMPT_EOL_MARK` is the `%` that zsh prints after output without a line break at its end. In a
/// block it would only look like a part of the output, and be copied along with it.
pub const ZSH_HOOK_SCRIPT: &str = r#"
if [[ -z "${__MT_HOOKED:-}" ]]; then
  __MT_HOOKED=1
  __MT_ORIGIN="${__MT_ORIGIN:-local}"
  __MT_IN_CMD=0
  PROMPT_EOL_MARK=
  unset TMOUT 2>/dev/null || true

  __mt_enc() {
    local s="$1"
    s="${s//\%/%25}"
    s="${s//\;/%3B}"
    s="${s//$'\n'/%0A}"
    s="${s//$'\r'/}"
    s="${s//$'\a'/}"
    print -rn -- "$s"
  }

  __mt_git_branch() {
    local b=""
    if command -v git >/dev/null 2>&1; then
      b=$(git symbolic-ref --quiet --short HEAD 2>/dev/null || git rev-parse --short HEAD 2>/dev/null || true)
    fi
    __mt_enc "$b"
  }

  __mt_preexec() {
    __MT_IN_CMD=1
    local cmd=$(__mt_enc "$1")
    local cwd=$(__mt_enc "$PWD")
    printf '\033]133;C\007\033]9999;preexec;%s;%s\007' "$cmd" "$cwd"
  }

  __mt_precmd() {
    local ec=$?
    local cwd=$(__mt_enc "$PWD")
    local br=$(__mt_git_branch)
    local u=$(__mt_enc "${USER:-$(id -un 2>/dev/null)}")
    local h=$(__mt_enc "${HOST:-$(hostname -s 2>/dev/null)}")
    if [[ "$__MT_IN_CMD" == "1" ]]; then
      printf '\033]133;D;%d\007' "$ec"
      __MT_IN_CMD=0
    fi
    printf '\033]9999;precmd;%d;%s;%s;%s;%s;%s\007\033]133;A\007' "$ec" "$cwd" "$br" "$u" "$h" "$__MT_ORIGIN"
  }

  autoload -Uz add-zsh-hook
  add-zsh-hook preexec __mt_preexec
  add-zsh-hook precmd __mt_precmd
  precmd_functions=(${precmd_functions:#__mt_precmd} __mt_precmd)

  printf '\033]9999;init;zsh;%s;%s;%s;%s;%s\007' \
    "$(__mt_enc "$PWD")" \
    "$(__mt_enc "${USER:-$(id -un 2>/dev/null)}")" \
    "$(__mt_enc "${HOST:-$(hostname -s 2>/dev/null)}")" \
    "$(__mt_git_branch)" \
    "$__MT_ORIGIN"
fi
"#;

/// Bash hook script sourced after user's `.bashrc` or injected remotely via SSH.
pub const BASH_HOOK_SCRIPT: &str = r#"
if [ -z "${__MT_HOOKED:-}" ]; then
  __MT_HOOKED=1
  __MT_ORIGIN="${__MT_ORIGIN:-local}"
  __MT_IN_CMD=0
  __MT_AT_PROMPT=1
  unset TMOUT 2>/dev/null || true

  __mt_enc() {
    local s="$1"
    s="${s//\%/%25}"
    s="${s//\;/%3B}"
    s="${s//$'\n'/%0A}"
    s="${s//$'\r'/}"
    s="${s//$'\a'/}"
    printf '%s' "$s"
  }

  # Modern Git for Windows reports OSTYPE=cygwin (with MSYSTEM=MINGW64/UCRT64),
  # while older MSYS2 builds report OSTYPE=msys.
  __mt_is_win_bash() {
    case "${OSTYPE:-}" in
      msys*|cygwin*) return 0 ;;
    esac
    [ -n "${MSYSTEM:-}" ]
  }

  # Git Bash has names of its own for the folders of Windows, such as /c/Users.
  __mt_find_cwd() {
    __MT_CWD="$PWD"
    if __mt_is_win_bash; then
      __MT_CWD=$(pwd -W 2>/dev/null || cygpath -w "$PWD" 2>/dev/null) || __MT_CWD="$PWD"
      __MT_CWD="${__MT_CWD//\//\\}"
    fi
  }

  __mt_git_branch() {
    local b=""
    if command -v git >/dev/null 2>&1; then
      b=$(git symbolic-ref --quiet --short HEAD 2>/dev/null || git rev-parse --short HEAD 2>/dev/null || true)
    fi
    __mt_enc "$b"
  }

  # Git Bash hands on 256 bytes at a time, and the console of Windows 10 then loses all but the last.
  __mt_tell() {
    local rest="$1"
    if __mt_is_win_bash; then
      while [ "${#rest}" -gt 60 ]; do
        printf '\033]9999;part;%s\007' "${rest:0:60}"
        rest="${rest:60}"
      done
    fi
    printf '\033]9999;%s\007' "$rest"
  }

  __mt_debug_trap() {
    [ -n "${COMP_LINE:-}" ] && return
    [ "${BASH_SUBSHELL:-0}" != "0" ] && return
    [ "${__MT_AT_PROMPT:-0}" != "1" ] && return
    case "$BASH_COMMAND" in
      __mt_*|*__mt_precmd*|*PROMPT_COMMAND*|__systemd_osc_context*|__vte_*) return ;;
    esac
    __MT_AT_PROMPT=0
    __MT_IN_CMD=1
    __mt_find_cwd
    local cmd=$(__mt_enc "$BASH_COMMAND")
    local cwd=$(__mt_enc "$__MT_CWD")
    printf '\033]133;C\007'
    __mt_tell "preexec;$cmd;$cwd"
  }

  __mt_precmd() {
    local ec=$?
    __MT_AT_PROMPT=0
    if [ -n "${__MT_ORIG_PC:-}" ]; then
      (exit "$ec")
      eval "$__MT_ORIG_PC"
    fi
    __mt_find_cwd
    local cwd=$(__mt_enc "$__MT_CWD")
    local br=$(__mt_git_branch)
    local u=$(__mt_enc "${USER:-$(id -un 2>/dev/null)}")
    local h=$(__mt_enc "${HOSTNAME:-$(hostname -s 2>/dev/null)}")
    if [ "${__MT_IN_CMD:-0}" = "1" ]; then
      printf '\033]133;D;%d\007' "$ec"
      __MT_IN_CMD=0
    fi
    __MT_AT_PROMPT=1
    __mt_tell "precmd;$ec;$cwd;$br;$u;$h;$__MT_ORIGIN"
    printf '\033]133;A\007'
  }

  __MT_AT_PROMPT=0
  __MT_IN_CMD=0
  __MT_ORIG_PC=""
  if declare -p PROMPT_COMMAND 2>/dev/null | grep -q '^declare -a'; then
    for __mt_pc_item in "${PROMPT_COMMAND[@]}"; do
      if [ -n "$__mt_pc_item" ] && [ "$__mt_pc_item" != "__mt_precmd" ]; then
        __MT_ORIG_PC="${__MT_ORIG_PC:+$__MT_ORIG_PC; }${__mt_pc_item%;}"
      fi
    done
    unset __mt_pc_item
  elif [ -n "${PROMPT_COMMAND:-}" ] && [ "${PROMPT_COMMAND}" != "__mt_precmd" ]; then
    __MT_ORIG_PC="${PROMPT_COMMAND%;}"
  fi
  unset PROMPT_COMMAND
  PROMPT_COMMAND="__mt_precmd"

  __mt_init() {
    __mt_find_cwd
    local cwd=$(__mt_enc "$__MT_CWD")
    local u=$(__mt_enc "${USER:-$(id -un 2>/dev/null)}")
    local h=$(__mt_enc "${HOSTNAME:-$(hostname -s 2>/dev/null)}")
    __mt_tell "init;bash;$cwd;$u;$h;$(__mt_git_branch);$__MT_ORIGIN"
  }
  __mt_init
  trap '__mt_debug_trap' DEBUG
fi
"#;

/// Fish hook script loaded via `-C`.
pub const FISH_HOOK_SCRIPT: &str = r#"
if not set -q __MT_HOOKED
  set -g __MT_HOOKED 1
  if not set -q __MT_ORIGIN
    set -g __MT_ORIGIN local
  end

  function __mt_enc --argument-names s
    string replace -a '%' '%25' -- "$s" | string replace -a ';' '%3B' | string replace -a \n '%0A'
  end

  function __mt_git_branch
    set -l b ""
    if type -q git
      set b (git symbolic-ref --quiet --short HEAD 2>/dev/null; or git rev-parse --short HEAD 2>/dev/null)
    end
    __mt_enc "$b"
  end

  function __mt_preexec --on-event fish_preexec
    set -l cmd (__mt_enc "$argv[1]")
    set -l cwd (__mt_enc "$PWD")
    printf '\033]133;C\007\033]9999;preexec;%s;%s\007' "$cmd" "$cwd"
  end

  function __mt_postexec --on-event fish_postexec
    set -l ec $status
    set -l cwd (__mt_enc "$PWD")
    set -l br (__mt_git_branch)
    set -l u (__mt_enc "$USER")
    set -l h (__mt_enc (hostname -s 2>/dev/null))
    printf '\033]133;D;%d\007\033]9999;precmd;%d;%s;%s;%s;%s;%s\007\033]133;A\007' "$ec" "$ec" "$cwd" "$br" "$u" "$h" "$__MT_ORIGIN"
  end

  printf '\033]9999;init;fish;%s;%s;%s;%s;%s\007' \
    (__mt_enc "$PWD") \
    (__mt_enc "$USER") \
    (__mt_enc (hostname -s 2>/dev/null)) \
    (__mt_git_branch) \
    "$__MT_ORIGIN"
end
"#;

/// PowerShell (pwsh 7+ and Windows PowerShell 5.1) hook script loaded via
/// `-NoLogo -NoExit -ExecutionPolicy Bypass -File <path>`.
/// Uses Windows ConPTY's guaranteed `OSC 0` title tunnel (`__TACT_OSC__`) via
/// `$Host.UI.RawUI.WindowTitle` so BOTH PowerShell 5.1 and PowerShell 7 get full
/// Warp-style command blocks, live CWD/Git badges, and per-block exit status
/// without requiring VT-processing P/Invoke or printing stray escape bytes.
pub const POWERSHELL_HOOK_SCRIPT: &str = r#"
if (-not $global:__MT_HOOKED) {
    $global:__MT_HOOKED = $true
    $global:__MT_IN_CMD = $false
    $global:__MT_SEQ = 0
    $global:__MT_ORIGIN = if ($env:__MT_ORIGIN) { $env:__MT_ORIGIN } else { "local" }

    try {
        $__mtUtf8 = New-Object System.Text.UTF8Encoding($false)
        [Console]::InputEncoding = $__mtUtf8
        [Console]::OutputEncoding = $__mtUtf8
        $global:OutputEncoding = $__mtUtf8
    } catch {}

    function global:__mt_enc([string]$s) {
        if ([string]::IsNullOrEmpty($s)) { return "" }
        $belStr = [string][char]7
        $s = $s.Replace('%', '%25').Replace(';', '%3B').Replace("`n", '%0A').Replace("`r", '').Replace($belStr, '')
        return $s
    }

    # The app sets this event when it has read a message.
    $global:__MT_READ = $null
    if ($env:__MT_READ) {
        try { $global:__MT_READ = [System.Threading.EventWaitHandle]::OpenExisting($env:__MT_READ) } catch {}
    }

    function global:__mt_emit([string]$payload) {
        $global:__MT_SEQ = $global:__MT_SEQ + 1
        # The number tells a new message from a title that is set again after a program.
        $msg = "__TACT_OSC__;$global:__MT_SEQ;$payload"
        if ($global:__MT_READ) { $null = $global:__MT_READ.Reset() }
        try {
            $Host.UI.RawUI.WindowTitle = $msg
        } catch {
            $esc = [char]27
            $bel = [char]7
            [Console]::Write("$esc]0;$msg$bel")
        }
        # Most consoles of Windows only tell the last title, some 16 ms later and after all the text that
        # there is by then. So nothing may follow before the app has read this one.
        if ($global:__MT_READ) {
            if (-not $global:__MT_READ.WaitOne(1000)) { $global:__MT_READ = $null }
        } elseif ($env:OS -eq 'Windows_NT') {
            Start-Sleep -Milliseconds 25
        }
    }

    function global:__mt_git_branch {
        $b = ""
        try {
            if (Get-Command git -CommandType Application -ErrorAction SilentlyContinue) {
                $b = (& git symbolic-ref --quiet --short HEAD 2>$null)
                if (-not $b) { $b = (& git rev-parse --short HEAD 2>$null) }
                if ($b -is [array]) { $b = $b[0] }
            }
        } catch {}
        $bs = if ($null -ne $b) { ([string]$b).Trim() } else { "" }
        return (__mt_enc $bs)
    }

    function global:__mt_user {
        $u = if ($env:USERNAME) { $env:USERNAME } elseif ($env:USER) { $env:USER } else { [Environment]::UserName }
        return (__mt_enc ([string]$u))
    }

    function global:__mt_host {
        $h = if ($env:COMPUTERNAME) { $env:COMPUTERNAME } else { [Environment]::MachineName }
        return (__mt_enc ([string]$h))
    }

    $global:__mt_orig_readline = $null
    if (Test-Path Function:\PSConsoleHostReadLine) {
        $global:__mt_orig_readline = $function:PSConsoleHostReadLine
    }

    function global:PSConsoleHostReadLine {
        $line = if ($null -ne $global:__mt_orig_readline) {
            & $global:__mt_orig_readline
        } else {
            Microsoft.PowerShell.Utility\Read-Host
        }
        if ($line -and $line.Trim().Length -gt 0) {
            $global:__MT_IN_CMD = $true
            $cmdEnc = __mt_enc $line
            # A title can have 1023 characters. The app still knows what it has sent.
            if ($cmdEnc.Length -gt 600) { $cmdEnc = $cmdEnc.Substring(0, 600) -replace '%.?$', '' }
            $cwdEnc = __mt_enc $PWD.ProviderPath
            __mt_emit "preexec;$cmdEnc;$cwdEnc"
        }
        return $line
    }

    # With these keys the app empties the line before it sends a command, and goes on in the next line
    # of one that has several.
    try {
        $taken = Get-PSReadLineKeyHandler -Bound | ForEach-Object { $_.Key }
        if ($taken -notcontains 'Ctrl+u') {
            Set-PSReadLineKeyHandler -Chord 'Ctrl+u' -Function BackwardDeleteLine
        }
        Set-PSReadLineKeyHandler -Chord 'Ctrl+Enter' -Function AddLine
    } catch {}

    $global:__mt_orig_prompt = $function:prompt
    function global:prompt {
        $ok = $?
        $last = $global:LASTEXITCODE
        $ec = if ($ok) { 0 } elseif ($last) { [int]$last } else { 1 }
        $cwdEnc = __mt_enc $PWD.ProviderPath
        $br = __mt_git_branch
        $u = __mt_user
        $h = __mt_host
        $global:__MT_IN_CMD = $false
        __mt_emit "precmd;$ec;$cwdEnc;$br;$u;$h;$global:__MT_ORIGIN"
        $global:LASTEXITCODE = $last
        if ($null -ne $global:__mt_orig_prompt) {
            return (& $global:__mt_orig_prompt)
        }
        return "PS $($PWD.ProviderPath)> "
    }

    $initCwd = __mt_enc $PWD.ProviderPath
    $initUser = __mt_user
    $initHost = __mt_host
    $initBr = __mt_git_branch
    __mt_emit "init;pwsh;$initCwd;$initUser;$initHost;$initBr;$global:__MT_ORIGIN"
}
"#;

/// Zero-quote single-line `sh -c` argument passed via `wsl.exe --exec sh -c ...` so Win32 /
/// `wsl.exe` command-line splitting never mangles multi-line quotes or newlines.
pub const WSL_EXEC_SH_ARG: &str =
    "echo $__MT_WSL_BOOT|base64 -d>/tmp/.tact_b.$$&&. /tmp/.tact_b.$$";

/// POSIX bootstrap decoded from `__MT_WSL_BOOT` inside WSL so WSL starts directly in the user's
/// default Linux login shell (`bash`, `zsh`, or `fish`) with UTF-8 locale and Tact's Warp
/// block hook pre-activated before the first prompt prints.
pub const WSL_BOOTSTRAP_SCRIPT: &str = r#"rm -f "/tmp/.tact_b.$$" 2>/dev/null
unset __MT_WSL_BOOT
case "${LC_ALL:-${LC_CTYPE:-${LANG:-}}}" in
  ""|C|POSIX) export LANG=C.UTF-8 ;;
esac
__u=$(id -u 2>/dev/null || echo 0)
__d="/tmp/tact-wsl-init-$__u"
mkdir -p "$__d" 2>/dev/null && chmod 700 "$__d" 2>/dev/null
__un=$(id -un 2>/dev/null)
__sh=""
if [ -n "$__un" ] && command -v getent >/dev/null 2>&1; then
  __sh=$(getent passwd "$__un" 2>/dev/null | cut -d: -f7)
fi
[ -n "$__sh" ] && [ -x "$__sh" ] || __sh="${SHELL:-}"
[ -n "$__sh" ] && [ -x "$__sh" ] || __sh="/bin/bash"
[ -x "$__sh" ] || __sh="/bin/sh"
__dec() { printf '%s' "$1" | base64 -d 2>/dev/null || printf '%s' "$1" | base64 -D 2>/dev/null; }
__b="${__MT_WSL_BASH:-}"; __z="${__MT_WSL_ZSH:-}"; __f="${__MT_WSL_FISH:-}"
unset __MT_WSL_BASH __MT_WSL_ZSH __MT_WSL_FISH
case "${__sh##*/}" in
  bash)
    if [ -n "$__b" ] && [ -d "$__d" ]; then
      __dec "$__b" > "$__d/mt_bash_hook.sh"
      printf '%s\n' '[ -f /etc/profile ] && . /etc/profile' '[ -f "$HOME/.bashrc" ] && . "$HOME/.bashrc"' ". '$__d/mt_bash_hook.sh'" > "$__d/mt_bashrc.sh"
      exec "$__sh" --rcfile "$__d/mt_bashrc.sh" -i
    fi
    exec "$__sh" -l
    ;;
  zsh)
    if [ -n "$__z" ] && [ -d "$__d" ]; then
      __dec "$__z" > "$__d/mt_zsh_hook.zsh"
      printf '%s\n' 'ZDOTDIR="${__MT_ORIG_ZDOTDIR:-$HOME}"' '[ -f "$ZDOTDIR/.zshenv" ] && source "$ZDOTDIR/.zshenv"' 'ZDOTDIR="$__MT_ZDOTDIR"' > "$__d/.zshenv"
      printf '%s\n' 'ZDOTDIR="${__MT_ORIG_ZDOTDIR:-$HOME}"' '[ -f "$ZDOTDIR/.zprofile" ] && source "$ZDOTDIR/.zprofile"' 'ZDOTDIR="$__MT_ZDOTDIR"' > "$__d/.zprofile"
      printf '%s\n' 'ZDOTDIR="${__MT_ORIG_ZDOTDIR:-$HOME}"' '[ -f "$ZDOTDIR/.zshrc" ] && source "$ZDOTDIR/.zshrc"' '[ -f "$__MT_ZDOTDIR/mt_zsh_hook.zsh" ] && source "$__MT_ZDOTDIR/mt_zsh_hook.zsh"' > "$__d/.zshrc"
      printf '%s\n' 'ZDOTDIR="${__MT_ORIG_ZDOTDIR:-$HOME}"' '[ -f "$ZDOTDIR/.zlogin" ] && source "$ZDOTDIR/.zlogin"' > "$__d/.zlogin"
      export __MT_ORIG_ZDOTDIR="${ZDOTDIR:-$HOME}" __MT_ZDOTDIR="$__d" ZDOTDIR="$__d"
      exec "$__sh" -l
    fi
    exec "$__sh" -l
    ;;
  fish)
    if [ -n "$__f" ] && [ -d "$__d" ]; then
      __dec "$__f" > "$__d/mt_fish_hook.fish"
      exec "$__sh" -l -C "source '$__d/mt_fish_hook.fish'"
    fi
    exec "$__sh" -l
    ;;
  *)
    exec "$__sh" -l
    ;;
esac"#;

/// Base64-encoded hook environment variables transferred into WSL via `WSLENV`.
pub fn wsl_bootstrap_env() -> [(&'static str, String); 4] {
    use base64::Engine;
    let enc = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    [
        ("__MT_WSL_BOOT", enc(WSL_BOOTSTRAP_SCRIPT)),
        ("__MT_WSL_BASH", enc(BASH_HOOK_SCRIPT)),
        ("__MT_WSL_ZSH", enc(ZSH_HOOK_SCRIPT)),
        ("__MT_WSL_FISH", enc(FISH_HOOK_SCRIPT)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{HookSignal, MessageReader};

    #[test]
    fn powershell_hook_emits_required_osc_markers() {
        assert!(POWERSHELL_HOOK_SCRIPT.contains("__TACT_OSC__"));
        assert!(POWERSHELL_HOOK_SCRIPT.contains("init;pwsh;"));
        assert!(POWERSHELL_HOOK_SCRIPT.contains("preexec;"));
        assert!(POWERSHELL_HOOK_SCRIPT.contains("precmd;"));
        assert!(POWERSHELL_HOOK_SCRIPT.contains("PSConsoleHostReadLine"));

        // Verify OSC 0 ConPTY tunnel round-trips into structured HookSignals
        let mut reader = MessageReader::default();
        let sig = reader.read(&[
            b"0",
            b"__TACT_OSC__",
            b"1",
            b"init",
            b"pwsh",
            b"C:\\Users\\dev",
            b"dev",
            b"WIN11",
            b"main",
            b"local",
        ]);
        assert_eq!(
            sig,
            Some(HookSignal::Init {
                shell: "pwsh".into(),
                cwd: r"C:\Users\dev".into(),
                user: "dev".into(),
                host: "WIN11".into(),
                git_branch: Some("main".into()),
                origin: "local".into(),
            })
        );
    }

    /// Windows puts the rights of the user in front of a title, in the language of the system.
    #[test]
    fn powershell_is_heard_with_the_rights_of_an_administrator() {
        for rights in ["", "Administrator: ", "管理员: "] {
            let mut engine = crate::engine::TerminalEngine::new(80, 24, "PC");
            let messages = [
                r"init;pwsh;C:\;me;PC;;local",
                r"preexec;cd 服务器;C:\",
                r"precmd;0;C:\服务器;;me;PC;local",
            ];
            for (number, message) in (1..).zip(messages) {
                let title = format!("\x1b]0;{rights}__TACT_OSC__;{number};{message}\x07");
                engine.feed_bytes(title.as_bytes());
                assert!(engine.take_title_read(), "{rights}{message}");
            }
            assert_eq!(engine.cwd(), r"C:\服务器");
            assert_eq!(engine.commands_so_far(), 1);
        }
    }

    /// What becomes known of a `command` in a bash that has run `setup` before our hook. Returns the
    /// messages as well.
    #[cfg(unix)]
    fn told_by_bash(setup: &str, command: &str) -> (crate::engine::TerminalEngine, Vec<String>) {
        let hook = format!("{BASH_HOOK_SCRIPT}\n__mt_precmd");
        let script = format!("cd /usr/bin; {setup}\n{hook}\n{command}\n__mt_precmd");
        let ran = std::process::Command::new("/bin/bash")
            .args(["--norc", "--noprofile", "-c", &script])
            .env("LC_ALL", "en_US.UTF-8")
            .output()
            .unwrap();
        let mut engine = crate::engine::TerminalEngine::new(80, 24, "PC");
        engine.feed_bytes(&ran.stdout);
        let said = String::from_utf8(ran.stdout).unwrap();
        let messages = said.split_inclusive('\x07').filter_map(|message| {
            let start = message.find("\x1b]9999;")?;
            Some(message[start..].to_string())
        });
        (engine, messages.collect())
    }

    #[test]
    #[cfg(unix)]
    fn git_bash_tells_what_windows_calls_the_folder() {
        let folder_after = |setup: &str| told_by_bash(setup, "true").0.cwd().to_string();
        assert_eq!(folder_after(""), "/usr/bin");
        // It is told apart by this, and its `pwd` knows a `-W` that others do not.
        // Modern Git for Windows reports `OSTYPE=cygwin` with `MSYSTEM=MINGW64`.
        let windows = r#"OSTYPE=msys; pwd() { [ "$1" = -W ] && echo "C:/Program Files/a;b"; }"#;
        assert_eq!(folder_after(windows), r"C:\Program Files\a;b");
        let modern_git_bash = r#"OSTYPE=cygwin; MSYSTEM=MINGW64; pwd() { [ "$1" = -W ] && echo "C:/Windows/System32"; }"#;
        assert_eq!(folder_after(modern_git_bash), r"C:\Windows\System32");
        let older = "OSTYPE=msys; pwd() { return 1; }";
        assert_eq!(folder_after(older), r"\usr\bin");
    }

    #[test]
    #[cfg(unix)]
    fn git_bash_sends_long_messages_in_parts() {
        let folder = "项目 文件夹/".repeat(20);
        let windows = format!("OSTYPE=msys; pwd() {{ echo 'C:/{folder}'; }}");
        let command = format!("true '{};100 %'", "一二三 four ".repeat(60));
        for (setup, is_in_parts) in [(windows.as_str(), true), ("OSTYPE=linux-gnu", false)] {
            let (engine, messages) = told_by_bash(setup, &command);
            assert_eq!(engine.blocks().len(), 1);
            assert_eq!(engine.blocks()[0].command, command);
            assert!(!engine.is_command_running());
            assert_eq!(messages.len() > 4, is_in_parts, "{messages:?}");
            assert_eq!(messages.iter().all(|part| part.len() <= 256), is_in_parts);
            if is_in_parts {
                assert_eq!(engine.cwd(), format!("C:/{folder}").replace('/', "\\"));
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn systemd_prompt_command_array_does_not_open_spurious_blocks() {
        // Ubuntu 24.04 / systemd 255+ (`/etc/profile.d/80-systemd-osc-context.sh`) defines
        // `PROMPT_COMMAND` as a 2-element Bash array `([0]="" [1]="__systemd_osc_context_precmdline")`.
        let setup = r#"
            __systemd_osc_context_precmdline() { :; }
            PROMPT_COMMAND=('')
            PROMPT_COMMAND+=(__systemd_osc_context_precmdline)
        "#;
        let hook = BASH_HOOK_SCRIPT;
        let script = format!(
            "cd /usr/bin; {setup}\n{hook}\n\
             eval \"$PROMPT_COMMAND\"\n\
             echo hello_wsl\n\
             eval \"$PROMPT_COMMAND\""
        );
        let ran = std::process::Command::new("/bin/bash")
            .args(["--norc", "--noprofile", "-c", &script])
            .env("LC_ALL", "en_US.UTF-8")
            .output()
            .unwrap();
        let mut engine = crate::engine::TerminalEngine::new(80, 24, "PC");
        engine.feed_bytes(&ran.stdout);
        assert_eq!(engine.blocks().len(), 1, "{:?}", engine.blocks());
        assert_eq!(engine.blocks()[0].command, "echo hello_wsl");
        assert_eq!(engine.blocks()[0].plain_output().trim(), "hello_wsl");
        assert!(!engine.is_command_running());
    }
}
