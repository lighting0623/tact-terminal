use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use parking_lot::Mutex;

use crate::dialect::Dialect;
use crate::paths::{folder_of_git, from_git_bash};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntryInfo {
    pub name: String,
    pub is_dir: bool,
}

/// Environment abstraction powering completion for BOTH local sessions and
/// remote SSH sessions (where `list_dir` uses SFTP and `run_generator` uses
/// an out-of-band multiplexed SSH exec channel!).
#[async_trait]
pub trait CompletionEnv: Send + Sync {
    async fn list_dir(&self, dir: &str) -> Result<Vec<DirEntryInfo>>;
    async fn run_generator(&self, shell_cmd: &str, cwd: &str) -> Result<Vec<String>>;
    async fn list_path_executables(&self) -> Result<Vec<String>>;
    fn ssh_hosts(&self) -> Vec<(String, String)>;
    fn home_dir(&self) -> String;

    /// How the shell there reads what is typed.
    fn dialect(&self) -> Dialect {
        Dialect::Posix
    }

    /// The same without running anything there, for a host that keeps a record of every command.
    fn quiet(&self) -> Option<Arc<dyn CompletionEnv>> {
        None
    }

    /// Whether it did without something, because it would have taken a command.
    fn left_out(&self) -> bool {
        false
    }

    /// Whether it is known which commands there are.
    fn knows_commands(&self) -> bool {
        true
    }
}

/// How long the output of a command is good for the next keystrokes.
pub const LINES_KEPT_FOR: Duration = Duration::from_secs(4);

type Printed = (Instant, Vec<String>);

/// What commands have printed, by the command and the directory.
#[derive(Default)]
pub struct LinesCache(Mutex<HashMap<(String, String), Printed>>);

impl LinesCache {
    pub fn get(&self, command: &str, cwd: &str, max_age: Duration) -> Option<Vec<String>> {
        let kept = self.0.lock();
        let (at, lines) = kept.get(&(command.to_string(), cwd.to_string()))?;
        (at.elapsed() < max_age).then(|| lines.clone())
    }

    pub fn keep(&self, command: &str, cwd: &str, lines: &[String]) {
        let key = (command.to_string(), cwd.to_string());
        self.0.lock().insert(key, (Instant::now(), lines.to_vec()));
    }
}

/// What is there on this computer.
pub struct LocalCompletionEnv {
    /// The program that is typed into.
    shell: String,
    ssh_hosts_fn: Box<dyn Fn() -> Vec<(String, String)> + Send + Sync>,
    cached_lines: LinesCache,
    cached_bins: Mutex<Option<(Instant, Vec<String>)>>,
    #[cfg(windows)]
    wsl_home: std::sync::OnceLock<String>,
}

impl LocalCompletionEnv {
    pub fn new(
        shell: &str,
        ssh_hosts_fn: impl Fn() -> Vec<(String, String)> + Send + Sync + 'static,
    ) -> Self {
        Self {
            shell: shell.to_string(),
            ssh_hosts_fn: Box::new(ssh_hosts_fn),
            cached_lines: LinesCache::default(),
            cached_bins: Mutex::new(None),
            #[cfg(windows)]
            wsl_home: std::sync::OnceLock::new(),
        }
    }

    /// Git Bash has names of its own for the folders of Windows. This is where Git is installed.
    fn git_folder(&self) -> Option<String> {
        let is_git_bash = cfg!(windows) && self.dialect() == Dialect::Posix;
        is_git_bash.then(|| folder_of_git(&self.shell))
    }

    fn folder(&self, path: &str) -> PathBuf {
        match self.git_folder() {
            Some(git) => expand_local_tilde(&from_git_bash(path, &git)),
            None => expand_local_tilde(path),
        }
    }

    async fn run(&self, shell_cmd: &str, cwd: &str) -> Result<Vec<String>> {
        let dir = self.folder(cwd);
        let work_dir = if dir.exists() {
            dir
        } else {
            dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
        };
        #[cfg(not(windows))]
        let fut = tokio::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(shell_cmd)
            .current_dir(work_dir)
            .env("PATH", shell_path().await)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();

        #[cfg(windows)]
        let fut = if self.dialect() == Dialect::Wsl {
            let wsl_cd = if cwd.trim().is_empty() { "~" } else { cwd };
            let mut cmd = tokio::process::Command::new("wsl.exe");
            cmd.args(["--cd", wsl_cd, "--exec", "sh", "-c", shell_cmd])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            cmd.output()
        } else {
            // The commands are written for bash. PowerShell only knows most of what is in them.
            let mut cmd = match git_bash() {
                Some(bash) => {
                    let mut cmd = tokio::process::Command::new(bash);
                    cmd.arg("-c").arg(shell_cmd);
                    cmd
                }
                None => powershell(&for_powershell(shell_cmd)),
            };
            cmd.current_dir(work_dir)
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true)
                .output()
        };

