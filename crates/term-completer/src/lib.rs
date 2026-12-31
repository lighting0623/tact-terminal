pub mod dialect;
pub mod engine;
pub mod history;
pub mod parser;
pub mod paths;
mod powershell;
pub mod provider;
pub mod specs;

pub use dialect::Dialect;
pub use engine::{CompletionEngine, CompletionItem, CompletionKind, CompletionResult};
pub use history::{HistoryEntry, HistoryStore, Visit};
pub use parser::{CommandContext, clause_of_new_word, parse_completion_context};
pub use provider::{
    CompletionEnv, DirEntryInfo, LINES_KEPT_FOR, LinesCache, LocalCompletionEnv, entries_of,
    leads_to_dir,
};
#[cfg(windows)]
pub use provider::{git_bash, powershell};
pub use specs::{CommandSpec, GeneratorKind, OptionSpec, SpecRegistry, SubcommandSpec};

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use async_trait::async_trait;
    use std::sync::Arc;

    struct MockRemoteEnv;

    #[async_trait]
    impl CompletionEnv for MockRemoteEnv {
        async fn list_dir(&self, _dir: &str) -> Result<Vec<DirEntryInfo>> {
            Ok(vec![
                DirEntryInfo {
                    name: "nginx".into(),
                    is_dir: true,
                },
                DirEntryInfo {
                    name: "hosts".into(),
                    is_dir: false,
                },
            ])
        }

        async fn run_generator(&self, shell_cmd: &str, _cwd: &str) -> Result<Vec<String>> {
            if shell_cmd.contains("git branch") {
                Ok(vec![
                    "main".into(),
                    "feat/sftp-upload".into(),
                    "fix/vim".into(),
                ])
            } else if shell_cmd.contains("systemctl") {
                Ok(vec![
                    "nginx.service\trunning".into(),
                    "sshd.service\trunning".into(),
                ])
            } else if shell_cmd.contains("docker ps") {
                Ok(vec!["api-prod\tmyapp:latest (Up 3d)".into()])
            } else {
                Ok(vec![])
            }
        }

        async fn list_path_executables(&self) -> Result<Vec<String>> {
            Ok(vec![
                "git".into(),
                "docker".into(),
                "systemctl".into(),
                "exitsnoop-bpfcc".into(),
                "ssh-add".into(),
            ])
        }

        fn ssh_hosts(&self) -> Vec<(String, String)> {
            vec![("prod-web-01".into(), "root@10.0.1.10:22".into())]
        }

        fn home_dir(&self) -> String {
            "/root".into()
        }
    }

    #[test]
    fn parser_handles_pipes_wrappers_and_cursor_span() {
        let line = "echo hi | sudo RUST_LOG=info git chec";
        let ctx = parse_completion_context(line, line.len(), Dialect::Posix);
        assert_eq!(ctx.command.as_deref(), Some("git"));
        assert!(ctx.args_before.is_empty());
        assert_eq!(ctx.current_token, "chec");
        assert_eq!(&line[ctx.replace_range], "chec");
    }

    #[tokio::test]
    async fn completes_subcommands_flags_paths_and_remote_generators() {
        let engine = CompletionEngine::new();
        let env: Arc<dyn CompletionEnv> = Arc::new(MockRemoteEnv);

        // 1. Subcommand completion (`git ch` -> `checkout`)
        let res = engine.complete("git ch", 6, "/app", &env).await;
        assert!(res.items.iter().any(|i| i.label == "checkout"));

        // 2. Dynamic git branch generator (`git checkout sftp`)
        let res = engine.complete("git checkout sftp", 17, "/app", &env).await;
        assert_eq!(res.items[0].label, "feat/sftp-upload");
        assert_eq!(res.items[0].kind, CompletionKind::Branch);

        // 3. Remote systemd unit completion (`systemctl restart ng`)
        let res = engine
            .complete("systemctl restart ng", 20, "/root", &env)
            .await;
        assert_eq!(res.items[0].label, "nginx.service");
        assert_eq!(res.items[0].kind, CompletionKind::Service);

        // 4. Remote Docker container completion (`docker exec -it api`)
        let res = engine
            .complete("docker exec -it api", 19, "/root", &env)
            .await;
        assert_eq!(res.items[0].label, "api-prod");

        // 5. Remote SFTP directory completion (`cd /etc/ng`)
        let res = engine.complete("cd /etc/ng", 10, "/root", &env).await;
        assert_eq!(res.items[0].label, "nginx/");
        assert_eq!(res.items[0].insert_text, "/etc/nginx/");

        // 6. SSH host completion (`ssh prod`)
        let res = engine.complete("ssh prod", 8, "/root", &env).await;
        assert_eq!(res.items[0].label, "prod-web-01");
    }

    #[test]
    fn sqlite_history_autosuggest_and_fuzzy_search() {
        let store = HistoryStore::open_in_memory().unwrap();
        store.record("git status", "/repo", "local", 0).unwrap();
        store
            .record("git commit -m 'init'", "/repo", "local", 0)
            .unwrap();
        store
            .record("systemctl restart nginx", "/etc", "prod-1", 0)
            .unwrap();

        assert_eq!(
            store.autosuggest("git c", "/repo", "local").as_deref(),
            Some("git commit -m 'init'")
        );
        // Failed typo commands (`exit_code != 0`) must not pollute inline autosuggestions.
        store
            .record("cat docker-compose.yml", "/data/sub2api", "gpu-ubuntu", 1)
            .unwrap();
        assert_eq!(
            store.autosuggest("cat docker", "/data/sub2api", "gpu-ubuntu"),
            None
        );
        let hits = store.fuzzy_search("sng", "prod-1", 5);
        assert_eq!(hits[0].command, "systemctl restart nginx");
    }

    #[tokio::test]
    async fn exact_command_match_does_not_preview_unrelated_longer_binary() {
        let engine = CompletionEngine::new();
        let env: Arc<dyn CompletionEnv> = Arc::new(MockRemoteEnv);

        for exact in ["exit", "ssh"] {
            let res = engine.complete(exact, exact.len(), "/root", &env).await;
            assert_eq!(
                res.inline_preview, None,
                "exact command `{exact}` should not suggest a longer binary inline"
            );
        }
    }

    #[tokio::test]
    async fn validates_commands_and_produces_inline_prefix_preview() {
        let engine = CompletionEngine::new();
        let env: Arc<dyn CompletionEnv> = Arc::new(MockRemoteEnv);

        // Partial command `docke` is flagged as invalid and suggests `docker` inline
        let invalid = |line: &str| engine.find_invalid_command_ranges(line, Dialect::Posix);
        assert_eq!(invalid("docke"), vec![0..5]);
        assert!(invalid("docker ps").is_empty());
        assert_eq!(invalid("RUST_LOG=info docke | grp"), vec![14..19, 22..25]);
        assert!(invalid("./run.sh").is_empty());

        let res = engine.complete("docke", 5, "/app", &env).await;
        assert_eq!(res.inline_preview.as_deref(), Some("docker"));
        // Nothing is suggested before anything has been typed.
        for line in ["", "cat ", "cd /etc/"] {
            let res = engine.complete(line, line.len(), "/app", &env).await;
            assert!(
                !res.items.is_empty() && res.inline_preview.is_none(),
                "{line}"
            );
        }
    }

    /// A small tree of directories, by absolute path, and the shell there.
    struct Tree(Vec<(&'static str, Vec<(&'static str, bool)>)>, Dialect);

    #[async_trait]
    impl CompletionEnv for Tree {
        async fn list_dir(&self, dir: &str) -> Result<Vec<DirEntryInfo>> {
            let dir = dir.trim_end_matches('/').trim_end_matches("/.");
            let (_, entries) = self
                .0
                .iter()
                .find(|(path, _)| *path == dir)
                .ok_or_else(|| anyhow::anyhow!("no such directory: {dir}"))?;
            Ok(entries
                .iter()
                .map(|&(name, is_dir)| DirEntryInfo {
                    name: name.into(),
                    is_dir,
                })
                .collect())
        }

        async fn run_generator(&self, _shell_cmd: &str, _cwd: &str) -> Result<Vec<String>> {
            Ok(vec![])
        }

        async fn list_path_executables(&self) -> Result<Vec<String>> {
            Ok(vec!["grep".into(), "node".into()])
        }

        fn ssh_hosts(&self) -> Vec<(String, String)> {
            vec![
                ("web-01".into(), "deploy@10.0.8.11:22".into()),
                ("db-01".into(), "dba@10.0.8.21:22".into()),
            ]
        }

        fn home_dir(&self) -> String {
            "/home/me".into()
        }

        fn dialect(&self) -> Dialect {
            self.1
        }
    }

    fn tree() -> Arc<dyn CompletionEnv> {
        tree_for(Dialect::Posix)
    }

    fn tree_for(dialect: Dialect) -> Arc<dyn CompletionEnv> {
        let folders = vec![
            (
                "/work",
                vec![
                    ("My Docs", true),
                    ("中文 目录", true),
                    ("src", true),
                    ("README.md", false),
                    ("a&b (1).txt", false),
                    ("-rf", false),
                    ("transcript.txt", false),
                ],
            ),
            (
                "/work/My Docs",
                vec![("it's.txt", false), ("说明.txt", false)],
            ),
            ("/work/中文 目录", vec![("图片", true)]),
            ("/home/me", vec![("Desktop", true), ("Documents", true)]),
        ];
        Arc::new(Tree(folders, dialect))
    }

    /// The line after taking the first candidate for `line`.
    async fn first(line: &str) -> String {
        first_in(&tree(), line).await
    }

    async fn first_in(tree: &Arc<dyn CompletionEnv>, line: &str) -> String {
        let res = CompletionEngine::new()
            .complete(line, line.len(), "/work", tree)
            .await;
        res.items
            .first()
            .map_or_else(String::new, |it| it.applied_to(line, &res.replace_range).0)
    }

    #[tokio::test]
    async fn completed_paths_mean_the_same_file_to_the_shell() {
        // Whatever needs quoting is quoted, in the part typed before as well.
        assert_eq!(first("cat a").await, r"cat a\&b\ \(1\).txt");
        assert_eq!(first("cd My").await, r"cd My\ Docs/");
        assert_eq!(first(r"cat My\ Docs/i").await, r"cat My\ Docs/it\'s.txt");
        assert_eq!(first("cat \"My Docs/i").await, r"cat My\ Docs/it\'s.txt");
        assert_eq!(first("rm -").await, "rm -r"); // still an option
        assert_eq!(first("cat ").await, r"cat My\ Docs/");
        // Chinese names, plain and escaped.
        assert_eq!(first("cat My\\ Docs/说").await, r"cat My\ Docs/说明.txt");
        assert_eq!(first(r"cd 中文\ 目").await, r"cd 中文\ 目录/");
        assert_eq!(first(r"cd 中文\ 目录/").await, r"cd 中文\ 目录/图片/");
        // An escaped character may be of any length.
        assert_eq!(first(r"cd \中").await, r"cd 中文\ 目录/");
        // Home, however it is written.
        assert_eq!(first("cd ~/De").await, "cd ~/Desktop/");
        assert_eq!(first("cd $HOME/Do").await, "cd $HOME/Documents/");
        assert_eq!(first("cd \"$HOME/Do").await, "cd ~/Documents/");
        assert_eq!(first("~").await, "~/Desktop/");
        assert_eq!(first("cd ..").await, "cd ../");
    }

    #[tokio::test]
    async fn the_tilde_of_chinese_input_methods_is_home() {
        assert_eq!(first("cd ～").await, "cd ~/Desktop/");
        assert_eq!(first("cd ～/").await, "cd ~/Desktop/");
        assert_eq!(first("rm -r ～/Do").await, "rm -r ~/Documents/");
        assert_eq!(first("cat \"～/Do").await, "cat ~/Documents/");
        assert_eq!(first("～/De").await, "~/Desktop/");
        // Escaped it is a name, and so it is where something is called that.
        assert_eq!(first(r"cd \～/").await, "");
        let folders = vec![
            ("/work", vec![("～", true)]),
            ("/work/～", vec![("old", true)]),
            ("/home/me", vec![("Desktop", true)]),
        ];
        let tree: Arc<dyn CompletionEnv> = Arc::new(Tree(folders, Dialect::Posix));
        assert_eq!(first_in(&tree, "cd ～").await, "cd ～/");
        assert_eq!(first_in(&tree, "rm -r ～/").await, "rm -r ～/old/");
        assert_eq!(first_in(&tree, "cd ~/").await, "cd ~/Desktop/");
    }

    #[test]
    fn a_new_word_belongs_to_the_command_before_it() {
        for (line, clause) in [
            ("", Some("")),
            ("cd ", Some("cd ")),
            ("ls -l && rm -r ", Some(" rm -r ")),
            ("a\nb ", Some("b ")),
            ("DIR=", Some("DIR=")),
            ("scp a host:", Some("scp a host:")),
            ("echo a >", Some("echo a >")),
            ("$(", Some("$(")),
            (r"cat a\ b ", Some(r"cat a\ b ")),
            // Inside of a word or of quotes.
            ("cd", None),
            ("cat 你好", None),
            (r"cat a\ ", None),
            ("echo \"a ", None),
            ("echo 'a; ", None),
            ("echo \"a:", None),
        ] {
            assert_eq!(clause_of_new_word(line, Dialect::Posix), clause, "{line}");
        }
    }

    #[tokio::test]
    async fn only_the_best_kind_of_match_is_offered() {
        let labels = async |line: &str| -> Vec<String> {
            CompletionEngine::new()
                .complete(line, line.len(), "/work", &tree())
                .await
                .items
                .into_iter()
                .map(|it| it.label)
                .collect()
        };
        // `transcript.txt` contains "src"-like letters, but `src/` starts with them.
        assert_eq!(labels("cat s").await, ["src/"]);
        assert_eq!(labels("cat script").await, ["transcript.txt"]);
        assert_eq!(labels("cat rdm").await, ["README.md"]);
        // Case does not have to match.
        assert_eq!(labels("cat read").await, ["README.md"]);
        // Subcommands and options come in the order of their spec: the usual ones first.
        assert_eq!(labels("git s").await, ["status", "switch", "stash"]);
        assert_eq!(labels("git checkout ./s").await, ["src/"]);
        assert_eq!(labels("ls -").await[0], "-l");
        assert_eq!(labels("git commit -").await[0], "-m");
        // Hosts are found by address as well.
        assert_eq!(labels("ssh 10.0.8.2").await, ["db-01"]);
    }

    #[tokio::test]
    async fn history_never_replaces_the_rest_of_the_line() {
        let store = Arc::new(HistoryStore::open_in_memory().unwrap());
        store.record("node server.js", "/work", "local", 0).unwrap();
        store.record("grep -r TODO", "/work", "local", 0).unwrap();
        let engine = CompletionEngine::new();
        let whole_lines = async |line: &str, cursor: usize| -> Vec<String> {
            engine
                .complete_with_history(line, cursor, "/work", "local", Some(&store), &tree())
                .await
                .items
                .into_iter()
                .filter(|it| it.replaces_whole_line)
                .map(|it| it.label)
                .collect()
        };
        assert_eq!(whole_lines("nod", 3).await, ["node server.js"]);
        assert!(whole_lines("cd src && nod", 13).await.is_empty());
        assert!(whole_lines("nod | wc", 3).await.is_empty());

        // On an empty line, recent commands come first and nothing is filled in unasked.
        let res = engine
            .complete_with_history("", 0, "/work", "local", Some(&store), &tree())
            .await;
        assert!(res.guess);
        assert_eq!(res.items[0].kind, CompletionKind::History);
        assert!(!engine.complete("cd ", 3, "/work", &tree()).await.guess);
    }

    #[tokio::test]
    async fn links_to_directories_count_as_directories() {
        let root = std::env::temp_dir().join(format!("tact-links-{}", std::process::id()));
        std::fs::create_dir_all(root.join("releases/42")).unwrap();
        std::fs::write(root.join("notes.txt"), "").unwrap();
        #[cfg(unix)]
        {
            let link = |to: &str, name: &str| {
                let _ = std::os::unix::fs::symlink(to, root.join(name));
            };
            link("releases/42", "current");
            link("notes.txt", "latest.txt");
            link("nowhere", "broken");
            let env = LocalCompletionEnv::new("/bin/sh", Vec::new);
            let mut dirs: Vec<String> = env
                .list_dir(root.to_str().unwrap())
                .await
                .unwrap()
                .into_iter()
                .filter(|e| e.is_dir)
                .map(|e| e.name)
                .collect();
            dirs.sort();
            assert_eq!(dirs, ["current", "releases"]);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Folders as there are on Windows, seen by one of the shells there.
    struct Windows(Dialect);

    #[async_trait]
    impl CompletionEnv for Windows {
        async fn list_dir(&self, dir: &str) -> Result<Vec<DirEntryInfo>> {
            let dir = match self.0 {
                Dialect::Posix => paths::from_git_bash(dir, r"C:\Git"),
                _ => dir.to_string(),
            };
            let dir = dir.replace('/', "\\").replace(r"\.\", r"\");
            let names: &[&str] = match dir.trim_end_matches('\\') {
                "C:" => &["Program Files/", "Users/", "pagefile.sys"],
                "D:" => &["备份/"],
                r"D:\备份" => &["-x/"],
                r"C:\Git\usr" => &["bin/"],
                r"C:\Program Files" => &["Git/"],
                r"C:\Users" => &["me/"],
                r"C:\Users\me" => &["Desktop/", "My Docs/", "a&b (1).txt"],
                r"C:\Users\me\My Docs" => &["it's.txt", "“报告”.md"],
                r"\\nas\share" => &["photos/"],
                _ => anyhow::bail!("no such folder: {dir}"),
            };
            let entry = |name: &&str| DirEntryInfo {
                name: name.trim_end_matches('/').into(),
                is_dir: name.ends_with('/'),
            };
            Ok(names.iter().map(entry).collect())
        }

        async fn run_generator(&self, _shell_cmd: &str, _cwd: &str) -> Result<Vec<String>> {
            Ok(vec![])
        }

        async fn list_path_executables(&self) -> Result<Vec<String>> {
            Ok(vec!["ipconfig".into()])
        }

        fn ssh_hosts(&self) -> Vec<(String, String)> {
            vec![]
        }

        fn home_dir(&self) -> String {
            r"C:\Users\me".into()
        }

        fn dialect(&self) -> Dialect {
            self.0
        }
    }

    /// The line after taking the first candidate in that shell.
    async fn first_on_windows(dialect: Dialect, cwd: &str, line: &str) -> String {
        let env: Arc<dyn CompletionEnv> = Arc::new(Windows(dialect));
        let res = CompletionEngine::new()
            .complete(line, line.len(), cwd, &env)
            .await;
        res.items
            .first()
            .map_or_else(String::new, |it| it.applied_to(line, &res.replace_range).0)
    }

    #[tokio::test]
    async fn powershell_gets_paths_the_way_it_reads_them() {
        for (line, completed) in [
            ("cd ", r"cd Desktop\"),
            ("cd My", r"cd My` Docs\"),
            (r"cd .\De", r"cd .\Desktop\"),
            ("cd ..", r"cd ..\"),
            // Whatever slash has been typed stays the one.
            ("cd ~", r"cd ~\Desktop\"),
            (r"cd ~\", r"cd ~\Desktop\"),
            ("cd ~/", "cd ~/Desktop/"),
            ("cd ～", r"cd ~\Desktop\"),
            (r"cd ～\M", r"cd ~\My` Docs\"),
            (r"cd $HOME\De", r"cd $HOME\Desktop\"),
            (r"cd $env:USERPROFILE\De", r"cd $env:USERPROFILE\Desktop\"),
            // Drives and other computers.
            ("cd C:", r"cd C:\Program` Files\"),
            (r"cd C:\Us", r"cd C:\Users\"),
            ("cd C:/Users/", "cd C:/Users/me/"),
            (r"cd \Us", r"cd \Users\"),
            (r"cd D:\", r"cd D:\备份\"),
            (r"cd \\nas\share\", r"cd \\nas\share\photos\"),
            // Quoted, and with quotes in the name.
            ("cat \"C:\\Program Files\\", r"cat C:\Program` Files\Git\"),
            (r"cat My` Docs\i", r"cat My` Docs\it`'s.txt"),
            (r"cat 'My Docs\it''s", r"cat My` Docs\it`'s.txt"),
            (r"cat ~\My` Docs\“", r"cat ~\My` Docs\`“报告`”.md"),
            ("cat a", "cat a`&b` `(1`).txt"),
            // As a command, and in the second one of a line.
            (r".\De", r".\Desktop\"),
            (r"ls; cat C:\pag", r"ls; cat C:\pagefile.sys"),
            ("ipc", "ipconfig"),
        ] {
            let found = first_on_windows(Dialect::PowerShell, r"C:\Users\me", line).await;
            assert_eq!(found, completed, "{line}");
        }
        // A name like this would be taken for an option.
        let found = first_on_windows(Dialect::PowerShell, r"D:\备份", "cd ").await;
        assert_eq!(found, r"cd .\-x\");
        // It runs elsewhere, too, with the slashes that are usual there.
        for (line, completed) in [
            ("cd My", "cd My` Docs/"),
            ("cd ~", "cd ~/Desktop/"),
            (r"cd ~\De", r"cd ~\Desktop\"),
            ("cd /work/s", "cd /work/src/"),
        ] {
            let tree = tree_for(Dialect::PowerShell);
            assert_eq!(first_in(&tree, line).await, completed, "{line}");
        }
    }

    #[tokio::test]
    async fn powershell_has_commands_and_options_of_its_own() {
        let env: Arc<dyn CompletionEnv> = Arc::new(Windows(Dialect::PowerShell));
        let engine = CompletionEngine::new();
        let labels = async |line: &str| -> Vec<String> {
            let found = engine
                .complete(line, line.len(), r"C:\Users\me", &env)
                .await;
            found.items.into_iter().map(|item| item.label).collect()
        };
        assert_eq!(labels("get-chi").await, ["Get-ChildItem"]);
        assert_eq!(labels("ls -r").await, ["-Recurse"]);
        assert_eq!(
            labels("Remove-Item -").await,
            ["-Recurse", "-Force", "-WhatIf"]
        );
        assert_eq!(labels("sl ").await, [r"Desktop\", r"My Docs\"]);
        assert!(
            engine
                .complete("sl De", 5, r"C:\Users\me", &env)
                .await
                .last_word
        );
        // What runs on Linux only is not there, but programs are.
        assert!(!labels("syst").await.contains(&"systemctl".to_string()));
        assert_eq!(labels("ipconf").await, ["ipconfig"]);

        engine.learn_commands(&env).await;
        let invalid = |line: &str| -> Vec<String> {
            let ranges = engine.find_invalid_command_ranges(line, Dialect::PowerShell);
            ranges.into_iter().map(|at| line[at].to_string()).collect()
        };
        for line in [
            "Get-ChildItem | Where-Object { $_.Length -gt 1mb } | foreach Name",
            "GCI -Recurse | sls foo",
            r"C:\Tools\run.exe; .\build.ps1; src\test.cmd",
            "IPConfig /all; ipconfig.exe",
            "& \"C:\\Program Files\\Git\\bin\\bash.exe\"",
            "[Math]::Pi; 1 + 1; $x = 3",
            "if ($x) { ls }\n} else { dir }",
            "Invoke-Something",
        ] {
            assert_eq!(invalid(line), Vec::<String>::new(), "{line}");
        }
        assert_eq!(invalid("lss; dri | gti"), ["lss", "dri", "gti"]);
        // A backslash at the end of quotes does not go on with them.
        assert_eq!(invalid("ls \"C:\\Users\\\"; lss"), ["lss"]);
    }

    #[tokio::test]
    async fn a_bash_on_windows_gets_paths_with_slashes() {
        for (line, completed) in [
            ("cd My", r"cd My\ Docs/"),
            ("cd ~", "cd ~/Desktop/"),
            ("cd ～/De", "cd ~/Desktop/"),
            ("cd C:/Pro", r"cd C:/Program\ Files/"),
            ("cd /c/Us", "cd /c/Users/"),
            ("cd /usr/b", "cd /usr/bin/"),
            ("cat a", r"cat a\&b\ \(1\).txt"),
        ] {
            let found = first_on_windows(Dialect::Posix, r"C:\Users\me", line).await;
            assert_eq!(found, completed, "{line}");
        }
    }

    #[tokio::test]
    async fn his_completes_to_history_not_midword_executables() {
        struct UbuntuMock;
        #[async_trait]
        impl CompletionEnv for UbuntuMock {
            async fn list_dir(&self, _dir: &str) -> Result<Vec<DirEntryInfo>> {
                Ok(vec![])
            }
            async fn run_generator(&self, _cmd: &str, _cwd: &str) -> Result<Vec<String>> {
                Ok(vec![])
            }
            async fn list_path_executables(&self) -> Result<Vec<String>> {
                Ok(vec![
                    "run-this-one".into(),
                    "pwhistory_helper".into(),
                    "my-foo-tool".into(),
                ])
            }
            fn ssh_hosts(&self) -> Vec<(String, String)> {
                vec![]
            }
            fn home_dir(&self) -> String {
                "/root".into()
            }
        }

        let env: Arc<dyn CompletionEnv> = Arc::new(UbuntuMock);
        let engine = CompletionEngine::new();
        let res = engine.complete("his", 3, "/root", &env).await;
        assert!(!res.guess, "exact prefix match history should not be a guess");
        assert_eq!(
            res.items.first().map(|i| i.label.as_str()),
            Some("history"),
            "expected history first, got {:?}",
            res.items.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
        assert!(
            !res.items.iter().any(|i| i.label == "run-this-one"),
            "mid-word substring run-this-one must not pollute prefix matches"
        );

        // A mid-word-only substring match for a command name must be marked as a guess
        // so the first Tab shows suggestions instead of hijacking the typed text.
        let mid = engine.complete("stor", 4, "/root", &env).await;
        assert!(
            mid.guess,
            "mid-word command match should be marked guess=true"
        );
    }
}
