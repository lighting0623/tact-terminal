//! What a line does in PowerShell, which is what runs commands for an AI on a computer with Windows.
//!
//! It reads a line in its own way: a `\` is a character like any other, backticks and curly quotes are
//! not, and what stands in brackets gets run. So only a plain line passes as read-only: commands that
//! are known to look at things, with words and quoted texts behind them.

use super::destructive::Found;
use super::{parse, read_only};

/// Commands that start others which start others are followed this far.
const MAX_DEPTH: usize = 8;

/// None of these changes anything, whatever its arguments are. `ForEach-Object` is not among them, since
/// it can call `Delete` on what it is given.
const LOOKING: &[&str] = &[
    "get-acl",
    "get-alias",
    "get-appxpackage",
    "get-childitem",
    "get-ciminstance",
    "get-command",
    "get-computerinfo",
    "get-content",
    "get-counter",
    "get-culture",
    "get-date",
    "get-disk",
    "get-dnsclientserveraddress",
    "get-eventlog",
    "get-executionpolicy",
    "get-filehash",
    "get-help",
    "get-history",
    "get-host",
    "get-hotfix",
    "get-item",
    "get-itemproperty",
    "get-itempropertyvalue",
    "get-localgroup",
    "get-localgroupmember",
    "get-localuser",
    "get-location",
    "get-member",
    "get-module",
    "get-netadapter",
    "get-netfirewallprofile",
    "get-netfirewallrule",
    "get-netipaddress",
    "get-netipconfiguration",
    "get-netroute",
    "get-nettcpconnection",
    "get-netudpendpoint",
    "get-partition",
    "get-physicaldisk",
    "get-process",
    "get-psdrive",
    "get-scheduledtask",
    "get-scheduledtaskinfo",
    "get-service",
    "get-timezone",
    "get-unique",
    "get-variable",
    "get-volume",
    "get-winevent",
    "get-wmiobject",
    "compare-object",
    "convert-path",
    "convertfrom-csv",
    "convertfrom-json",
    "convertto-csv",
    "convertto-json",
    "format-list",
    "format-table",
    "format-wide",
    "group-object",
    "join-path",
    "measure-object",
    "out-host",
    "out-null",
    "out-string",
    "resolve-dnsname",
    "resolve-path",
    "select-object",
    "select-string",
    "set-location",
    "sort-object",
    "split-path",
    "start-sleep",
    "test-connection",
    "test-netconnection",
    "test-path",
    "where-object",
    "write-host",
    "write-output",
    // Their short names
    "cat",
    "cd",
    "chdir",
    "compare",
    "cvpa",
    "diff",
    "dir",
    "echo",
    "fl",
    "ft",
    "fw",
    "gal",
    "gc",
    "gci",
    "gcim",
    "gcm",
    "gdr",
    "ghy",
    "gi",
    "gl",
    "gm",
    "gp",
    "gps",
    "gpv",
    "group",
    "gsv",
    "gu",
    "gv",
    "gwmi",
    "h",
    "history",
    "ls",
    "measure",
    "oh",
    "ps",
    "pwd",
    "rvpa",
    "select",
    "sl",
    "sleep",
    "sls",
    "sort",
    "type",
    "where",
    "write",
];

/// The same for programs that come with Windows.
const PROGRAMS: &[&str] = &[
    "driverquery",
    "findstr",
    "hostname",
    "netstat",
    "pathping",
    "ping",
    "quser",
    "qwinsta",
    "systeminfo",
    "tasklist",
    "tracert",
    "tree",
    "where",
    "whoami",
];

/// Options that name another computer, and how much of them is enough to be understood.
const SERVER_OPTIONS: &[(&str, usize)] = &[
    ("-computername", 2),
    ("-cn", 3),
    ("-cimsession", 3),
    ("-servername", 3),
    ("-__server", 3),
    ("-ipaddress", 3),
];

/// These take the same arguments on every system.
const SHARED: &[&str] = &["docker", "docker-compose", "git", "kubectl"];

/// Whatever their arguments are.
const ALWAYS: &[(&[&str], &str)] = &[
    (
        &[
            "Format-Volume",
            "Clear-Disk",
            "Initialize-Disk",
            "Remove-Partition",
            "diskpart",
        ],
        "格式化磁盘或重新分区",
    ),
    (
        &["Stop-Computer", "Restart-Computer", "shutdown", "logoff"],
        "关机、重启或注销",
    ),
    (
        &["Stop-Service", "spsv", "Remove-Service"],
        "停止或移除服务",
    ),
    (&["Clear-RecycleBin"], "清空回收站，无法恢复"),
    (&["Remove-VM", "Stop-VM"], "删除或停止虚拟机"),
    (
        &["Remove-LocalUser", "Disable-LocalUser", "Remove-ADUser"],
        "删除或停用账户",
    ),
    (
        &["Disable-NetAdapter", "Remove-NetIPAddress"],
        "断开网络，当前连接也可能中断",
    ),
    (
        &[
            "Uninstall-Package",
            "Uninstall-Module",
            "Uninstall-WindowsFeature",
            "Remove-WindowsFeature",
            "Disable-WindowsOptionalFeature",
            "Remove-AppxPackage",
        ],
        "卸载软件或系统功能",
    ),
    (&["Unregister-ScheduledTask"], "删除计划任务"),
    (
        &["Invoke-Expression", "iex"],
        "把一段文字当命令执行，看不出会做什么",
    ),
];