        // On Windows it already takes a while until the shell has started.
        let patience = if cfg!(windows) { 2500 } else { 800 };
        let output = tokio::time::timeout(Duration::from_millis(patience), fut).await??;
        if !output.status.success() {
            return Ok(Vec::new());
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(ToOwned::to_owned)
            .collect())
    }
}

#[async_trait]
impl CompletionEnv for LocalCompletionEnv {
    async fn list_dir(&self, dir: &str) -> Result<Vec<DirEntryInfo>> {
        #[cfg(windows)]
        if self.dialect() == Dialect::Wsl {
            let target = dir.trim();
            let script = r#"target="$1"
case "$target" in
  ""|"~") target="$HOME" ;;
  "~/"*) target="$HOME/${target#\~/}" ;;
esac
cd -- "$target" 2>/dev/null || exit 1
for f in .* *; do
  [ "$f" = "." ] || [ "$f" = ".." ] && continue
  [ -e "$f" ] || [ -L "$f" ] || continue
  if [ -d "$f" ]; then
    printf 'd\t%s\n' "$f"
  else
    printf 'f\t%s\n' "$f"
  fi
done"#;
            let mut cmd = tokio::process::Command::new("wsl.exe");
            cmd.args(["--exec", "sh", "-c", script, "sh", target])
                .creation_flags(CREATE_NO_WINDOW)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            let out = tokio::time::timeout(Duration::from_millis(2500), cmd.output()).await??;
            if !out.status.success() {
                return Ok(Vec::new());
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let mut list: Vec<DirEntryInfo> = text
                .lines()
                .filter_map(|line| {
                    let (kind, name) = line.split_once('\t')?;
                    (!name.is_empty()).then(|| DirEntryInfo {
                        name: name.to_string(),
                        is_dir: kind == "d",
                    })
                })
                .collect();
            list.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
            return Ok(list);
        }

        let expanded = self.folder(dir);
        tokio::task::spawn_blocking(move || {
            let mut out: Vec<DirEntryInfo> = entries_of(&expanded)?
                .map(|entry| DirEntryInfo {
                    name: entry.file_name().to_string_lossy().to_string(),
                    is_dir: leads_to_dir(&entry),
                })
                .collect();
            out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
            Ok(out)
        })
        .await?
    }

    async fn run_generator(&self, shell_cmd: &str, cwd: &str) -> Result<Vec<String>> {
        if let Some(lines) = self.cached_lines.get(shell_cmd, cwd, LINES_KEPT_FOR) {
            return Ok(lines);
        }
        // What does not work is not tried again at every keystroke either.
        let lines = self.run(shell_cmd, cwd).await.unwrap_or_default();
        self.cached_lines.keep(shell_cmd, cwd, &lines);
        Ok(lines)
    }

    async fn list_path_executables(&self) -> Result<Vec<String>> {
        {
            let guard = self.cached_bins.lock();
            if let Some((ts, bins)) = guard.as_ref()
                && ts.elapsed() < Duration::from_secs(60)
            {
                return Ok(bins.clone());
            }
        }

        #[cfg(windows)]
        if self.dialect() == Dialect::Wsl {
            let script = r#"IFS=:; for d in $PATH; do [ -d "$d" ] && ls -1 "$d" 2>/dev/null; done | sort -u"#;
            let bins = self.run(script, "~").await.unwrap_or_default();
            *self.cached_bins.lock() = Some((Instant::now(), bins.clone()));
            return Ok(bins);
        }

        let mut path_var = shell_path().await.to_string();
        if let Some(git) = self.git_folder() {
            path_var += &format!(r";{git}\usr\bin;{git}\mingw64\bin");
        }
        let bins = tokio::task::spawn_blocking(move || executables_on(&path_var)).await?;
        *self.cached_bins.lock() = Some((Instant::now(), bins.clone()));
        Ok(bins)
    }

    fn ssh_hosts(&self) -> Vec<(String, String)> {
        (self.ssh_hosts_fn)()
    }

    fn home_dir(&self) -> String {
        #[cfg(windows)]
        if self.dialect() == Dialect::Wsl {
            return self
                .wsl_home
                .get_or_init(|| {
                    use std::os::windows::process::CommandExt;
                    std::process::Command::new("wsl.exe")
                        .args(["--exec", "sh", "-c", "printf '%s' \"$HOME\""])
                        .creation_flags(CREATE_NO_WINDOW)
                        .output()
                        .ok()
                        .filter(|o| o.status.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "/".into())
                })
                .clone();
        }
        dirs::home_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "/".into())
    }

    fn dialect(&self) -> Dialect {
        Dialect::of(&self.shell)
    }
}

