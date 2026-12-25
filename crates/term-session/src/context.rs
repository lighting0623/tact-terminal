use std::path::Path;
use std::time::Duration;

use term_ssh::SshConnection;

/// Rich Warp-style live prompt context (Git branch + changed file count + `+insertions -deletions`
/// + modified files preview + recent branches + Python/Node/K8s environment badges).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptContextInfo {
    pub git_branch: Option<String>,
    pub git_changed_files: usize,
    pub git_insertions: usize,
    pub git_deletions: usize,
    /// Up to 20 `(status_code, path)` entries (e.g. `("M", "src/main.rs")`) for the interactive Git popover.
    pub git_files: Vec<(String, String)>,
    /// Local branches for quick one-click `git checkout` from the Git popover.
    pub git_branches: Vec<String>,
    /// Active Python virtualenv / Conda env name (e.g. `.venv`, `py311`).
    pub python_env: Option<String>,
    /// Detected Node.js version (shown when project contains `package.json`).
    pub node_version: Option<String>,
    /// Current Kubernetes context from `~/.kube/config`.
    pub k8s_context: Option<String>,
}

impl PromptContextInfo {
    pub fn has_git_changes(&self) -> bool {
        self.git_changed_files > 0 || self.git_insertions > 0 || self.git_deletions > 0
    }
}

/// Single POSIX command that collects Git branch, porcelain file list, staged+unstaged numstat,
/// recent local branches, and lightweight runtime hints in one fast round-trip (works on local & SSH!).
const CONTEXT_PROBE_SCRIPT: &str = r#"if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  BR=$(git symbolic-ref --short HEAD 2>/dev/null || git rev-parse --short HEAD 2>/dev/null)
  printf '__BR__%s\n' "$BR"
  git status --porcelain=v1 -uall 2>/dev/null | head -n 200 | sed 's/^/__ST__/'
  git diff --numstat 2>/dev/null | sed 's/^/__NS__/'
  git diff --cached --numstat 2>/dev/null | sed 's/^/__NS__/'
  git for-each-ref --count=12 --sort=-committerdate --format='__LB__%(refname:short)' refs/heads/ 2>/dev/null
fi
if [ -n "$VIRTUAL_ENV" ]; then
  printf '__PY__%s\n' "$(basename "$VIRTUAL_ENV")"
elif [ -n "$CONDA_DEFAULT_ENV" ]; then
  printf '__PY__%s\n' "$CONDA_DEFAULT_ENV"
elif [ -d .venv ]; then
  printf '__PY__.venv\n'
elif [ -d venv ]; then
  printf '__PY__venv\n'
fi
if [ -f package.json ] && command -v node >/dev/null 2>&1; then
  printf '__ND__%s\n' "$(node -v 2>/dev/null)"
fi
if [ -r "${KUBECONFIG:-$HOME/.kube/config}" ]; then
  KC=$(awk '/^current-context:/{gsub(/^current-context:[[:space:]]*/, ""); gsub(/["'\'']/, ""); print; exit}' "${KUBECONFIG:-$HOME/.kube/config}" 2>/dev/null)
  [ -n "$KC" ] && printf '__K8__%s\n' "$KC"
fi"#;

/// Probe local directory context asynchronously with a short timeout (never blocks UI!).
pub async fn probe_local_context(cwd: &str) -> PromptContextInfo {
    if cwd.trim().is_empty() {
        return PromptContextInfo::default();
    }
    #[cfg(windows)]
    if cwd.starts_with('/') {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = tokio::process::Command::new("wsl.exe");
        cmd.args(["--cd", cwd, "--exec", "sh", "-c", CONTEXT_PROBE_SCRIPT])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        return match tokio::time::timeout(Duration::from_secs(2), cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => {
                parse_probe_output(&String::from_utf8_lossy(&out.stdout))
            }
            _ => PromptContextInfo::default(),
        };
    }
    if !Path::new(cwd).exists() {
        return PromptContextInfo::default();
    }
    #[cfg(not(windows))]
    {
        let fut = tokio::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(CONTEXT_PROBE_SCRIPT)
            .current_dir(cwd)
            .output();
        match tokio::time::timeout(Duration::from_secs(2), fut).await {
            Ok(Ok(out)) => parse_probe_output(&String::from_utf8_lossy(&out.stdout)),
            _ => PromptContextInfo::default(),
        }
    }
    #[cfg(windows)]
    {
        probe_local_context_windows(cwd).await
    }
}