/// Programs with a word that says what they do, and those that stop or remove something.
const STOPPING: &[(&str, &[&str], &str)] = &[
    ("net", &["stop"], "停止服务"),
    ("net", &["/delete"], "删除账户或网络连接"),
    ("sc", &["stop", "delete"], "停止或移除服务"),
    ("Set-Service", &["disabled"], "禁用服务"),
    ("reg", &["delete"], "删除注册表项"),
    ("schtasks", &["/delete"], "删除计划任务"),
    (
        "vssadmin",
        &["delete", "resize"],
        "删除还原点，之后无法恢复",
    ),
    ("wbadmin", &["delete"], "删除备份，之后无法恢复"),
    ("wmic", &["delete"], "删除 WMI 对象"),
    ("Set-NetFirewallProfile", &["false"], "关闭防火墙"),
    ("netsh", &["off", "reset"], "关闭或重置网络、防火墙设置"),
    ("wsl", &["--unregister"], "删除整个 Linux 子系统"),
    ("winget", &["uninstall", "remove"], "卸载软件包"),
    ("choco", &["uninstall"], "卸载软件包"),
    ("scoop", &["uninstall"], "卸载软件包"),
];

#[derive(Default)]
struct Command {
    words: Vec<String>,
    /// Something is piped into it.
    is_fed: bool,
    /// There is a comma outside of quotes. A program gets several arguments out of such a word.
    has_list: bool,
}

struct Line {
    commands: Vec<Command>,
    /// Nothing in it has to be understood first to know which commands these are.
    is_plain: bool,
}

fn is_single_quote(ch: char) -> bool {
    matches!(ch, '\'' | '\u{2018}'..='\u{201b}')
}

fn is_double_quote(ch: char) -> bool {
    matches!(ch, '"' | '\u{201c}'..='\u{201e}')
}

fn read(line: &str) -> Line {
    let mut is_plain = true;
    let mut commands = vec![Command::default()];
    // What is run in the middle of a quoted text.
    let mut inner = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        let count = commands.len();
        let command = &mut commands[count - 1];
        match ch {
            ' ' | '\t' => command.words.extend(word.take()),
            '\r' | '\n' | ';' | '|' | '&' | '(' | ')' | '{' | '}' => {
                let is_double = matches!(ch, '|' | '&') && chars.next_if_eq(&ch).is_some();
                // A single `&` starts whatever comes behind it.
                is_plain &= !matches!(ch, '(' | ')' | '{' | '}') && (ch != '&' || is_double);
                command.words.extend(word.take());
                let next = Command {
                    is_fed: ch == '|' && !is_double,
                    ..Command::default()
                };
                match command.words.is_empty() {
                    // Behind a `|` it can go on in the next line.
                    true => command.is_fed |= next.is_fed,
                    false => commands.push(next),
                }
            }
            // `2>$null` and `2>&1`
            '>' => {
                if matches!(
                    word.as_deref(),
                    Some("1" | "2" | "3" | "4" | "5" | "6" | "*")
                ) {
                    word = None;
                }
                command.words.extend(word.take());
                while chars.next_if_eq(&' ').is_some() {}
                let rest = |c: &char| !" \t\r\n;|".contains(*c);
                let file: String = std::iter::from_fn(|| chars.next_if(rest)).collect();
                is_plain &= matches!(&*file.to_ascii_lowercase(), "$null" | "&1");
            }
            _ if is_single_quote(ch) || is_double_quote(ch) => {
                let is_end = match is_double_quote(ch) {
                    true => is_double_quote,
                    false => is_single_quote,
                };
                let mut text = String::new();
                loop {
                    match chars.next() {
                        // Two of them stand for one.
                        Some(ch) if is_end(ch) => match chars.next_if(|next| is_end(*next)) {
                            Some(quote) => text.push(quote),
                            None => break,
                        },
                        Some('`') if is_double_quote(ch) => {
                            is_plain = false;
                            text.extend(chars.next());
                        }
                        Some(ch) => text.push(ch),
                        None => {
                            is_plain = false;
                            break;
                        }
                    }
                }
                if is_double_quote(ch)
                    && let Some((_, code)) = text.split_once("$(")
                {
                    is_plain = false;
                    inner.extend(read(code).commands);
                }
                // It depends on what is in front of it whether something behind it is a word of its own.
                is_plain &= chars.peek().is_none_or(|next| " \t\r\n;|".contains(*next));
                word.get_or_insert_default().push_str(&text);
            }
            '`' => {
                is_plain = false;
                match chars.next() {
                    None | Some('\r' | '\n') => command.words.extend(word.take()),
                    Some(ch) => word.get_or_insert_default().push(ch),
                }
            }
            // All of them can stand in front of an option.
            '\u{2013}'..='\u{2015}' => {
                is_plain = false;
                word.get_or_insert_default().push('-');
            }
            _ => {
                // At the start of a word they begin a comment, or a list of things.
                let is_part = matches!(ch, '#' | '@') && word.is_some();
                is_plain &= ch.is_alphanumeric() || is_part || "-_./\\:=,+%*?~^!$".contains(ch);
                command.has_list |= ch == ',';
                word.get_or_insert_default().push(ch);
            }
        }
    }
    if let Some(command) = commands.last_mut() {
        command.words.extend(word);
    }
    commands.extend(inner);
    commands.retain(|command| !command.words.is_empty());
    // What follows that is read in yet another way.
    is_plain &= !commands.iter().any(|c| c.words.iter().any(|w| w == "--%"));
    Line { commands, is_plain }
}