/// `command`, which is written for bash, in the words of PowerShell.
#[cfg_attr(not(windows), allow(dead_code))]
fn for_powershell(command: &str) -> String {
    command
        .replace("2>/dev/null", "2>$null")
        .replace("| head -n ", "| Select-Object -First ")
}

/// Runs `command` out of sight. What it prints is UTF-8, which it is not by itself on a Chinese Windows.
#[cfg(windows)]
pub fn powershell(command: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new("powershell.exe");
    let command = format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; {command}");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &command])
        .creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The bash that comes with Git for Windows, wherever that is installed.
#[cfg(windows)]
pub fn git_bash() -> Option<PathBuf> {
    static BASH: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let find = || {
        let path_var = std::env::var_os("PATH").unwrap_or_default();
        let beside_git = std::env::split_paths(&path_var)
            .filter(|dir| dir.join("git.exe").is_file())
            .filter_map(|dir| dir.parent().map(Path::to_path_buf));
        let folder = |variable: &str, below: &str| {
            std::env::var_os(variable).map(|dir| PathBuf::from(dir).join(below))
        };
        let usual = [
            folder("ProgramFiles", "Git"),
            folder("LOCALAPPDATA", r"Programs\Git"),
        ];
        let folders = usual.into_iter().flatten().chain(beside_git);
        let programs = folders.flat_map(|git| {
            [r"bin\bash.exe", r"usr\bin\bash.exe"].map(|program| git.join(program))
        });
        programs.into_iter().find(|bash| bash.is_file())
    };
    BASH.get_or_init(find).clone()
}

/// What is in a folder, without what Windows keeps there for itself, such as `desktop.ini`.
pub fn entries_of(dir: &Path) -> std::io::Result<impl Iterator<Item = std::fs::DirEntry>> {
    #[cfg(windows)]
    let is_shown = |entry: &std::fs::DirEntry| {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN_AND_SYSTEM: u32 = 0x2 | 0x4;
        !entry
            .metadata()
            .is_ok_and(|m| m.file_attributes() & HIDDEN_AND_SYSTEM == HIDDEN_AND_SYSTEM)
    };
    #[cfg(not(windows))]
    let is_shown = |_: &std::fs::DirEntry| true;
    Ok(std::fs::read_dir(dir)?.flatten().filter(is_shown))
}

/// Whether a directory entry is a directory, or a link to one.
pub fn leads_to_dir(entry: &std::fs::DirEntry) -> bool {
    match entry.file_type() {
        Ok(ft) if ft.is_symlink() => entry.path().is_dir(),
        Ok(ft) => ft.is_dir(),
        Err(_) => false,
    }
}

/// `PATH` as the user's own shell sets it up. An app opened from the Dock or Finder only inherits
/// the bare system default, which lacks Homebrew, language toolchains and the like.
#[cfg(not(windows))]
async fn shell_path() -> &'static str {
    static PATH: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();
    PATH.get_or_init(|| async {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        match ask_for_path(&shell, Duration::from_secs(4)).await {
            Some(path) => path,
            None => std::env::var("PATH").unwrap_or_default(),
        }
    })
    .await
}

/// Start `shell` the way a new terminal does and have it print its `PATH`.
#[cfg(not(windows))]
async fn ask_for_path(shell: &str, patience: Duration) -> Option<String> {
    // The markers set the value apart from anything the startup files print.
    let answer = tokio::process::Command::new(shell)
        .args(["-l", "-i", "-c", r#"printf '\001%s\001' "$PATH""#])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(patience, answer).await.ok()?.ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let path = text.split('\u{1}').nth(1)?;
    (!path.is_empty()).then(|| path.to_owned())
}

#[cfg(windows)]
async fn shell_path() -> &'static str {
    static PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PATH.get_or_init(|| std::env::var("PATH").unwrap_or_default())
}

pub(crate) fn executables_on(path_var: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    for dir in std::env::split_paths(path_var) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if let Ok(ft) = entry.file_type()
                    && (ft.is_file() || ft.is_symlink())
                    && let Some(name) = entry.file_name().to_str()
                    && !name.starts_with('.')
                {
                    #[cfg(windows)]
                    {
                        let lower = name.to_ascii_lowercase();
                        if let Some(stem) = lower
                            .strip_suffix(".exe")
                            .or_else(|| lower.strip_suffix(".cmd"))
                            .or_else(|| lower.strip_suffix(".bat"))
                            .or_else(|| lower.strip_suffix(".com"))
                        {
                            seen.insert(name[..stem.len()].to_string());
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        seen.insert(name.to_string());
                    }
                }
            }
        }
    }
    let mut bins: Vec<String> = seen.into_iter().collect();
    bins.sort();
    bins
}

