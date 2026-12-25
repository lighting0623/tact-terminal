use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use parking_lot::Mutex;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use term_core::{
    BASH_HOOK_SCRIPT, FISH_HOOK_SCRIPT, POWERSHELL_HOOK_SCRIPT, TerminalEngine, ZSH_HOOK_SCRIPT,
};
use tokio::sync::mpsc;

#[cfg(windows)]
use crate::receipt::Receipt;

/// One locally installed interactive shell detected for Settings -> Default Shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellOption {
    pub label: String,
    pub path: String,
}

/// Whether the messages of a program in the console come after all the text that it has printed before.
/// Most consoles of Windows are late with the text. Since Windows 11 24H2 and Server 2025 they catch up on
/// it at the marks that our scripts for bash, zsh and fish set.
pub(crate) fn keeps_order(engine: &TerminalEngine) -> bool {
    #[cfg(windows)]
    if windows_version::OsVersion::current().build >= 26100 {
        return true;
    }
    !engine.is_console_late()
}

/// Detect available local shells in priority order across macOS, Windows, and Linux.
pub fn detect_available_shells() -> Vec<ShellOption> {
    let mut out: Vec<ShellOption> = Vec::new();
    let mut push_unique = |label: &str, path: PathBuf| {
        if !path.is_file() {
            return;
        }
        let path_str = path.to_string_lossy().to_string();
        if !out
            .iter()
            .any(|o| o.path.eq_ignore_ascii_case(&path_str) || o.label == label)
        {
            out.push(ShellOption {
                label: label.to_string(),
                path: path_str,
            });
        }
    };

    #[cfg(windows)]
    {
        if let Some(p) = find_on_path("pwsh.exe") {
            push_unique("PowerShell 7 (pwsh)", p);
        }
        push_unique(
            "PowerShell 7 (pwsh)",
            PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe"),
        );

        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        if let Some(p) = find_on_path("powershell.exe") {
            push_unique("Windows PowerShell", p);
        }
        push_unique(
            "Windows PowerShell",
            PathBuf::from(&sys_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        );

        if let Some(p) = term_completer::git_bash() {
            push_unique("Git Bash", p);
        }

        if wsl_has_distro() {
            if let Some(p) = find_on_path("wsl.exe") {
                push_unique("WSL (Linux 子系统)", p);
            } else {
                push_unique(
                    "WSL (Linux 子系统)",
                    PathBuf::from(&sys_root).join(r"System32\wsl.exe"),
                );
            }
        }

        if let Ok(comspec) = std::env::var("ComSpec") {
            push_unique("命令提示符 (cmd.exe)", PathBuf::from(comspec));
        }
        push_unique(
            "命令提示符 (cmd.exe)",
            PathBuf::from(&sys_root).join(r"System32\cmd.exe"),
        );
    }

    #[cfg(not(windows))]
    {
        if let Ok(env_shell) = std::env::var("SHELL")
            && !env_shell.trim().is_empty()
        {
            let p = PathBuf::from(env_shell.trim());
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("shell");
            push_unique(&format!("系统默认 ({name})"), p);
        }
        for &(label, candidate) in &[
            ("Zsh (/bin/zsh)", "/bin/zsh"),
            ("Zsh (Homebrew)", "/opt/homebrew/bin/zsh"),
            ("Bash (/bin/bash)", "/bin/bash"),
            ("Bash (Homebrew)", "/opt/homebrew/bin/bash"),
            ("Fish (Homebrew)", "/opt/homebrew/bin/fish"),
            ("Fish (/usr/local/bin/fish)", "/usr/local/bin/fish"),
            ("Fish (/usr/bin/fish)", "/usr/bin/fish"),
        ] {
            push_unique(label, PathBuf::from(candidate));
        }
    }

    out
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Resolve the shell executable path given an optional user-configured default shell.
pub fn resolve_default_shell(preferred: Option<&str>) -> String {
    if let Some(pref) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        let is_wsl = Path::new(pref)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("wsl"));
        if !is_wsl || wsl_has_distro() {
            if Path::new(pref).is_file() {
                return pref.to_string();
            }
            if let Some(found) = find_on_path(pref) {
                return found.to_string_lossy().to_string();
            }
        }
    }
    if let Some(first) = detect_available_shells().into_iter().next() {
        return first.path;
    }
    #[cfg(windows)]
    {
        "powershell.exe".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string())
    }
}