pub(super) fn is_read_only(line: &str) -> bool {
    let line = read(line);
    line.is_plain && !line.commands.is_empty() && line.commands.iter().all(only_looks)
}

/// Windows logs on to whatever server is named, even if something is only looked at there. That is
/// enough to find out the password with.
fn asks_a_server(name: &str, words: &[String]) -> bool {
    let args: Vec<String> = words.iter().map(|word| word.to_ascii_lowercase()).collect();
    let is_option = |(full, least): &(&str, usize)| {
        args.iter().any(|arg| {
            let option = arg.split(':').next().unwrap_or(arg);
            option.len() >= *least && full.starts_with(option)
        })
    };
    args.iter().any(|arg| is_on_a_server(arg))
        || match name.trim_end_matches(".exe") {
            // To test a connection or to ask for a name takes no login, unless another computer does it.
            "resolve-dnsname" | "test-netconnection" => false,
            "test-connection" => is_option(&("-source", 2)) || is_option(&("-src", 3)),
            "driverquery" | "systeminfo" | "tasklist" => args
                .iter()
                .any(|arg| matches!(arg.split(':').next(), Some("/s" | "-s"))),
            "quser" | "qwinsta" => args.iter().any(|arg| arg.contains("server")),
            _ => LOOKING.contains(&name) && SERVER_OPTIONS.iter().any(is_option),
        }
}

/// Whether there is something like `\\server\folder` in a word, on its own or behind an option.
fn is_on_a_server(word: &str) -> bool {
    let text: Vec<char> = word.chars().collect();
    let is_slash = |at: usize| matches!(text.get(at), Some('\\' | '/'));
    let begins_at = |at: usize| match &text[..at] {
        [] | [.., ',' | '='] => true,
        // `C:\\folder` only has one too many.
        [drive, ':'] | [.., ',' | '=' | ':', drive, ':'] => !drive.is_ascii_alphabetic(),
        [.., ':'] => true,
        _ => false,
    };
    word.contains("??")
        || (0..text.len()).any(|at| is_slash(at) && is_slash(at + 1) && begins_at(at))
}

fn only_looks(command: &Command) -> bool {
    let words = &command.words;
    let name = words[0].to_ascii_lowercase();
    // To list these, Windows checks every program that is installed and repairs it if need be.
    let repairs = |word: &String| word.to_ascii_lowercase().contains("win32_product");
    if asks_a_server(&name, words) || words.iter().any(repairs) {
        return false;
    }
    if LOOKING.contains(&&*name) {
        return true;
    }
    // On its own a variable is shown.
    if let Some(variable) = name.strip_prefix('$') {
        let is_name = |ch: char| ch.is_alphanumeric() || "_:.".contains(ch);
        return words.len() == 1 && variable.chars().all(is_name);
    }
    // PowerShell 5 does not tell programs where a word ends if it has a quote in it, and leaves out
    // empty ones.
    let is_exact = |word: &String| {
        let is_open = word.ends_with('\\') && word.contains(char::is_whitespace);
        !word.is_empty() && !word.contains('"') && !is_open
    };
    if command.has_list || !words.iter().all(is_exact) {
        return false;
    }
    let program = name.strip_suffix(".exe").unwrap_or(&name);
    let first = words.get(1).map(|word| word.to_ascii_lowercase());
    let first = first.as_deref();
    match program {
        "ipconfig" => words.len() < 3 && matches!(first, None | Some("/all" | "/displaydns")),
        // What it is given can have it write files.
        "nslookup" => !command.is_fed,
        "reg" => first == Some("query"),
        // Without the ending it is another name for `Set-Content`.
        "sc" => name == "sc.exe" && matches!(first, Some("query" | "queryex" | "qc")),
        _ if SHARED.contains(&program) => {
            let quote = |word: &String| format!(" '{}'", word.replace('\'', r"'\''"));
            let line: String = words[1..].iter().map(quote).collect();
            // If the program is started by a batch file, that reads signs like these once more.
            !line.contains(['$', '&', '|', '<', '>'])
                && read_only::is_read_only(&parse::parse(&(program.to_string() + &line)))
        }
        _ => PROGRAMS.contains(&program),
    }
}