fn expand_local_tilde(path: &str) -> PathBuf {
    if path == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    }
    let slashes: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    if let Some(rest) = path.strip_prefix('~').and_then(|p| p.strip_prefix(slashes)) {
        return dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("/"))
            .join(rest);
    }
    Path::new(path).to_path_buf()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// What `ask_for_path` gets from a shell that runs `startup` before the command.
    async fn path_after(startup: &str) -> Option<String> {
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!("tact-shell-{}-{id}", std::process::id()));
        // Called as `shell -l -i -c <command>`.
        std::fs::write(&file, format!("#!/bin/sh\n{startup}\neval \"$4\"\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = ask_for_path(file.to_str().unwrap(), Duration::from_millis(1500)).await;
        std::fs::remove_file(&file).unwrap();
        path
    }

    #[tokio::test]
    async fn learns_the_path_from_the_startup_files() {
        assert_eq!(
            path_after("echo 'Last login: today'; PATH=/opt/demo/bin:/usr/bin:/bin").await,
            Some("/opt/demo/bin:/usr/bin:/bin".into())
        );
        // A shell that never gets to the command must not hold anything up.
        assert_eq!(path_after("exit 1").await, None);
        assert_eq!(path_after("exec sleep 20").await, None);
        assert_eq!(
            ask_for_path("/no/such/shell", Duration::from_secs(1)).await,
            None
        );
    }

    #[tokio::test]
    async fn the_real_shell_answers_too() {
        let path = ask_for_path("/bin/sh", Duration::from_secs(4)).await;
        assert!(path.is_some_and(|p| p.split(':').any(|dir| dir == "/bin")));
    }

    #[test]
    fn powershell_is_asked_in_its_own_words() {
        assert_eq!(
            for_powershell("git branch -a --format='%(refname:short)' 2>/dev/null | head -n 50"),
            "git branch -a --format='%(refname:short)' 2>$null | Select-Object -First 50"
        );
    }

    #[test]
    fn commands_are_the_programs_on_the_path() {
        let found = executables_on("/bin:/no/such/dir");
        assert!(found.iter().any(|name| name == "sh"));
        assert!(
            found.windows(2).all(|w| w[0] < w[1]),
            "sorted, without duplicates"
        );
    }
}

#[cfg(test)]
mod common_tests {
    use super::*;

    #[test]
    fn executables_on_ignores_subdirectories() {
        let dir = std::env::temp_dir().join(format!("tact-path-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("doc")).unwrap();
        let sample_name = if cfg!(windows) {
            "tact_sample.exe"
        } else {
            "tact_sample"
        };
        std::fs::write(dir.join(sample_name), b"").unwrap();

        let found = executables_on(dir.to_str().unwrap());
        let _ = std::fs::remove_dir_all(&dir);

        assert!(!found.iter().any(|name| name == "doc"));
        assert!(found.iter().any(|name| name == "tact_sample"));
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn finds_what_is_on_this_computer() {
        for (shell, folder) in [
            ("powershell.exe", r"C:\Windows"),
            ("cmd.exe", r"C:\Windows"),
            ("bash.exe", "/c/Windows"),
        ] {
            let env = LocalCompletionEnv::new(shell, Vec::new);
            let entries = env.list_dir(folder).await.expect(shell);
            let system = entries.iter().find(|e| e.name == "System32");
            assert!(system.is_some_and(|e| e.is_dir), "{shell}");

            let above = env.list_dir(r"C:\").await.expect(shell);
            assert!(above.iter().any(|e| e.name == "Windows"), "{shell}");
            assert!(!above.iter().any(|e| e.name == "$Recycle.Bin"), "{shell}");

            let programs = env.list_path_executables().await.expect(shell);
            assert!(
                programs.iter().any(|p| p.eq_ignore_ascii_case("cmd")),
                "{shell}"
            );

            let printed = env.run_generator("echo one 2>/dev/null | head -n 1", folder);
            assert_eq!(printed.await.expect(shell), ["one"], "{shell}");
        }
    }
}