/// What a shell runs in. There is none any more once it has been closed.
type Console = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;

pub struct LocalPtyHandle {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    console: Console,
    shell: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    pub shell_path: String,
    /// True when Tact injected a Warp shell-integration hook (`zsh`/`bash`/`fish`/`pwsh`).
    pub hook_injected: bool,
    #[cfg(windows)]
    receipt: Option<Receipt>,
}

impl LocalPtyHandle {
    /// Spawn a local interactive shell with automatic Warp-style shell hooks injected.
    pub fn spawn(
        cols: u16,
        rows: u16,
        initial_cwd: Option<PathBuf>,
        output_tx: mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<Self> {
        Self::spawn_with_shell(cols, rows, initial_cwd, None, output_tx)
    }

    /// Spawn a local interactive shell, honoring an optional user-configured default shell path.
    pub fn spawn_with_shell(
        cols: u16,
        rows: u16,
        initial_cwd: Option<PathBuf>,
        preferred_shell: Option<&str>,
        output_tx: mpsc::UnboundedSender<Vec<u8>>,
    ) -> Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("failed to allocate local PTY")?;

        let shell_path = resolve_default_shell(preferred_shell);
        let shell_name = Path::new(&shell_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sh")
            .to_ascii_lowercase();

        let init_dir = prepare_shell_init_dir()?;
        let mut cmd = CommandBuilder::new(&shell_path);

        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "Tact");
        cmd.env("POWERLEVEL9K_INSTANT_PROMPT", "off");
        cmd.env("STARSHIP_LOG", "error");
        #[cfg(target_os = "macos")]
        if let Some(lang) = missing_lang() {
            cmd.env("LANG", lang);
        }

        if shell_name != "wsl"
            && let Some(dir) = initial_cwd.clone().or_else(dirs::home_dir)
        {
            cmd.cwd(dir);
        }

        #[cfg(windows)]
        let receipt = Receipt::new();

        let hook_injected = match shell_name.as_str() {
            "zsh" => {
                let orig_zdotdir = std::env::var("ZDOTDIR").unwrap_or_default();
                cmd.env("__MT_ORIG_ZDOTDIR", orig_zdotdir);
                cmd.env("__MT_ZDOTDIR", init_dir.to_string_lossy().to_string());
                cmd.env("ZDOTDIR", init_dir.to_string_lossy().to_string());
                cmd.arg("-l");
                true
            }
            "bash" => {
                // Without this, the profile of Git Bash goes home wherever it has been started.
                #[cfg(windows)]
                {
                    cmd.env("CHERE_INVOKING", "1");
                    let has_locale = ["LC_ALL", "LC_CTYPE", "LANG"]
                        .iter()
                        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
                    if !has_locale {
                        cmd.env("LANG", "C.UTF-8");
                    }
                }
                let rc = init_dir.join("mt_bashrc.sh");
                cmd.arg("--rcfile");
                cmd.arg(rc.to_string_lossy().to_string());
                cmd.arg("-i");
                true
            }
            "fish" => {
                let hook = init_dir.join("mt_fish_hook.fish");
                cmd.arg("-C");
                cmd.arg(format!("source '{}'", hook.display()));
                true
            }
            "pwsh" | "powershell" => {
                #[cfg(windows)]
                if let Some(receipt) = &receipt {
                    cmd.env("__MT_READ", receipt.name());
                }
                let hook = init_dir.join("mt_pwsh_hook.ps1");
                cmd.arg("-NoLogo");
                cmd.arg("-NoExit");
                cmd.arg("-ExecutionPolicy");
                cmd.arg("Bypass");
                cmd.arg("-File");
                cmd.arg(hook.to_string_lossy().to_string());
                true
            }
            "wsl" => {
                let win_home = dirs::home_dir();
                let start_cd = initial_cwd
                    .as_ref()
                    .filter(|p| win_home.as_ref() != Some(*p))
                    .map(|p| p.to_string_lossy().to_string())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "~".to_string());
                for (k, v) in term_core::hooks::wsl_bootstrap_env() {
                    cmd.env(k, v);
                }
                let prev_wslenv = std::env::var("WSLENV").unwrap_or_default();
                let extra =
                    "__MT_WSL_BOOT:__MT_WSL_BASH:__MT_WSL_ZSH:__MT_WSL_FISH:TERM_PROGRAM:COLORTERM";
                let wslenv = if prev_wslenv.trim().is_empty() {
                    extra.to_string()
                } else {
                    format!("{}:{extra}", prev_wslenv.trim_end_matches(':'))
                };
                cmd.env("WSLENV", wslenv);
                cmd.arg("--cd");
                cmd.arg(start_cd);
                cmd.arg("--exec");
                cmd.arg("sh");
                cmd.arg("-c");
                cmd.arg(term_core::hooks::WSL_EXEC_SH_ARG);
                true
            }
            "cmd" => false,
            _ => {
                #[cfg(not(windows))]
                cmd.arg("-l");
                false
            }
        };

        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("failed to spawn shell {shell_path}"))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .context("failed to clone PTY reader")?;
        let writer = pair
            .master
            .take_writer()
            .context("failed to take PTY writer")?;

        std::thread::Builder::new()
            .name("local-pty-reader".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let is_wanted = output_tx.send(buf[..n].to_vec()).is_ok();
                            // Windows cannot close a console before all of its output is read.
                            if !is_wanted && cfg!(not(windows)) {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .context("failed to spawn PTY reader thread")?;

        let console: Console = Arc::new(Mutex::new(Some(pair.master)));
        #[cfg(windows)]
        let shell = {
            let shell = child.clone_killer();
            close_after(child, Arc::clone(&console))?;
            shell
        };
        #[cfg(not(windows))]
        let shell = child;

        Ok(Self {
            writer: Arc::new(Mutex::new(writer)),
            console,
            shell: Mutex::new(shell),
            shell_path,
            hook_injected,
            #[cfg(windows)]
            receipt,
        })
    }

    /// Call when a message has been read that came as a title. The shell waits for that.
    pub fn confirm_title(&self) {
        #[cfg(windows)]
        if let Some(receipt) = &self.receipt {
            receipt.give();
        }
    }

    pub fn write_bytes(&self, data: &[u8]) -> Result<()> {
        let mut w = self.writer.lock();
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        if let Some(console) = self.console.lock().as_ref() {
            console.resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })?;
        }
        Ok(())
    }

    pub fn kill(&self) {
        let _ = self.shell.lock().kill();
    }
}