#[cfg(windows)]
async fn probe_local_context_windows(cwd: &str) -> PromptContextInfo {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    async fn run_cmd(program: &str, args: &[&str], cwd: &str) -> Option<String> {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .creation_flags(CREATE_NO_WINDOW);
        let out = tokio::time::timeout(Duration::from_millis(1200), cmd.output())
            .await
            .ok()?
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).to_string())
    }

    let mut info = PromptContextInfo::default();
    if run_cmd("git", &["rev-parse", "--is-inside-work-tree"], cwd)
        .await
        .is_some()
    {
        if let Some(br) = run_cmd("git", &["symbolic-ref", "--short", "HEAD"], cwd)
            .await
            .or(run_cmd("git", &["rev-parse", "--short", "HEAD"], cwd).await)
        {
            let trimmed = br.trim();
            if !trimmed.is_empty() {
                info.git_branch = Some(trimmed.to_string());
            }
        }
        if let Some(st) = run_cmd("git", &["status", "--porcelain=v1", "-uall"], cwd).await {
            for line in st.lines().take(200) {
                if line.len() >= 3 {
                    info.git_changed_files += 1;
                    if info.git_files.len() < 20 {
                        let code = line[..2].trim().to_string();
                        let file = line[3..].trim().to_string();
                        info.git_files
                            .push((if code.is_empty() { "M".into() } else { code }, file));
                    }
                }
            }
        }
        for args in [
            &["diff", "--numstat"][..],
            &["diff", "--cached", "--numstat"][..],
        ] {
            if let Some(ns) = run_cmd("git", args, cwd).await {
                for line in ns.lines() {
                    let mut parts = line.split('\t');
                    info.git_insertions += parts
                        .next()
                        .and_then(|s| s.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    info.git_deletions += parts
                        .next()
                        .and_then(|s| s.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                }
            }
        }
        if let Some(lb) = run_cmd(
            "git",
            &[
                "for-each-ref",
                "--count=12",
                "--sort=-committerdate",
                "--format=%(refname:short)",
                "refs/heads/",
            ],
            cwd,
        )
        .await
        {
            for line in lb.lines() {
                let b = line.trim();
                if !b.is_empty() && !info.git_branches.iter().any(|x| x == b) {
                    info.git_branches.push(b.to_string());
                }
            }
        }
    }

    let cwd_path = Path::new(cwd);
    if let Ok(venv) = std::env::var("VIRTUAL_ENV")
        && !venv.trim().is_empty()
    {
        info.python_env = Path::new(venv.trim())
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string);
    } else if let Ok(conda) = std::env::var("CONDA_DEFAULT_ENV")
        && !conda.trim().is_empty()
    {
        info.python_env = Some(conda.trim().to_string());
    } else if cwd_path.join(".venv").is_dir() {
        info.python_env = Some(".venv".to_string());
    } else if cwd_path.join("venv").is_dir() {
        info.python_env = Some("venv".to_string());
    }

    if cwd_path.join("package.json").is_file()
        && let Some(ver) = run_cmd("node", &["-v"], cwd).await
    {
        let v = ver.trim();
        if !v.is_empty() {
            info.node_version = Some(v.to_string());
        }
    }

    let kube_path = std::env::var("KUBECONFIG")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".kube").join("config")));
    if let Some(kp) = kube_path
        && let Ok(text) = std::fs::read_to_string(kp)
    {
        for line in text.lines() {
            if let Some(rest) = line.trim().strip_prefix("current-context:") {
                let kc = rest.trim().trim_matches(['"', '\'']);
                if !kc.is_empty() {
                    info.k8s_context = Some(kc.to_string());
                }
                break;
            }
        }
    }

    info
}

