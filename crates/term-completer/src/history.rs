use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::Result;
use chrono::Utc;
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use parking_lot::Mutex;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub command: String,
    pub cwd: String,
    pub host: String,
    pub exit_code: i32,
    pub executed_at: i64,
}

/// Where and when somebody was last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub cwd: String,
    pub at: i64,
}

/// Persistent SQLite command history store with per-host/cwd frecency
/// autosuggestions and interactive fuzzy search (`Ctrl+R`).
pub struct HistoryStore {
    conn: Mutex<Connection>,
}

impl HistoryStore {
    pub fn open_default() -> Result<Self> {
        let dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("my-terminal");
        std::fs::create_dir_all(&dir)?;
        Self::open(dir.join("history.sqlite"))
    }

    pub fn open(path: PathBuf) -> Result<Self> {
        let conn = Connection::open(path)?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                command TEXT NOT NULL,
                cwd TEXT NOT NULL,
                host TEXT NOT NULL,
                exit_code INTEGER NOT NULL DEFAULT 0,
                executed_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_history_host_time ON history (host, executed_at DESC);
            CREATE INDEX IF NOT EXISTS idx_history_host_suggest
                ON history (host, command, cwd, executed_at) WHERE exit_code = 0;
            -- Holds everything `starting_with` needs, so that it never has to visit the table.
            CREATE INDEX IF NOT EXISTS idx_history_suggest
                ON history (command, host, cwd, executed_at);
            DROP INDEX IF EXISTS idx_history_cmd;
            -- Where each host was left. The commands only tell where they were started.
            CREATE TABLE IF NOT EXISTS visits (
                host_id TEXT PRIMARY KEY,
                cwd TEXT NOT NULL,
                at INTEGER NOT NULL
            );
            -- Failed commands that nobody wants to be reminded of.
            CREATE TABLE IF NOT EXISTS set_aside (history_id INTEGER PRIMARY KEY);
            "#,
        )?;
        Ok(())
    }

    pub fn record(&self, command: &str, cwd: &str, host: &str, exit_code: i32) -> Result<()> {
        let trimmed = command.trim();
        if trimmed.is_empty() || command.starts_with(' ') {
            return Ok(());
        }
        let now = Utc::now().timestamp();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO history (command, cwd, host, exit_code, executed_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![trimmed, cwd, host, exit_code, now],
        )?;
        Ok(())
    }

    /// Return the best single inline ghost-text autosuggestion for `prefix`.
    pub fn autosuggest(&self, prefix: &str, cwd: &str, host: &str) -> Option<String> {
        let (command, _) = self.starting_with(prefix, cwd, host, 1).pop()?;
        Some(command)
    }

    /// Commands that go on after `prefix` on `host`.
    /// Strictly scoped to `host` so local Mac/Windows paths and commands never leak into remote
    /// SSH sessions (or vice versa), prioritizing same `cwd` > same `host`, then recency & frequency.
    ///
    /// This runs on every keystroke, so it stays on `idx_history_host_suggest` without touching the table.
    pub fn starting_with(
        &self,
        prefix: &str,
        cwd: &str,
        host: &str,
        limit: usize,
    ) -> Vec<(String, String)> {
        if prefix.is_empty() {
            return Vec::new();
        }
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare_cached(
            r#"
            SELECT command,
                   MAX(CASE WHEN cwd = ?4 THEN 2 ELSE 1 END) AS nearness
            FROM history
            WHERE host = ?3 AND command > ?1 AND command < ?2 AND exit_code = 0
            GROUP BY command
            ORDER BY nearness DESC, MAX(executed_at) + COUNT(*) * 3600 DESC
            LIMIT ?5
            "#,
        ) else {
            return Vec::new();
        };
        // Nothing that starts with the prefix sorts after this.
        let end = format!("{prefix}\u{10FFFF}");
        let host_owned = host.to_string();
        stmt.query_map(params![prefix, end, host, cwd, limit as i64], |row| {
            Ok((row.get(0)?, host_owned.clone()))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    /// Distinct commands for walking back with the up arrow: first what was run on `host`, then
    /// (for remote hosts only) other remote hosts, newest first — never mixing `"local"` and remote.
    pub fn recent_commands(&self, host: Option<&str>, limit: usize) -> Vec<String> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare_cached(
            r#"
            SELECT command
            FROM (
                SELECT * FROM (
                    SELECT command, 1 AS here, executed_at, id FROM history
                    WHERE host = ?1 ORDER BY executed_at DESC LIMIT 3000
                )
                UNION ALL
                SELECT * FROM (
                    SELECT command, 0 AS here, executed_at, id FROM history
                    WHERE ?1 IS NULL OR (?1 <> 'local' AND host <> 'local')
                    ORDER BY id DESC LIMIT 3000
                )
            )
            GROUP BY command
            ORDER BY MAX(here) DESC, MAX(executed_at) DESC, MAX(id) DESC
            LIMIT ?2
            "#,
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![host, limit as i64], |r| r.get(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Remembers that the host with this id is in use, and where.
    pub fn note_visit(&self, host_id: &str, cwd: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO visits (host_id, cwd, at) VALUES (?1, ?2, ?3)
             ON CONFLICT (host_id) DO UPDATE SET cwd = excluded.cwd, at = excluded.at",
            params![host_id, cwd, Utc::now().timestamp()],
        )?;
        Ok(())
    }

    /// Where the hosts were left, by their id.
    pub fn visits(&self) -> HashMap<String, Visit> {
        self.visits_by("SELECT host_id, cwd, at FROM visits")
    }

    /// The same as far as the commands tell, by what the hosts were called then. It is all there
    /// is about the time before visits were noted.
    pub fn last_commands(&self) -> HashMap<String, Visit> {
        // The other columns come from the row with the greatest id.
        self.visits_by("SELECT host, cwd, executed_at, MAX(id) FROM history GROUP BY host")
    }

    fn visits_by(&self, sql: &str) -> HashMap<String, Visit> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare_cached(sql) else {
            return HashMap::new();
        };
        stmt.query_map([], |row| {
            let visit = Visit {
                cwd: row.get(1)?,
                at: row.get(2)?,
            };
            Ok((row.get(0)?, visit))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    /// The folders that something was run in on `host`, the latest first.
    pub fn recent_folders(&self, host: &str, limit: usize) -> Vec<Visit> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare_cached(
            "SELECT cwd, executed_at, MAX(id) AS last FROM history
             WHERE host = ?1 AND cwd <> '' GROUP BY cwd ORDER BY last DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![host, limit as i64], |row| {
            Ok(Visit {
                cwd: row.get(0)?,
                at: row.get(1)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    /// What was run on `host` at least three times since then, and how often. What is said faster
    /// than it is found in a list is left out.
    pub fn frequent_commands(&self, host: &str, since: i64, limit: usize) -> Vec<(String, u32)> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare_cached(
            "SELECT command, COUNT(*) AS times FROM history
             WHERE host = ?1 AND executed_at >= ?2
             GROUP BY command HAVING times >= 3
             ORDER BY times DESC, MAX(id) DESC",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![host, since], |row| Ok((row.get(0)?, row.get(1)?)))
        else {
            return Vec::new();
        };
        rows.filter_map(Result::ok)
            .filter(|(command, _): &(String, u32)| is_worth_a_click(command))
            .take(limit)
            .collect()
    }

    /// Work on `host` that went wrong since then and was not done later on, the latest first.
    pub fn failures(&self, host: &str, since: i64, limit: usize) -> Vec<HistoryEntry> {
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare_cached(
            "SELECT id, command, cwd, host, exit_code, executed_at,
                    id IN (SELECT history_id FROM set_aside)
             FROM history WHERE host = ?1 AND executed_at >= ?2 ORDER BY id DESC",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map(params![host, since], |row| {
            let entry = HistoryEntry {
                id: row.get(0)?,
                command: row.get(1)?,
                cwd: row.get(2)?,
                host: row.get(3)?,
                exit_code: row.get(4)?,
                executed_at: row.get(5)?,
            };
            Ok((entry, row.get::<_, bool>(6)?))
        }) else {
            return Vec::new();
        };
        // Only the last time that something was run tells what has become of it.
        let mut seen = HashSet::new();
        rows.filter_map(Result::ok)
            .filter(|(entry, _)| seen.insert((entry.command.clone(), entry.cwd.clone())))
            .filter(|(entry, is_set_aside)| !is_set_aside && is_unfinished_work(entry))
            .map(|(entry, _)| entry)
            .take(limit)
            .collect()
    }

    /// No longer counts this command among the failures.
    pub fn set_aside(&self, id: i64) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR IGNORE INTO set_aside (history_id) VALUES (?1)",
            params![id],
        )?;
        Ok(())
    }

    /// Fuzzy-search command history for `Ctrl+R` interactive history search modal.
    pub fn fuzzy_search(&self, query: &str, host: &str, limit: usize) -> Vec<HistoryEntry> {
        let candidates = {
            let conn = self.conn.lock();
            let Ok(mut stmt) = conn.prepare(
                r#"
                SELECT id, command, cwd, host, exit_code, MAX(executed_at) as ts
                FROM history
                GROUP BY command
                ORDER BY
                    MAX(CASE WHEN host = ?1 THEN 1 ELSE 0 END) DESC,
                    ts DESC
                LIMIT 1000
                "#,
            ) else {
                return Vec::new();
            };
            stmt.query_map(params![host], |r| {
                Ok(HistoryEntry {
                    id: r.get(0)?,
                    command: r.get(1)?,
                    cwd: r.get(2)?,
                    host: r.get(3)?,
                    exit_code: r.get(4)?,
                    executed_at: r.get(5)?,
                })
            })
            .ok()
            .map(|rows| rows.filter_map(Result::ok).collect::<Vec<_>>())
            .unwrap_or_default()
        };

        if query.trim().is_empty() {
            return candidates.into_iter().take(limit).collect();
        }

        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::new(
            query,
            CaseMatching::Ignore,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let mut buf = Vec::new();
        let mut scored: Vec<(u32, HistoryEntry)> = candidates
            .into_iter()
            .filter_map(|entry| {
                let hay = Utf32Str::new(&entry.command, &mut buf);
                let score = pattern.score(hay, &mut matcher)?;
                let host_boost = if entry.host == host { 25 } else { 0 };
                Some((score + host_boost, entry))
            })
            .collect();

        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.executed_at.cmp(&a.1.executed_at)));
        scored.into_iter().take(limit).map(|(_, e)| e).collect()
    }
}

/// The program that a command starts with, without what is set for it or who is to run it.
fn program(command: &str) -> &str {
    let mut words = command.split_whitespace().skip_while(|word| {
        matches!(*word, "sudo" | "time" | "env" | "command") || is_setting(word)
    });
    let first = words.next().unwrap_or_default();
    first.rsplit('/').next().unwrap_or(first)
}

/// `NODE_ENV=test`
fn is_setting(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Moving about and tidying up, which is done without thinking.
const BY_THE_WAY: [&str; 14] = [
    "cd", "pushd", "popd", "z", "ls", "ll", "la", "l", "pwd", "clear", "reset", "exit", "logout",
    "history",
];

fn is_worth_a_click(command: &str) -> bool {
    command.len() >= 5 && !command.contains('\n') && !BY_THE_WAY.contains(&program(command))
}

/// Programs that only look at something. When they find nothing, nothing is left to be done.
const LOOKS: [&str; 30] = [
    "cat", "head", "tail", "less", "more", "grep", "egrep", "rg", "ag", "find", "fd", "which",
    "type", "where", "whereis", "man", "file", "stat", "test", "[", "diff", "cmp", "echo", "ping",
    "dig", "host", "nslookup", "pgrep", "lsof", "kill",
];

/// Not because there is no such program, nor because somebody stopped it.
fn has_failed_by_itself(exit_code: i32) -> bool {
    match exit_code {
        0 | 126 | 127 => false,
        // Ended by a signal, which only a crash brings about by itself.
        129..160 => matches!(exit_code - 128, 4..=8 | 10 | 11),
        _ => true,
    }
}

fn is_unfinished_work(entry: &HistoryEntry) -> bool {
    let program = program(&entry.command);
    has_failed_by_itself(entry.exit_code)
        && !entry.command.contains('\n')
        && !BY_THE_WAY.contains(&program)
        && !LOOKS.contains(&program)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(entries: &[(&str, &str, &str)]) -> HistoryStore {
        let store = HistoryStore::open_in_memory().unwrap();
        for (command, cwd, host) in entries {
            store.record(command, cwd, host, 0).unwrap();
        }
        store
    }

    #[test]
    fn suggests_what_goes_on_from_the_typed_text() {
        let s = store(&[
            ("git commit", "/a", "web"),
            ("git checkout main", "/a", "local"),
            ("git clean", "/b", "local"),
            ("Git gui", "/a", "local"),
            ("100% sure", "/a", "local"),
            ("100 bottles", "/a", "local"),
            ("中文 命令", "/a", "local"),
        ]);
        // The nearest one wins: same folder, then same host.
        assert_eq!(
            s.autosuggest("git c", "/a", "local").as_deref(),
            Some("git checkout main")
        );
        assert_eq!(
            s.autosuggest("git c", "/b", "local").as_deref(),
            Some("git clean")
        );
        assert_eq!(
            s.autosuggest("git c", "/x", "web").as_deref(),
            Some("git commit")
        );
        // It must continue exactly what stands in the line.
        assert_eq!(
            s.autosuggest("Git", "/a", "local").as_deref(),
            Some("Git gui")
        );
        assert_eq!(s.autosuggest("git commit", "/a", "web"), None);
        assert_eq!(
            s.autosuggest("100%", "/a", "local").as_deref(),
            Some("100% sure")
        );
        assert_eq!(
            s.autosuggest("中", "/a", "local").as_deref(),
            Some("中文 命令")
        );
        assert_eq!(s.autosuggest("", "/a", "local"), None);
        assert_eq!(s.autosuggest("zzz", "/a", "local"), None);
        assert_eq!(s.starting_with("git", "/a", "local", 9).len(), 2);
    }

    #[test]
    fn never_leaks_local_paths_or_commands_into_remote_ssh_suggestions() {
        let s = store(&[
            ("cat ~/.ssh/id_ed25519.pub", "/Users/thq", "local"),
            ("brew upgrade", "/Users/thq", "local"),
            ("cat ~/.ssh/authorized_keys", "/root", "db-01"),
        ]);
        // A freshly connected SSH host (`gpu-ubuntu`) must never receive local Mac history
        // or another server's file paths in inline autosuggestions or prefix completions.
        assert_eq!(s.autosuggest("cat ~/.ssh/", "/root", "gpu-ubuntu"), None);
        assert_eq!(s.autosuggest("brew", "/root", "gpu-ubuntu"), None);
        assert!(
            s.starting_with("cat ", "/root", "gpu-ubuntu", 5).is_empty(),
            "prefix suggestions must be strictly host-isolated"
        );
        // Meanwhile, local still gets its own suggestion and db-01 gets its own.
        assert_eq!(
            s.autosuggest("cat ~/.ssh/", "/Users/thq", "local")
                .as_deref(),
            Some("cat ~/.ssh/id_ed25519.pub")
        );
        assert_eq!(
            s.autosuggest("cat ~/.ssh/", "/root", "db-01").as_deref(),
            Some("cat ~/.ssh/authorized_keys")
        );
    }

    #[test]
    fn walks_back_through_this_host_first() {
        let s = store(&[
            ("ls", "/", "local"),
            ("systemctl status postgresql", "/", "db"),
            ("uptime", "/", "web"),
            ("df -h", "/", "web"),
            ("make", "/", "local"),
            ("uptime", "/", "web"),
        ]);
        assert_eq!(
            s.recent_commands(Some("web"), 9),
            ["uptime", "df -h", "systemctl status postgresql"]
        );
        assert_eq!(s.recent_commands(Some("web"), 2), ["uptime", "df -h"]);
        assert_eq!(s.recent_commands(Some("local"), 9), ["make", "ls"]);
        assert_eq!(
            s.recent_commands(None, 9),
            [
                "uptime",
                "make",
                "df -h",
                "systemctl status postgresql",
                "ls"
            ]
        );
    }

    /// Puts something into the history as it was at that time.
    fn ran(store: &HistoryStore, command: &str, cwd: &str, host: &str, exit_code: i32, at: i64) {
        let conn = store.conn.lock();
        conn.execute(
            "INSERT INTO history (command, cwd, host, exit_code, executed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![command, cwd, host, exit_code, at],
        )
        .unwrap();
    }

    #[test]
    fn tells_where_a_host_was_left() {
        let s = store(&[]);
        ran(&s, "uptime", "~", "web", 0, 100);
        ran(&s, "make", "/srv/web", "web", 0, 100);
        ran(&s, "ls", "/", "local", 0, 90);
        let visit = |cwd: &str, at| Visit {
            cwd: cwd.into(),
            at,
        };
        assert_eq!(s.last_commands()["web"], visit("/srv/web", 100));
        assert!(s.visits().is_empty());

        s.note_visit("id-1", "/srv").unwrap();
        s.note_visit("id-1", "/srv/api").unwrap();
        let visits = s.visits();
        assert_eq!((visits.len(), visits["id-1"].cwd.as_str()), (1, "/srv/api"));
        assert!(visits["id-1"].at > 1_700_000_000);
    }

    #[test]
    fn lists_the_folders_worked_in_lately() {
        let s = store(&[]);
        for (cwd, host, at) in [
            ("/a", "local", 10),
            ("/b", "local", 20),
            ("/a", "local", 30),
            ("/c", "web", 40),
            ("", "local", 50),
            ("/d", "local", 60),
        ] {
            ran(&s, "make", cwd, host, 0, at);
        }
        let folders = |limit| -> Vec<(String, i64)> {
            let found = s.recent_folders("local", limit);
            found.into_iter().map(|v| (v.cwd, v.at)).collect()
        };
        assert_eq!(
            folders(9),
            [("/d".into(), 60), ("/a".into(), 30), ("/b".into(), 20)]
        );
        assert_eq!(folders(1).len(), 1);
    }

    #[test]
    fn counts_only_what_is_worth_a_click() {
        let s = store(&[]);
        for (command, times, at) in [
            ("git status -sb", 5, 200),
            ("npm run dev", 4, 200),
            ("make deploy", 2, 200),
            ("cargo build", 9, 100),
            ("ls -la", 9, 200),
            ("cd /srv/web", 9, 200),
            ("w", 9, 200),
            ("echo a\necho b", 9, 200),
        ] {
            for _ in 0..times {
                ran(&s, command, "/", "local", 0, at);
            }
        }
        assert_eq!(
            s.frequent_commands("local", 150, 9),
            [("git status -sb".into(), 5), ("npm run dev".into(), 4)]
        );
        assert_eq!(s.frequent_commands("local", 0, 1)[0].0, "cargo build");
        assert!(s.frequent_commands("web", 0, 9).is_empty());
    }

    #[test]
    fn remembers_work_that_was_not_done() {
        let s = store(&[]);
        for (command, cwd, exit_code, at) in [
            ("make old", "/a", 2, 10),
            ("npm test", "/a", 1, 100),
            ("cargo build", "/a", 101, 100),
            ("cargo build", "/a", 0, 110),
            ("cargo build", "/b", 101, 120),
            ("sudo systemctl reload nginx", "/", 1, 130),
            ("grep -rn x .", "/a", 1, 140),
            ("LANG=C ls /nope", "/a", 1, 140),
            ("gti push", "/a", 127, 140),
            ("sleep 100", "/a", 130, 140),
            ("./deploy.sh", "/a", 3, 150),
        ] {
            ran(&s, command, cwd, "local", exit_code, at);
        }
        let names = |s: &HistoryStore| -> Vec<(String, String)> {
            let found = s.failures("local", 50, 9);
            found.into_iter().map(|e| (e.command, e.cwd)).collect()
        };
        let named = |command: &str, cwd: &str| (command.to_string(), cwd.to_string());
        assert_eq!(
            names(&s),
            [
                named("./deploy.sh", "/a"),
                named("sudo systemctl reload nginx", "/"),
                named("cargo build", "/b"),
                named("npm test", "/a"),
            ]
        );

        // Neither what has worked out by now nor what was set aside.
        ran(&s, "./deploy.sh", "/a", "local", 0, 160);
        let npm = s.failures("local", 50, 9).pop().unwrap();
        s.set_aside(npm.id).unwrap();
        s.set_aside(npm.id).unwrap();
        assert_eq!(names(&s).len(), 2);
        // It fails anew.
        ran(&s, "npm test", "/a", "local", 1, 170);
        assert_eq!(names(&s)[0], named("npm test", "/a"));
        assert!(s.failures("web", 0, 9).is_empty());

        for exit_code in [1, 2, 101, 128, 134, 139, 254, 255, -1] {
            assert!(has_failed_by_itself(exit_code), "{exit_code}");
        }
        for exit_code in [0, 126, 127, 130, 131, 137, 141, 143, 146] {
            assert!(!has_failed_by_itself(exit_code), "{exit_code}");
        }
    }

    #[test]
    fn lookups_for_every_keystroke_use_an_index() {
        let s = store(&[]);
        let conn = s.conn.lock();
        let plan: Vec<String> = conn
            .prepare("EXPLAIN QUERY PLAN SELECT command, MAX(host), MAX(cwd), MAX(executed_at) FROM history WHERE command > ?1 AND command < ?2 GROUP BY command")
            .unwrap()
            .query_map(params!["g", "h"], |r| r.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            plan.iter().any(|step| step.contains("SEARCH")
                && step.contains("COVERING INDEX idx_history_suggest")),
            "{plan:?}"
        );
        let host_plan: Vec<String> = conn
            .prepare("EXPLAIN QUERY PLAN SELECT command, MAX(CASE WHEN cwd = ?4 THEN 2 ELSE 1 END) FROM history WHERE host = ?3 AND command > ?1 AND command < ?2 AND exit_code = 0 GROUP BY command")
            .unwrap()
            .query_map(params!["g", "h", "local", "/a"], |r| r.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            host_plan.iter().any(|step| step.contains("SEARCH")
                && step.contains("COVERING INDEX idx_history_host_suggest")),
            "{host_plan:?}"
        );
    }
}