/// Whether Windows Subsystem for Linux actually has at least one installed distribution
/// (as opposed to the bare `C:\Windows\System32\wsl.exe` inbox stub on fresh Windows installs).
pub fn wsl_has_distro() -> bool {
    #[cfg(not(windows))]
    {
        false
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::sync::OnceLock;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        static HAS_WSL: OnceLock<bool> = OnceLock::new();
        *HAS_WSL.get_or_init(|| {
            let Ok(out) = std::process::Command::new("wsl.exe")
                .args(["-l", "-q"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            else {
                return false;
            };
            if !out.status.success() {
                return false;
            }
            // `wsl.exe -l -q` outputs UTF-16LE on Windows; stripping NUL bytes yields clean distro names.
            let cleaned: Vec<u8> = out.stdout.into_iter().filter(|&b| b != 0).collect();
            let text = String::from_utf8_lossy(&cleaned);
            text.lines().any(|line| !line.trim().is_empty())
        })
    }
}

/// The Finder does not tell the programs that it starts how text is encoded. Without that, bash takes
/// Chinese letters for keys. For zsh, `/etc/zprofile` sets the same.
#[cfg(target_os = "macos")]
fn missing_lang() -> Option<&'static str> {
    let is_told = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    if is_told {
        return None;
    }
    let names = ["C.UTF-8", "en_US.UTF-8"];
    let is_there = |name: &&str| Path::new("/usr/share/locale").join(name).is_dir();
    names.into_iter().find(is_there)
}

/// On Windows a console stays when its shell has ended, so nobody would notice, and what the shell
/// has started would go on out of sight.
#[cfg(windows)]
fn close_after(
    mut shell: Box<dyn portable_pty::Child + Send + Sync>,
    console: Console,
) -> Result<()> {
    let wait = move || {
        let _ = shell.wait();
        // Closing takes until the last output has been read. It is not locked for that long.
        let console = console.lock().take();
        drop(console);
    };
    std::thread::Builder::new()
        .name("local-pty-end".into())
        .spawn(wait)
        .context("failed to spawn PTY end thread")?;
    Ok(())
}

fn prepare_shell_init_dir() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("my-terminal-shell-init-v1");
    fs::create_dir_all(&dir)?;

    // Zsh ZDOTDIR wrapper files: cleanly load user's real dotfiles, then install our hooks.
    fs::write(
        dir.join(".zshenv"),
        r#"ZDOTDIR="${__MT_ORIG_ZDOTDIR:-$HOME}"
[ -f "$ZDOTDIR/.zshenv" ] && source "$ZDOTDIR/.zshenv"
ZDOTDIR="$__MT_ZDOTDIR"
"#,
    )?;

    fs::write(
        dir.join(".zprofile"),
        r#"ZDOTDIR="${__MT_ORIG_ZDOTDIR:-$HOME}"
[ -f "$ZDOTDIR/.zprofile" ] && source "$ZDOTDIR/.zprofile"
ZDOTDIR="$__MT_ZDOTDIR"
"#,
    )?;

    fs::write(
        dir.join(".zshrc"),
        r#"ZDOTDIR="${__MT_ORIG_ZDOTDIR:-$HOME}"
[ -f "$ZDOTDIR/.zshrc" ] && source "$ZDOTDIR/.zshrc"
[ -f "$__MT_ZDOTDIR/mt_zsh_hook.zsh" ] && source "$__MT_ZDOTDIR/mt_zsh_hook.zsh"
"#,
    )?;

    fs::write(
        dir.join(".zlogin"),
        r#"ZDOTDIR="${__MT_ORIG_ZDOTDIR:-$HOME}"
[ -f "$ZDOTDIR/.zlogin" ] && source "$ZDOTDIR/.zlogin"
"#,
    )?;

    fs::write(dir.join("mt_zsh_hook.zsh"), ZSH_HOOK_SCRIPT)?;

    // Bash rcfile wrapper (forward slashes ensure Git Bash on Windows sources it cleanly)
    let bash_hook_path = dir.join("mt_bash_hook.sh");
    fs::write(&bash_hook_path, BASH_HOOK_SCRIPT)?;
    let bash_hook_posix = bash_hook_path.to_string_lossy().replace('\\', "/");
    fs::write(
        dir.join("mt_bashrc.sh"),
        format!(
            r#"[ -f /etc/profile ] && source /etc/profile
[ -f "$HOME/.bashrc" ] && source "$HOME/.bashrc"
source '{bash_hook_posix}'
"#
        ),
    )?;

    // Fish hook
    fs::write(dir.join("mt_fish_hook.fish"), FISH_HOOK_SCRIPT)?;

    // PowerShell hook (UTF-8 with BOM so Windows PowerShell 5.1 parses cleanly)
    let mut pwsh_bytes = Vec::with_capacity(3 + POWERSHELL_HOOK_SCRIPT.len());
    pwsh_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    pwsh_bytes.extend_from_slice(POWERSHELL_HOOK_SCRIPT.as_bytes());
    fs::write(dir.join("mt_pwsh_hook.ps1"), pwsh_bytes)?;

    Ok(dir)
}