/// What a folder on this computer is, as seen from outside.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderKind {
    Plain,
    Repo {
        branch: String,
        /// Files that git knows and that are not as they were committed.
        changed: usize,
        /// Files that git does not know yet.
        added: usize,
        insertions: usize,
        deletions: usize,
    },
}

/// Looks at `dir` without leaving a trace in it. `None` if that takes too long or there is no git.
pub async fn look_at_folder(dir: &Path) -> Option<FolderKind> {
    // Without a repository git need not be asked. On a new Mac that would offer to install it.
    if !dir.ancestors().any(|d| d.join(".git").exists()) {
        return Some(FolderKind::Plain);
    }
    let status = git_says(dir, &["status", "--porcelain=v2", "--branch"]).await?;
    let (branch, changed, added) = parse_status(&status);
    let stats = match changed {
        0 => None,
        // It fails before the first commit.
        _ => git_says(dir, &["diff", "HEAD", "--shortstat"]).await,
    };
    let (insertions, deletions) = parse_shortstat(&stats.unwrap_or_default());
    Some(FolderKind::Repo {
        branch,
        changed,
        added,
        insertions,
        deletions,
    })
}

async fn git_says(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = tokio::process::Command::new("git");
    command
        // Git would otherwise lock the index to refresh it, and get in the way of the user's own.
        .arg("--no-optional-locks")
        .args(args)
        .env("LC_ALL", "C")
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(Duration::from_secs(3), command.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The branch, how many files have changed, and how many are new.
fn parse_status(status: &str) -> (String, usize, usize) {
    let (mut branch, mut commit) = ("", "");
    let (mut changed, mut added) = (0, 0);
    for line in status.lines() {
        if let Some(name) = line.strip_prefix("# branch.head ") {
            branch = name;
        } else if let Some(id) = line.strip_prefix("# branch.oid ") {
            commit = id;
        } else if line.starts_with(['1', '2', 'u']) {
            changed += 1;
        } else if line.starts_with('?') {
            added += 1;
        }
    }
    if branch == "(detached)" {
        branch = commit.get(..7).unwrap_or(commit);
    }
    (branch.to_string(), changed, added)
}

/// ` 3 files changed, 48 insertions(+), 12 deletions(-)`
fn parse_shortstat(text: &str) -> (usize, usize) {
    let number_before = |word: &str| {
        let part = text.split(',').find(|part| part.contains(word))?;
        part.split_whitespace().next()?.parse().ok()
    };
    (
        number_before("insertion").unwrap_or(0),
        number_before("deletion").unwrap_or(0),
    )
}

/// Probe remote SSH directory context asynchronously over the multiplexed exec channel!
pub async fn probe_ssh_context(conn: &SshConnection, cwd: &str) -> Option<PromptContextInfo> {
    let patience = Duration::from_secs(3);
    let out = conn.exec_capture(CONTEXT_PROBE_SCRIPT, cwd, patience).await;
    Some(parse_probe_output(&out.ok()?.stdout))
}

pub fn parse_probe_output(raw: &str) -> PromptContextInfo {
    let mut info = PromptContextInfo::default();
    for line in raw.lines() {
        if let Some(br) = line.strip_prefix("__BR__") {
            let trimmed = br.trim();
            if !trimmed.is_empty() {
                info.git_branch = Some(trimmed.to_string());
            }
        } else if let Some(st) = line.strip_prefix("__ST__") {
            if st.len() >= 3 {
                info.git_changed_files += 1;
                if info.git_files.len() < 20 {
                    let code = st[..2].trim().to_string();
                    let file = st[3..].trim().to_string();
                    info.git_files
                        .push((if code.is_empty() { "M".into() } else { code }, file));
                }
            }
        } else if let Some(ns) = line.strip_prefix("__NS__") {
            let mut parts = ns.split('\t');
            let added = parts
                .next()
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let removed = parts
                .next()
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(0);
            info.git_insertions += added;
            info.git_deletions += removed;
        } else if let Some(lb) = line.strip_prefix("__LB__") {
            let b = lb.trim();
            if !b.is_empty() && !info.git_branches.iter().any(|x| x == b) {
                info.git_branches.push(b.to_string());
            }
        } else if let Some(py) = line.strip_prefix("__PY__") {
            let p = py.trim();
            if !p.is_empty() {
                info.python_env = Some(p.to_string());
            }
        } else if let Some(nd) = line.strip_prefix("__ND__") {
            let n = nd.trim();
            if !n.is_empty() {
                info.node_version = Some(n.to_string());
            }
        } else if let Some(k8) = line.strip_prefix("__K8__") {
            let k = k8.trim();
            if !k.is_empty() {
                info.k8s_context = Some(k.to_string());
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_git_diff_stats_files_branches_and_env_chips() {
        let sample = "\
__BR__claude/object-template-model
__ST__ M src/main.rs
__ST__?? new_file.rs
__ST__A  Cargo.toml
__NS__4900\t600\tsrc/main.rs
__NS__56\t28\tCargo.toml
__LB__claude/object-template-model
__LB__main
__PY__.venv
__ND__v22.11.0
__K8__prod-eks-cluster
";
        let info = parse_probe_output(sample);
        assert_eq!(
            info.git_branch.as_deref(),
            Some("claude/object-template-model")
        );
        assert_eq!(info.git_changed_files, 3);
        assert_eq!(info.git_insertions, 4956);
        assert_eq!(info.git_deletions, 628);
        assert_eq!(info.git_files.len(), 3);
        assert_eq!(
            info.git_branches,
            vec!["claude/object-template-model", "main"]
        );
        assert_eq!(info.python_env.as_deref(), Some(".venv"));
        assert_eq!(info.node_version.as_deref(), Some("v22.11.0"));
        assert_eq!(info.k8s_context.as_deref(), Some("prod-eks-cluster"));
    }

    #[test]
    fn reads_what_git_says_about_a_folder() {
        let status = "# branch.oid 4cb7f8612ab\n# branch.head main\n# branch.ab +0 -0\n\
                      1 .M N... 100644 100644 100644 a b src/lib.rs\n\
                      2 R. N... 100644 100644 100644 a b R100 new.rs\told.rs\n? notes.txt\n";
        assert_eq!(parse_status(status), ("main".into(), 2, 1));
        let detached = "# branch.oid 4cb7f8612ab\n# branch.head (detached)\n";
        assert_eq!(parse_status(detached), ("4cb7f86".into(), 0, 0));

        let both = " 3 files changed, 48 insertions(+), 12 deletions(-)\n";
        assert_eq!(parse_shortstat(both), (48, 12));
        assert_eq!(parse_shortstat(" 1 file changed, 1 deletion(-)\n"), (0, 1));
        assert_eq!(parse_shortstat(""), (0, 0));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn looks_at_folders_from_outside() {
        let dir = std::env::temp_dir().join(format!("tact-look-{}", uuid::Uuid::new_v4()));
        let inner = dir.join("repo/src");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::create_dir_all(dir.join("plain")).unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(dir.join("repo"))
                .output()
                .unwrap();
            assert!(done.status.success(), "{args:?}: {done:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(inner.join("a.txt"), "1\n2\n").unwrap();
        let repo = |changed, added, insertions, deletions| {
            Some(FolderKind::Repo {
                branch: "main".into(),
                changed,
                added,
                insertions,
                deletions,
            })
        };
        // Nothing has been committed so far.
        assert_eq!(look_at_folder(&inner).await, repo(0, 1, 0, 0));
        git(&["add", "."]);
        assert_eq!(look_at_folder(&inner).await, repo(1, 0, 0, 0));
        git(&["commit", "-q", "-m", "a"]);
        assert_eq!(look_at_folder(&inner).await, repo(0, 0, 0, 0));
        std::fs::write(inner.join("a.txt"), "1\n3\n4\n").unwrap();
        assert_eq!(look_at_folder(&inner).await, repo(1, 0, 2, 1));

        let plain = look_at_folder(&dir.join("plain")).await;
        assert_eq!(plain, Some(FolderKind::Plain));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
