pub mod audit;
pub mod block;
mod bootstrap_echo;
pub mod cell;
pub mod config_file;
pub mod engine;
pub mod grid;
pub mod hooks;
mod place_on_screen;
pub mod protocol;
pub mod remote_hook;
pub mod safety;
pub mod ssh_detect;
#[cfg(test)]
mod windows_console;

pub use audit::{
    AuditEntry, append_audit_entry, audit_dir, prune_old_audit_logs, redact_sensitive,
    search_audit_entries,
};
pub use block::{Block, BlockId, BlockStatus, CommandSummary, export_blocks_markdown};
pub use cell::{Cell, CellFlags, CellStyle, StyledRun, TermColor, TermLine};
pub use config_file::{
    Parsed, load_config, remember_config, restore_config_if_copy_fits, save_config,
    save_config_async, take_config_notices,
};
pub use engine::{TerminalEngine, TerminalEvent, ViewportMode};
pub use grid::TerminalGrid;
pub use hooks::{BASH_HOOK_SCRIPT, FISH_HOOK_SCRIPT, POWERSHELL_HOOK_SCRIPT, ZSH_HOOK_SCRIPT};
pub use protocol::{HookSignal, decode_field, parse_osc};
pub use remote_hook::RemoteHookInstaller;
pub use safety::{CommandAssessment, CommandRisk, classify_command, classify_powershell};
pub use ssh_detect::{
    LoginPromptState, ParsedSshCommand, PromptWatch, inspect_ssh_login_output,
    is_warpifiable_subshell_command, parse_interactive_ssh_command, parse_native_ssh_command,
    parse_ssh_address, without_escapes,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cell::lines_to_text;

    #[test]
    fn block_lifecycle_and_echo_isolation() {
        let mut engine = TerminalEngine::new(80, 24, "local");
        assert_eq!(engine.viewport_mode(), ViewportMode::Classic);

        let evs = engine.feed_bytes(b"\x1b]9999;init;zsh;/Users/dev;alice;mbp;main;local\x07");
        assert_eq!(engine.viewport_mode(), ViewportMode::Blocks);
        assert_eq!(engine.cwd(), "/Users/dev");
        assert_eq!(engine.git_branch(), Some("main"));
        assert!(
            evs.iter()
                .any(|e| matches!(e, TerminalEvent::HookInitialized { .. }))
        );

        engine.feed_bytes(b"echo hello world\r\n");
        assert!(engine.blocks().is_empty());

        let evs = engine.feed_bytes(b"\x1b]9999;preexec;echo%20hello%3Bworld;/Users/dev\x07");
        assert_eq!(engine.blocks().len(), 1);
        assert_eq!(engine.blocks()[0].command, "echo hello;world");
        assert!(engine.is_command_running());
        assert!(
            evs.iter()
                .any(|e| matches!(e, TerminalEvent::CommandStarted { .. }))
        );

        engine.feed_bytes(b"\x1b[32mhello\x1b[0m \xe4\xb8\x96\xe7\x95\x8c\r\n");

        let evs =
            engine.feed_bytes(b"\x1b]9999;precmd;0;/Users/dev/sub;feat/ui;alice;mbp;local\x07");
        assert!(!engine.is_command_running());
        assert_eq!(engine.blocks()[0].status.exit_code(), Some(0));
        assert_eq!(engine.blocks()[0].plain_output(), "hello 世界");
        assert_eq!(engine.cwd(), "/Users/dev/sub");
        assert_eq!(engine.git_branch(), Some("feat/ui"));
        assert!(
            evs.iter()
                .any(|e| matches!(e, TerminalEvent::CwdChanged { .. }))
        );
    }

    #[test]
    fn nested_ssh_subshell_finishes_login_block_and_exits_cleanly() {
        let mut engine = TerminalEngine::new(100, 30, "mbp");
        engine.feed_bytes(b"\x1b]9999;init;zsh;/Users/dev;dev;mbp;;local\x07");

        // User types `ssh root@192.0.2.10` directly!
        engine.feed_bytes(b"\x1b]9999;preexec;ssh root@192.0.2.10;/Users/dev\x07");
        engine.feed_bytes(b"Welcome to Ubuntu 24.04.5 LTS\r\nroot@ubuntu:~# ");
        assert!(engine.is_command_running());
        assert_eq!(
            inspect_ssh_login_output(&engine.active_block().unwrap().plain_output()),
            LoginPromptState::ShellPromptReady
        );

        // Remote bootstrap runs and emits remote init -> finishes SSH login block and unlocks editor!
        let evs = engine.feed_bytes(b"\x1b]9999;init;bash;/root;root;ubuntu;;remote\x07");
        assert!(!engine.is_command_running());
        assert!(engine.is_remote_active());
        assert_eq!(engine.host(), "ubuntu");
        assert_eq!(engine.cwd(), "/root");
        assert!(
            evs.iter()
                .any(|e| matches!(e, TerminalEvent::SubshellEntered { .. }))
        );

        // Subsequent remote command creates a remote block!
        engine.feed_bytes(b"\x1b]9999;preexec;ls -la;/root\x07");
        engine.feed_bytes(b"total 16\r\n");
        engine.feed_bytes(b"\x1b]9999;precmd;0;/root;;root;ubuntu;remote\x07");
        assert_eq!(engine.blocks().len(), 2);
        assert!(engine.blocks()[1].is_remote);
        assert_eq!(engine.blocks()[1].plain_output(), "total 16");

        // User runs `exit` -> remote shell closes -> local zsh precmd fires!
        engine.feed_bytes(b"\x1b]9999;preexec;exit;/root\x07");
        let evs = engine.feed_bytes(b"\x1b]9999;precmd;0;/Users/dev;;dev;mbp;local\x07");
        assert!(!engine.is_remote_active());
        assert_eq!(engine.host(), "mbp");
        assert!(
            evs.iter()
                .any(|e| matches!(e, TerminalEvent::SubshellExited { .. }))
        );
    }

    #[test]
    fn ssh_command_parser_and_prompt_detection() {
        let p = parse_interactive_ssh_command("ssh -p 2222 -i ~/.ssh/prod root@192.0.2.10")
            .expect("should parse ssh");
        assert_eq!(p.host, "192.0.2.10");
        assert_eq!(p.user.as_deref(), Some("root"));
        assert_eq!(p.port, Some(2222));
        assert_eq!(p.identity_file.as_deref(), Some("~/.ssh/prod"));

        let p = parse_interactive_ssh_command("ssh dev@root@10.0.0.1@jump.example.com").unwrap();
        assert_eq!(p.user.as_deref(), Some("dev@root@10.0.0.1"));
        assert_eq!(p.host, "jump.example.com");

        // Non-interactive command execution should NOT trigger warpify.
        assert!(parse_interactive_ssh_command("ssh root@192.0.2.10 ls -la").is_none());
        for (typed, key) in [
            (r"ssh -i ~/my\ keys/id root@h", "~/my keys/id"),
            (
                r"ssh.exe -i C:\Users\me\.ssh\id_rsa root@h",
                r"C:\Users\me\.ssh\id_rsa",
            ),
            (r#"ssh -i "D:\my keys\id" root@h"#, r"D:\my keys\id"),
        ] {
            let p = parse_interactive_ssh_command(typed).expect(typed);
            assert_eq!(p.identity_file.as_deref(), Some(key));
        }

        assert_eq!(
            inspect_ssh_login_output("root@192.0.2.10's password:"),
            LoginPromptState::Authenticating
        );
        assert_eq!(
            inspect_ssh_login_output("Welcome to Ubuntu\n* Documentation\nroot@node1:~#"),
            LoginPromptState::ShellPromptReady
        );
        // Ubuntu MOTD percentage lines ending in `<digit>%` must NOT trigger premature zsh prompt detection.
        assert_eq!(
            inspect_ssh_login_output("  Memory usage: 44%\n  Swap usage:   0%"),
            LoginPromptState::Pending
        );
        assert_eq!(
            inspect_ssh_login_output("Transferring 100%"),
            LoginPromptState::Pending
        );
        assert_eq!(
            inspect_ssh_login_output("gpu-box% "),
            LoginPromptState::ShellPromptReady
        );

        // Native SSH command interception: clean interactive commands connect directly via Tact
        // (one auth for Shell + SFTP + completion), while OpenSSH-only flags/pipelines pass through.
        let native = parse_native_ssh_command("ssh -A -p 2222 root@192.168.159.116").unwrap();
        assert_eq!(native.user.as_deref(), Some("root"));
        assert_eq!(native.host, "192.168.159.116");
        assert_eq!(native.port, Some(2222));
        assert!(native.forward_agent);

        let attached_port = parse_native_ssh_command("ssh -p2200 ubuntu@10.0.0.5").unwrap();
        assert_eq!(attached_port.port, Some(2200));

        for passthrough in [
            "command ssh root@192.168.159.116",
            "sudo ssh root@192.168.159.116",
            "ssh -L 8080:localhost:80 root@192.168.159.116",
            "ssh -D 1080 root@192.168.159.116",
            "ssh -v root@192.168.159.116",
            "ssh -o StrictHostKeyChecking=no root@192.168.159.116",
            "ssh root@192.168.159.116 ls -la",
            "ssh root@192.168.159.116 && echo done",
        ] {
            assert!(
                parse_native_ssh_command(passthrough).is_none(),
                "expected passthrough for: {passthrough}"
            );
        }
    }

    #[test]
    fn double_nested_ssh_preserves_remote_state_until_returning_to_local() {
        let mut engine = TerminalEngine::new(100, 30, "mbp");
        engine.feed_bytes(b"\x1b]9999;init;zsh;/Users/dev;dev;mbp;;local\x07");

        // Hop 1: local -> gpu-ubuntu
        engine.feed_bytes(b"\x1b]9999;preexec;ssh root@192.168.159.116;/Users/dev\x07");
        let evs = engine.feed_bytes(b"\x1b]9999;init;bash;/root;root;gpu-ubuntu;;remote\x07");
        assert!(engine.is_remote_active());
        assert_eq!(engine.host(), "gpu-ubuntu");
        assert!(evs.iter().any(|e| matches!(e, TerminalEvent::SubshellEntered { .. })));

        // Hop 2: gpu-ubuntu -> inner-node
        engine.feed_bytes(b"\x1b]9999;preexec;ssh root@10.0.0.5;/root\x07");
        engine.feed_bytes(b"\x1b]9999;init;bash;/opt;root;inner-node;;remote\x07");
        assert!(!engine.is_command_running());
        assert!(engine.is_remote_active());
        assert_eq!(engine.host(), "inner-node");
        assert_eq!(engine.cwd(), "/opt");

        // Exit Hop 2 -> back to gpu-ubuntu (origin=remote, so NOT SubshellExited!)
        engine.feed_bytes(b"\x1b]9999;preexec;exit;/opt\x07");
        let evs = engine.feed_bytes(b"\x1b]9999;precmd;0;/root;;root;gpu-ubuntu;remote\x07");
        assert!(engine.is_remote_active());
        assert_eq!(engine.host(), "gpu-ubuntu");
        assert!(!evs.iter().any(|e| matches!(e, TerminalEvent::SubshellExited { .. })));

        // Exit Hop 1 -> back to local mbp (origin=local -> SubshellExited!)
        engine.feed_bytes(b"\x1b]9999;preexec;exit;/root\x07");
        let evs = engine.feed_bytes(b"\x1b]9999;precmd;0;/Users/dev;;dev;mbp;local\x07");
        assert!(!engine.is_remote_active());
        assert_eq!(engine.host(), "mbp");
        assert!(evs.iter().any(|e| matches!(e, TerminalEvent::SubshellExited { .. })));
    }

    #[test]
    fn prompts_are_known_in_colour_and_menus_are_none() {
        for prompt in [
            // bash with bracketed paste and a title for the window
            "Last login: Mon\r\n\x1b[?2004h\x1b]0;root@db-01:~\x07[root@db-01 ~]# ",
            "\x1b[01;32mubuntu@web\x1b[00m:\x1b[01;34m~\x1b[00m$ ",
            // zsh, plain and with a theme
            "\x1b[1m\x1b[7m%\x1b[27m\x1b[1m\x1b[0m      \r \r\r\x1b[0m\x1b[Jweb% \x1b[K\x1b[?2004h",
            "\x1b[7m%\x1b[27m    \r \r\r\x1b[J\x1b[01;32m➜  \x1b[36m~\x1b[00m \x1b[K\x1b[?2004h",
            // JumpServer on its way to the asset
            "开始连接到 root@10.0.0.5  0.1\r开始连接到 root@10.0.0.5  0.2\r\n\x1b[?2004h[root@db-01 ~]# ",
        ] {
            assert_eq!(
                inspect_ssh_login_output(prompt),
                LoginPromptState::ShellPromptReady,
                "{prompt:?}"
            );
        }
        for other in [
            "开始连接到 root@10.0.0.5  0.1\r开始连接到 root@10.0.0.5  0.2",
            // These ask for something too, and are not the menu.
            "MariaDB [(none)]> ",
            "SQL> ",
            "DB>x",
            "\x1b]0;half a title #",
            "\x1b[",
        ] {
            assert_eq!(
                inspect_ssh_login_output(other),
                LoginPromptState::Pending,
                "{other:?}"
            );
        }
        for menu in [
            "\t9) 输入 ? 显示帮助.\r\n\t10) 输入 q 退出.\r\n\x1b[31mOpt> \x1b[0m",
            "  1  | web-01 | 10.0.0.5\r\n提示：输入资产ID直接登录\r\nAsset> ",
            "[Host]> ",
            // Whatever is being looked for there.
            "Opt> web#",
            "Account> password",
        ] {
            assert_eq!(
                inspect_ssh_login_output(menu),
                LoginPromptState::Menu,
                "{menu:?}"
            );
        }
    }

    #[test]
    fn the_end_of_the_output_is_followed_as_it_comes_in() {
        let mut watch = PromptWatch::default();
        assert_eq!(
            watch.on_output(b"\tq) exit\r\nOp"),
            LoginPromptState::Pending
        );
        assert_eq!(watch.on_output(b"t> "), LoginPromptState::Menu);
        assert_eq!(watch.on_output(b"1"), LoginPromptState::Menu);
        assert_eq!(
            watch.on_output(b"\r\nroot@web:~"),
            LoginPromptState::Pending
        );
        assert_eq!(watch.on_output(b"# "), LoginPromptState::ShellPromptReady);
        // Three bytes per character, so most places to cut are in the middle of one.
        for extra in 0..4 {
            let greeting = format!("{}{}$ ", "x".repeat(extra), "欢迎登录".repeat(500));
            assert_eq!(
                watch.on_output(greeting.as_bytes()),
                LoginPromptState::ShellPromptReady
            );
        }
    }

    #[test]
    fn a_shell_that_is_left_for_the_menu_makes_room_for_the_next_one() {
        let mut engine = TerminalEngine::new_with_remote(80, 24, "jump", true);
        // Nothing to leave yet.
        engine.leave_shell();
        assert_eq!(engine.viewport_mode(), ViewportMode::Classic);
        assert!(engine.feed_bytes(b"").is_empty());

        engine.feed_bytes(b"\x1b]9999;init;bash;/root;root;web;;remote\x07");
        engine.feed_bytes(b"\x1b]9999;preexec;exit;/root\x07exit\r\n");
        assert!(engine.is_command_running());
        engine.leave_shell();
        let events = engine.feed_bytes(b"Asset> ");
        assert!(matches!(
            events[0],
            TerminalEvent::CommandFinished { exit_code: 0, .. }
        ));
        assert!(!engine.is_command_running() && !engine.is_hooked());
        assert_eq!(engine.viewport_mode(), ViewportMode::Classic);
        assert_eq!(engine.blocks()[0].plain_output().trim(), "exit");
        assert_eq!(engine.blocks()[0].status.exit_code(), Some(0));

        engine.feed_bytes(b"\x1b]9999;init;bash;/root;root;db;;remote\x07");
        engine.feed_bytes(b"\x1b]9999;preexec;ls;/root\x07file.txt\r\n");
        assert_eq!(engine.viewport_mode(), ViewportMode::Blocks);
        let commands: Vec<&str> = engine.blocks().iter().map(|b| b.command.as_str()).collect();
        assert_eq!(commands, ["exit", "ls"]);
        assert_eq!(engine.host(), "db");

        // Nobody has said that this one was done.
        engine.leave_shell();
        assert_eq!(engine.blocks()[1].status.exit_code(), Some(129));
    }

    #[test]
    fn an_address_is_told_from_other_words() {
        let parts = |text: &str| parse_ssh_address(text).map(|p| (p.user, p.host, p.port));
        let some = |user: Option<&str>, host: &str, port: Option<u16>| {
            Some((user.map(str::to_string), host.to_string(), port))
        };
        assert_eq!(
            parts(" root@10.0.0.1 "),
            some(Some("root"), "10.0.0.1", None)
        );
        assert_eq!(
            parts("root@web-01:2222"),
            some(Some("root"), "web-01", Some(2222))
        );
        assert_eq!(parts("10.0.0.1:22"), some(None, "10.0.0.1", Some(22)));
        assert_eq!(
            parts("ssh -p 2200 root@web"),
            some(Some("root"), "web", Some(2200))
        );
        assert_eq!(parts("db.example.com"), some(None, "db.example.com", None));
        assert_eq!(
            parts("root@[fe80::1]:22"),
            some(Some("root"), "fe80::1", Some(22))
        );
        for text in [
            "",
            "web",
            "web 01",
            "@web",
            "root@",
            "root@web:0",
            "root@web:ssh",
            "a/b.c",
            ".zshrc",
            "root@-oProxyCommand=x",
            "https://a.b",
            "设置",
            "ssh web ls",
        ] {
            assert_eq!(parts(text), None, "{text}");
        }
    }

    #[test]
    fn alt_screen_switch_preserves_blocks() {
        let mut engine = TerminalEngine::new(80, 24, "local");
        engine.feed_bytes(b"\x1b]9999;init;zsh;/tmp;u;h;;local\x07");
        engine.feed_bytes(b"\x1b]9999;preexec;vim test.rs;/tmp\x07");

        let evs = engine.feed_bytes(b"\x1b[?1049h\x1b[1;1H~ VIM BUFFER");
        assert_eq!(engine.viewport_mode(), ViewportMode::AltScreen);
        assert!(evs.contains(&TerminalEvent::AltScreenChanged(true)));

        let evs = engine.feed_bytes(b"\x1b[?1049l\x1b]9999;precmd;0;/tmp;;u;h;local\x07");
        assert_eq!(engine.viewport_mode(), ViewportMode::Blocks);
        assert!(evs.contains(&TerminalEvent::AltScreenChanged(false)));
    }

    /// A shell in which `command` has begun and has printed `output`.
    fn running(command: &str, output: &str) -> TerminalEngine {
        let mut engine = TerminalEngine::new(80, 24, "local");
        engine.feed_bytes(b"\x1b]9999;init;zsh;/tmp;u;h;;local\x07");
        engine.feed_bytes(format!("\x1b]9999;preexec;{command};/tmp\x07{output}").as_bytes());
        engine
    }

    #[test]
    fn a_running_command_knows_where_its_output_goes_on() {
        let question = "Cloning into 'keycloak'...\r\n(git@host) Password: ";
        let mut engine = running("git clone", question);
        let block = engine.active_block().expect("running").snapshot();
        assert_eq!(block.cursor(), Some((1, 21, true)));
        assert_eq!(block.plain_output().lines().count(), 2);

        // It can be on a line that has nothing on it so far.
        engine.feed_bytes(b"\r\n\x1b[?25l");
        let block = &engine.blocks()[0];
        assert_eq!(block.cursor(), Some((2, 0, false)));
        assert_eq!(block.output_lines_arc().len(), 2);

        engine.feed_bytes(b"\x1b]9999;precmd;0;/tmp;;u;h;local\x07");
        assert_eq!(engine.blocks()[0].cursor(), None);
        assert_eq!(
            running("sleep 9", "").blocks()[0].cursor(),
            Some((0, 0, true))
        );
    }

    #[test]
    fn what_is_running_stays_the_last_one() {
        let mut engine = running("make", "compiling\r\n");
        engine.push_synthetic_block("uptime".into(), String::new(), "3 days\n", 0, 5);
        engine.feed_bytes(b"done\r\n");
        let names = |engine: &TerminalEngine| -> Vec<String> {
            engine.blocks().iter().map(|b| b.command.clone()).collect()
        };
        assert_eq!(names(&engine), ["uptime", "make"]);
        assert_eq!(engine.active_block().expect("running").command, "make");
        engine.feed_bytes(b"\x1b]9999;precmd;0;/tmp;;u;h;local\x07");
        assert_eq!(engine.blocks()[1].plain_output(), "compiling\ndone");

        engine.push_synthetic_block("date".into(), String::new(), "today\n", 0, 5);
        assert_eq!(names(&engine), ["uptime", "make", "date"]);
        assert!(!engine.is_command_running());
    }

    #[test]
    fn a_program_that_gives_the_screen_back_has_only_just_appeared() {
        let mut engine = running("vim", "");
        let began = engine.blocks()[0].shown_since;
        engine.feed_bytes(b"\x1b[?1049h");
        assert_eq!(engine.blocks()[0].shown_since, began);
        engine.feed_bytes(b"\x1b[?1049l");
        assert!(engine.blocks()[0].shown_since > began);
    }

    #[test]
    fn nothing_goes_on_running_without_a_shell() {
        for (command, exit_code) in [("exit", 0), ("tail -f log", 129)] {
            let mut engine = running(command, "");
            let ended = engine.shell_ended();
            assert!(
                matches!(ended, Some(TerminalEvent::CommandFinished { exit_code: code, .. }) if code == exit_code)
            );
            assert!(!engine.is_command_running());
            // What was run in it can still be read.
            assert_eq!(engine.viewport_mode(), ViewportMode::Blocks);
            assert_eq!(engine.shell_ended(), None);
        }
    }

    #[test]
    fn a_shell_that_was_left_is_told_from_one_that_was_lost() {
        const READY: &str = "\x1b]9999;init;bash;/srv;dev;web;;remote\x07$ ";
        const DONE: &str = "\x1b]9999;precmd;0;/srv;;dev;web;remote\x07$ ";
        let run =
            |command: &str| format!("{READY}{command}\r\n\x1b]9999;preexec;{command};/srv\x07");
        let was_left = |output: &str| {
            let mut engine = TerminalEngine::new_with_remote(40, 3, "web", true);
            engine.feed_bytes(output.as_bytes());
            assert!(!engine.was_left());
            engine.shell_ended();
            engine.was_left()
        };
        assert!(was_left(&run("exit 3")) && was_left(&run("logout")));
        assert!(!was_left(&run("make exit")) && !was_left(READY));
        // It was a shell inside of this one that was left then.
        assert!(!was_left(&format!("{}{DONE}", run("exit"))));
        // Bash has something to say about ⌃D.
        assert!(was_left(&format!("{READY}logout\r\n")));
        // There are no blocks at all.
        assert!(was_left("router# exit\r\n") && !was_left("router# "));
        assert!(!was_left("router# timed out: auto-logout\r\n"));
    }

    #[test]
    fn a_new_shell_goes_on_below_what_the_lost_one_has_shown() {
        const READY: &[u8] = b"\x1b]9999;init;bash;/srv;dev;web;;remote\x07";
        const DONE: &[u8] = b"\x1b]9999;precmd;0;/srv;;dev;web;remote\x07";
        let engine = || TerminalEngine::new_with_remote(12, 3, "web", true);
        let run = |engine: &mut TerminalEngine, command: &str, output: &str| {
            engine.feed_bytes(format!("$ {command}\r\n").as_bytes());
            engine.feed_bytes(format!("\x1b]9999;preexec;{command};/srv\x07").as_bytes());
            engine.feed_bytes(output.as_bytes());
        };

        let mut lost = engine();
        lost.feed_bytes(READY);
        run(&mut lost, "ls", "a\r\nb\r\n");
        lost.feed_bytes(DONE);
        run(&mut lost, "pwd", "/srv\r\n");
        lost.feed_bytes(DONE);
        let (ls, pwd) = (lost.blocks()[0].id, lost.blocks()[1].id);
        lost.toggle_block_collapsed(ls);
        lost.toggle_block_bookmark(pwd);
        // The connection is gone in the middle of a row that is full.
        run(&mut lost, "ping", "0123456789ab");

        let mut next = engine();
        next.feed_bytes(b"Welcome\r\n");
        next.feed_bytes(READY);
        next.continue_from(&mut lost);

        let blocks = next.blocks();
        let shown: Vec<_> = blocks.iter().map(|b| (b.id.0, &*b.command)).collect();
        assert_eq!(shown, [(1, "ls"), (2, "pwd"), (3, "ping")]);
        assert_eq!(blocks[0].plain_output(), "a\nb");
        assert!(blocks[0].collapsed && blocks[1].bookmarked);
        assert_eq!(blocks[2].status.exit_code(), Some(129));
        assert!(!next.is_command_running());
        assert_eq!(next.commands_so_far(), 3);

        run(&mut next, "id", "dev\r\n");
        assert_eq!(next.active_block().map(|b| b.id.0), Some(4));
        next.feed_bytes(DONE);
        assert_eq!(next.blocks()[3].plain_output(), "dev");

        // The same goes for the text without blocks, where the cursor stays with the new shell.
        let text = "$ ls\na\nb\n$ pwd\n/srv\n$ ping\n0123456789ab\nWelcome\n$ id\ndev";
        let (lines, (row, col, _)) = next.classic_view();
        assert_eq!(lines_to_text(&lines).trim_end(), text);
        assert_eq!((row, col), (text.lines().count(), 0));
    }

    #[test]
    fn what_a_new_shell_has_run_before_it_goes_on_comes_last() {
        let engine = || TerminalEngine::new_with_remote(20, 3, "web", true);
        let run = |engine: &mut TerminalEngine, command: &str| {
            engine.push_synthetic_block(command.into(), String::new(), "", 0, 5)
        };
        let ids = |engine: &TerminalEngine| -> Vec<u64> {
            engine.blocks().iter().map(|b| b.id.0).collect()
        };

        let mut lost = engine();
        run(&mut lost, "one");
        run(&mut lost, "two");
        lost.clear_blocks();
        run(&mut lost, "three");

        let mut next = engine();
        run(&mut next, "four");
        next.feed_bytes(b"\x1b]9999;preexec;five;/srv\x07working");
        next.continue_from(&mut lost);
        // Those that were cleared count as well.
        assert_eq!(ids(&next), [3, 4, 5]);
        assert_eq!(next.active_block().map(|b| &*b.command), Some("five"));

        let mut third = engine();
        third.continue_from(&mut next);
        assert_eq!(ids(&third), [3, 4, 5]);
        assert_eq!(third.commands_so_far(), 5);
    }

    #[test]
    fn no_more_is_kept_of_a_lost_shell_than_there_is_room_for() {
        let mut lost = TerminalEngine::new_with_remote(20, 3, "web", true);
        for line in 0..12_000 {
            lost.feed_bytes(format!("{line}\r\n").as_bytes());
        }
        let mut next = TerminalEngine::new_with_remote(20, 3, "web", true);
        next.feed_bytes(b"1\r\n2\r\n3\r\n4\r\n$ ");
        next.continue_from(&mut lost);
        let lines = next.classic_lines();
        // Two lines of the new one had left the screen, which has three more.
        assert_eq!(lines.len(), 10_000 + 3);
        assert_eq!(lines[10_000 - 3].to_plain_text(), "11999");
        assert_eq!(lines[10_000 - 2].to_plain_text(), "1");
        assert_eq!(lines[0].to_plain_text(), "2002");
    }

    #[test]
    fn a_shell_inside_of_another_does_not_tell_where_that_one_is() {
        let mut engine = TerminalEngine::new_with_remote(20, 3, "web", true);
        engine.set_cwd("/home/dev".into());
        assert_eq!(engine.cwd_of_first_shell(), None);
        engine.feed_bytes(b"\x1b]9999;init;bash;/home/dev;dev;web;;remote\x07");
        engine.feed_bytes(b"\x1b]9999;precmd;0;/srv;;dev;web;remote\x07");
        assert_eq!(engine.cwd_of_first_shell(), Some("/srv"));
        engine.feed_bytes(b"\x1b]9999;init;bash;/root;root;db;;remote\x07");
        assert_eq!(engine.cwd_of_first_shell(), None);
        engine.feed_bytes(b"\x1b]9999;precmd;0;/srv;;dev;web;remote\x07");
        assert_eq!(engine.cwd_of_first_shell(), Some("/srv"));
    }

    #[test]
    fn a_command_is_over_when_the_shell_is_ready_again() {
        let mut engine = running("ls", "");
        let before = engine.prompts_so_far();
        assert_eq!(engine.commands_so_far(), 1);
        engine.feed_bytes(b"a.txt\r\n\x1b]9999;precmd;0;/tmp;;u;h;local\x07");
        assert_eq!(engine.prompts_so_far(), before + 1);
        // Something that could not be run at all.
        engine.feed_bytes(b"\x1b]9999;precmd;1;/tmp;;u;h;local\x07");
        assert_eq!(engine.prompts_so_far(), before + 2);
        assert_eq!(engine.commands_so_far(), 1);
        engine.clear_blocks();
        assert_eq!(engine.commands_so_far(), 1);
    }

    #[test]
    fn what_a_command_did_not_read_is_taken_back_from_the_shell() {
        let done = b"\x1b]9999;precmd;0;/tmp;;u;h;local\x07";
        let taken_back = |events: Vec<TerminalEvent>| {
            let kill = TerminalEvent::WriteBack(vec![0x15]);
            let mut events = events.into_iter().skip_while(|event| *event != kill);
            events.next().and(events.next())
        };
        let ahead = |text: &str| Some(TerminalEvent::TypedAhead(text.into()));

        let mut engine = running("sleep 5", "");
        engine.note_typed("ls\rgit 提x".as_bytes());
        engine.note_typed(b"\x7f");
        engine.note_typed("交".as_bytes());
        engine.feed_bytes("ls\r\ngit 提交".as_bytes());
        engine.feed_bytes(done);
        // The first line is run. The second one is not finished.
        assert_eq!(taken_back(engine.feed_bytes(b"~ % ls")), None);
        engine.feed_bytes(b"\x1b]9999;preexec;ls;/tmp\x07a.txt\r\n");
        engine.feed_bytes(done);
        assert_eq!(taken_back(engine.feed_bytes("~ % git 提".as_bytes())), None);
        let events = engine.feed_bytes("交".as_bytes());
        assert_eq!(taken_back(events), ahead("git 提交"));
        assert!(!engine.forget_typed());

        // A pager has read its key. It must not turn up behind the prompt, nor before a command.
        let mut engine = running("git log", "");
        engine.note_typed(b"q");
        assert!(!engine.forget_typed(), "it is still running");
        engine.feed_bytes(done);
        assert_eq!(taken_back(engine.feed_bytes(b"~ % ")), None);
        assert!(engine.forget_typed());
        assert!(!engine.forget_typed());

        // Only a space, which every prompt ends with; a key without a character; nothing at all.
        for typed in [&b" "[..], b"\x1b[A", b"abc\x03", b"yes\r"] {
            let mut engine = running("less a", "");
            engine.note_typed(typed);
            engine.feed_bytes(done);
            assert_eq!(taken_back(engine.feed_bytes(b"~ % ")), None);
        }
        // Nobody is asked for what is typed at the prompt itself.
        let mut engine = running("ls", "");
        engine.feed_bytes(done);
        engine.note_typed(b"abc");
        assert_eq!(taken_back(engine.feed_bytes(b"~ % abc")), None);
    }

    #[test]
    fn carriage_return_progress_bar_overwrites_in_place() {
        let mut engine = TerminalEngine::new(80, 10, "local");
        engine.feed_bytes(b"\x1b]9999;init;bash;/;u;h;;local\x07");
        engine.feed_bytes(b"\x1b]9999;preexec;curl foo;/\x07");
        engine.feed_bytes(b"Downloading 10%\rDownloading 50%\rDownloading 100%\r\n");
        engine.feed_bytes(b"\x1b]9999;precmd;0;/;;u;h;local\x07");
        assert_eq!(engine.blocks()[0].plain_output(), "Downloading 100%");
    }

    #[test]
    fn widening_a_full_row_does_not_overwrite_its_last_character() {
        let mut engine = TerminalEngine::new(5, 3, "local");
        engine.feed_bytes(b"abcde");
        engine.resize(8, 3);
        engine.feed_bytes(b"fgh");
        assert_eq!(engine.classic_lines()[0].to_plain_text(), "abcdefgh");
    }

    /// The lines of a finished command that has printed that.
    fn printed(cols: usize, output: &str) -> Vec<TermLine> {
        let mut engine = TerminalEngine::new(cols, 6, "local");
        engine.feed_bytes(b"\x1b]9999;init;zsh;/;u;h;;local\x07");
        engine.feed_bytes(b"\x1b]9999;preexec;make;/\x07");
        engine.feed_bytes(output.as_bytes());
        engine.feed_bytes(b"\x1b]9999;precmd;0;/;;u;h;local\x07");
        engine.blocks()[0].output_lines()
    }

    #[test]
    fn the_spaces_at_the_end_of_a_line_are_kept() {
        let lines = printed(
            30,
            "  - /dev/net/tun   \r\nab\x1b[5C\r\n\x1b[7m \x1b[0m \r\n   \r\nx\r\n",
        );
        let lens = lines
            .iter()
            .map(|line| (line.text_len(), line.printed_len()));
        // Moving the cursor prints nothing. A coloured cell can be seen, but is no text.
        assert_eq!(
            lens.collect::<Vec<_>>(),
            [(16, 19), (2, 2), (0, 2), (0, 3), (1, 1)]
        );
        assert_eq!(lines[0].copied_text(0..19), "  - /dev/net/tun   ");
        assert_eq!(lines[0].to_plain_text(), "  - /dev/net/tun");
        assert_eq!(lines_to_text(&lines), "  - /dev/net/tun\nab\n \n\nx");

        // With spaces up to the edge a program clears a row. Before the next one they are text.
        let lines = printed(8, "~       \r\na       b\r\na      b\r\n");
        let lens = lines.iter().map(TermLine::printed_len);
        assert_eq!(lens.collect::<Vec<_>>(), [1, 8, 1, 8]);
        assert_eq!(lines_to_text(&lines), "~\na       b\na      b");

        // What was erased or printed over is not there any more.
        let lines = printed(30, "a    \r\x1b[2C\x1b[K\r\nabc  \rx你\r\n");
        assert_eq!((lines[0].printed_len(), lines[1].printed_len()), (2, 5));
        assert_eq!(
            (lines[1].text_len(), lines[1].copied_text(0..9)),
            (3, "x你  ".into())
        );
    }

    #[test]
    fn a_tab_is_copied_as_one() {
        let lines = printed(40, "\tgo build\t\r\nab\tc\t\td\r\n");
        assert_eq!(lines[0].copied_text(0..99), "\tgo build\t");
        assert_eq!((lines[0].text_len(), lines[0].printed_len()), (16, 24));
        assert_eq!(lines[1].copied_text(0..99), "ab\tc\t\td");
        // Where it begins and ends in the middle of one, too.
        assert_eq!(lines[1].copied_text(5..12), "\tc\t");
        // For searching it is what it looks like.
        assert_eq!(lines[1].to_plain_text(), "ab      c               d");

        // Only the cursor was moved, or something else is there by now.
        let lines = printed(40, "abcdefghij\r\tX\r\n\tb\r   -\r\n    \tc\r\n");
        assert_eq!(lines[0].copied_text(0..99), "abcdefghXj");
        assert_eq!(lines[1].copied_text(0..99), "   -\tb");
        assert_eq!(lines[2].copied_text(0..99), "    \tc");
        // The last one has no room for all of it.
        assert_eq!(printed(12, "\ta\tb")[0].copied_text(0..99), "\ta  b");
    }

    /// grep and gcc clear the rest of the row behind every colour, even if there is none left.
    #[test]
    fn a_colour_that_ends_at_the_edge_erases_nothing() {
        let coloured = "a\x1b[31m\x1b[Kbcd\x1b[m\x1b[Kef\r\n";
        assert_eq!(lines_to_text(&printed(4, coloured)), "abcdef");
        // The last letter can still be erased from where the cursor was put.
        assert_eq!(lines_to_text(&printed(4, "abcd\x1b[1;4H\x1b[K")), "abc");
    }

    #[test]
    fn a_long_line_is_told_from_two() {
        let wrapped = |lines: &[TermLine]| lines.iter().map(|l| l.wrapped).collect::<Vec<_>>();
        let lines = printed(12, "hello world again and\r\nend\r\n");
        assert_eq!(wrapped(&lines), [true, false, false]);
        assert_eq!(lines_to_text(&lines), "hello world again and\nend");
        // A Chinese character does not fit into a single cell.
        let lines = printed(5, "你好世界\r\n");
        assert_eq!(
            (wrapped(&lines), lines[0].printed_len()),
            (vec![true, false], 4)
        );
        // Exactly as long as there is room, twice.
        assert_eq!(wrapped(&printed(4, "abcd\r\nefgh\r\n")), [false, false]);

        // Before its prompt, zsh prints as many spaces as there are columns.
        let filled = format!("no line break{}\r", " ".repeat(20));
        let lines = printed(20, &filled);
        assert_eq!((wrapped(&lines), lines[0].printed_len()), (vec![false], 13));
        let mut engine = TerminalEngine::new(20, 6, "local");
        engine.feed_bytes(filled.as_bytes());
        engine.feed_bytes(b" \r\x1b[Ju@h ~ % ");
        let lines = engine.classic_lines();
        assert_eq!(
            (wrapped(&lines), lines[0].printed_len()),
            (vec![false; 2], 13)
        );

        // A command that is typed takes up several rows, too. These are zsh and bash.
        for typed in [
            "$ echo abcdefghijklm \r\x1b[Kn\rnop",
            "$ echo abcdefghijklm \rnop",
            "$ echo abcdefghijkl  \r\x1b[Km\rmnop",
            "$ echo abcdefghijklm \r\x1b[K \r nop",
        ] {
            let mut engine = TerminalEngine::new(20, 6, "local");
            engine.feed_bytes(typed.as_bytes());
            let lines = engine.classic_lines();
            assert!(lines[0].wrapped, "{typed:?}");
            let text = lines_to_text(&lines).replace(' ', "");
            assert_eq!(text, "$echoabcdefghijklmnop", "{typed:?}");
        }

        // A program that has the screen for itself puts other lines there.
        let screen = |then: &str| {
            let mut engine = TerminalEngine::new(4, 4, "local");
            engine.feed_bytes(format!("abcdef\r\nxy{then}").as_bytes());
            wrapped(&engine.classic_lines())[0]
        };
        assert!(screen(""));
        for then in [
            "\x1b[H\x1b[2K",
            "\x1b[1;2H\x1b[K",
            "\x1b[1;2H\x1b[J",
            "\x1b[2H\x1b[K",
            "\x1b[2H\x1b[J",
            "\x1b[2H\x1b[L",
            "\x1b[2H\x1b[M",
            "\x1b[1;2H\x1b[P",
            "\x1b[1;2H\x1b[@",
            "\x1b[1;2H\x1b[9X",
            "\x1b[Hwxyz",
            "\x1b[2;4r\x1b[4H\n",
            "\x1b[2;4r\x1b[2H\x1bM",
        ] {
            assert!(!screen(then), "{then:?}");
        }
    }

    #[test]
    fn optimistic_blocks_prevents_classic_flash_and_falls_back_cleanly() {
        let mut engine = TerminalEngine::new(80, 24, "local");
        engine.set_optimistic_blocks(true);
        assert_eq!(engine.viewport_mode(), ViewportMode::Blocks);
        assert!(!engine.is_hooked());

        // Startup output before hook arrives is still preserved in classic_grid for fallback.
        engine.feed_bytes(b"Welcome banner\r\n");
        assert_eq!(engine.viewport_mode(), ViewportMode::Blocks);

        // User opting into Classic mode overrides optimistic Blocks immediately.
        engine.set_force_classic(true);
        assert_eq!(engine.viewport_mode(), ViewportMode::Classic);
        engine.set_force_classic(false);
        assert_eq!(engine.viewport_mode(), ViewportMode::Blocks);

        // If shell hook fails to initialize before timeout, clearing optimistic_blocks falls back cleanly.
        engine.set_optimistic_blocks(false);
        assert_eq!(engine.viewport_mode(), ViewportMode::Classic);
        let classic_text: String = engine
            .classic_lines()
            .into_iter()
            .map(|l| l.to_plain_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(classic_text.contains("Welcome banner"));
    }

    /// Names of the blocks after submitting `typed` and then hearing `reported` from the shell.
    fn block_names(typed: &[&str], reported: &[&str]) -> Vec<String> {
        let mut engine = TerminalEngine::new(80, 24, "local");
        engine.feed_bytes(b"\x1b]9999;init;bash;/tmp;u;h;;local\x07");
        for cmd in typed {
            engine.record_submitted_command(*cmd);
        }
        for cmd in reported {
            engine.feed_bytes(format!("\x1b]9999;preexec;{cmd};/tmp\x07").as_bytes());
            engine.feed_bytes(b"\x1b]9999;precmd;0;/tmp;;u;h;local\x07");
        }
        engine.blocks().iter().map(|b| b.command.clone()).collect()
    }

    #[test]
    fn blocks_carry_the_command_as_it_was_typed() {
        // Bash reports aliases expanded.
        assert_eq!(block_names(&["ls"], &["ls --color=auto"]), ["ls"]);
        assert_eq!(block_names(&["ll"], &["ls -alF"]), ["ll"]);
        // Two in quick succession do not trade names.
        assert_eq!(
            block_names(
                &["ls -la", "cat a.txt"],
                &["ls -la --color=auto", "cat a.txt"]
            ),
            ["ls -la", "cat a.txt"]
        );
        // One that never ran, because of a syntax error, does not name the next one.
        assert_eq!(block_names(&["echo )", "uptime"], &["uptime"]), ["uptime"]);
        assert_eq!(block_names(&[], &["whoami"]), ["whoami"]);
    }
}