pub(super) fn find(line: &str) -> Found {
    find_in(line, 0)
}

fn find_in(line: &str, depth: usize) -> Found {
    if depth > MAX_DEPTH {
        return None;
    }
    let commands = read(line).commands;
    commands.iter().find_map(|command| destroys(command, depth))
}

fn destroys(command: &Command, depth: usize) -> Found {
    let mut words = &command.words[..];
    loop {
        words = match words {
            [variable, sign, rest @ ..] if variable.starts_with('$') && sign.ends_with('=') => rest,
            [word, rest @ ..] if matches!(&**word, "return" | "sudo" | "gsudo") => rest,
            _ => break,
        };
    }
    let (name, args) = words.split_first()?;
    let name = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let is_called = |other: &str| name.eq_ignore_ascii_case(other);
    let args: Vec<String> = args.iter().map(|arg| arg.to_ascii_lowercase()).collect();
    let has = |text: &str| args.iter().any(|arg| arg == text);
    // An option can be cut short as long as it is clear which one is meant.
    let has_option = |full: &str, least: usize| {
        args.iter().any(|arg| {
            let option = arg.split(':').next().unwrap_or(arg);
            option.len() >= least && full.starts_with(option)
        })
    };
    if has_option("-whatif", 3) {
        return None;
    }
    let always = ALWAYS.iter().find_map(|(names, reason)| {
        let rule = names.iter().find(|name| is_called(name))?;
        Some((*rule, *reason))
    });
    let stopping = STOPPING.iter().find_map(|(program, words, reason)| {
        let is_meant = is_called(program) && words.iter().any(|word| has(word));
        is_meant.then_some((*program, *reason))
    });
    always.or(stopping).or_else(|| match name {
        "remove-item" | "ri" | "rm" | "rmdir" | "rd" | "del" | "erase" => {
            let is_recursive = has_option("-recurse", 2) || has("/s");
            let takes_all = args.iter().any(|arg| {
                let last = arg.rsplit(['\\', '/']).next().unwrap_or(arg);
                matches!(last, "*" | "*.*")
                    || matches!(
                        arg.trim_end_matches(['\\', '/']),
                        "~" | "$home" | "$env:userprofile"
                    )
                    || (arg.len() < 4 && arg.get(1..2) == Some(":"))
            });
            let is_told = command.is_fed || args.iter().any(|arg| arg.contains("$_"));
            match (is_recursive, takes_all, is_told) {
                (true, ..) => Some(("Remove-Item -Recurse", "递归删除文件夹里的所有内容")),
                (_, true, _) => Some(("Remove-Item *", "批量删除文件")),
                (.., true) => Some(("| Remove-Item", "批量删除前面列出的文件")),
                _ => None,
            }
        }
        "format" => args
            .iter()
            .any(|arg| arg.len() == 2 && arg.ends_with(':'))
            .then_some(("format", "格式化磁盘或重新分区")),
        "bcdedit" => (!args.is_empty() && !has("/enum"))
            .then_some(("bcdedit", "修改系统启动项，可能无法开机")),
        "cipher" => args
            .iter()
            .any(|arg| arg.starts_with("/w"))
            .then_some(("cipher /w", "彻底销毁数据，无法恢复")),
        "powershell" | "pwsh" if has("-ec") || has_option("-encodedcommand", 2) => {
            Some(("-EncodedCommand", "命令经过编码，看不出会做什么"))
        }
        "cmd" | "powershell" | "pwsh" | "start" | "start-process" | "saps" => {
            let is_code = |arg: &String| {
                matches!(&**arg, "/c" | "/k") || (arg.len() > 1 && "-command".starts_with(&**arg))
            };
            let start = match args.iter().position(is_code) {
                Some(at) => at + 1,
                None => args.iter().position(|arg| !arg.starts_with(['-', '/']))?,
            };
            find_in(&args[start..].join(" "), depth + 1)
        }
        _ => None,
    })
}
