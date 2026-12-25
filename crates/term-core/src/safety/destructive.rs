//! Commands that destroy data, or take down a host, a service or its network.
//!
//! On production hosts these need a second look before they run. Missing one of them here is not a
//! loophole, since nothing is let through because of it. But a dialog that comes up for nothing
//! teaches people to confirm without reading, so this stays with what is clearly dangerous.

use super::parse::{Command, Script, Word, parse};
use super::words::{Wrapper, assignment, has_letter, has_long, operands, texts, wrapper};

/// A name for the rule, and what to tell the user.
pub(super) type Found = Option<(&'static str, &'static str)>;

/// Commands that start others which start others are followed this far.
const MAX_DEPTH: usize = 8;

const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash", "fish"];

const DATABASE_CLIENTS: &[&str] = &[
    "mysql",
    "mariadb",
    "psql",
    "sqlite3",
    "clickhouse-client",
    "mongosh",
    "mongo",
    "redis-cli",
    "sqlplus",
    "sqlcmd",
    "cockroach",
];

/// Programs whose first word says what they do, with those words that stop or remove something.
const STOPPING: &[(&str, &[&str], &str)] = &[
    (
        "systemctl",
        &["stop", "disable", "mask", "kill"],
        "停止或禁用服务",
    ),
    (
        "systemctl",
        &[
            "poweroff",
            "reboot",
            "halt",
            "kexec",
            "suspend",
            "hibernate",
            "rescue",
            "emergency",
            "isolate",
        ],
        "关机、重启或切换运行级别",
    ),
    (
        "supervisorctl",
        &["stop", "shutdown", "remove"],
        "停止或移除服务",
    ),
    ("pm2", &["stop", "delete", "del", "kill"], "停止或移除服务"),
    ("helm", &["uninstall", "delete", "del"], "卸载整套应用"),
    ("zpool", &["destroy", "labelclear"], "销毁存储池"),
    ("zfs", &["destroy", "rollback"], "销毁或回滚存储卷"),
    (
        "cryptsetup",
        &["luksFormat", "erase", "luksErase"],
        "清除加密磁盘",
    ),
    (
        "diskutil",
        &[
            "eraseDisk",
            "eraseVolume",
            "partitionDisk",
            "zeroDisk",
            "reformat",
        ],
        "擦除磁盘或重新分区",
    ),
    ("nft", &["flush"], "清空防火墙规则"),
    ("ufw", &["disable", "reset"], "关闭或重置防火墙"),
    (
        "apt",
        &["remove", "purge", "autoremove", "autopurge"],
        "卸载软件包",
    ),
    ("apt-get", &["remove", "purge", "autoremove"], "卸载软件包"),
    ("yum", &["remove", "erase", "autoremove"], "卸载软件包"),
    ("dnf", &["remove", "erase", "autoremove"], "卸载软件包"),
];

/// Whatever their arguments are.
const ALWAYS: &[(&[&str], &str)] = &[
    (&["mke2fs", "mkswap"], "格式化磁盘"),
    (&["shred", "blkdiscard"], "彻底销毁数据，无法恢复"),
    (
        &[
            "pvremove", "vgremove", "lvremove", "vgreduce", "lvreduce", "pvcreate",
        ],
        "删除或缩小存储卷",
    ),
    (&["reboot", "poweroff", "halt"], "关机或重启主机"),
    (&["dropdb"], "删除数据库"),
    (&["ifdown"], "断开网络，当前连接也可能中断"),
];

/// Changing the rights of everything below one of these breaks the system.
const SYSTEM_DIRS: &[&str] = &[
    "/", "/bin", "/boot", "/dev", "/etc", "/home", "/lib", "/lib64", "/opt", "/root", "/sbin",
    "/srv", "/usr", "/var",
];

pub(super) fn find(script: &Script, line: &str) -> Found {
    if line.replace(' ', "").contains(":(){") {
        return Some(("fork bomb", "会不断复制自己，直到主机卡死"));
    }
    in_script(script, 0).or_else(|| in_database(script, line))
}

fn in_script(script: &Script, depth: usize) -> Found {
    if depth > MAX_DEPTH {
        return None;
    }
    let in_commands = script
        .commands
        .iter()
        .enumerate()
        .find_map(|(at, command)| {
            let before = &script.commands[..at];
            overwrites(command)
                .or_else(|| in_words(&command.words, depth))
                .or_else(|| downloaded_script(command, before))
                .or_else(|| command.inner.iter().find_map(|s| in_script(s, depth + 1)))
                .or_else(|| in_quoted_text(command, depth))
        });
    let in_comments = || {
        // At its prompt, zsh takes a `#` for a word like any other and runs what follows the
        // command that it is in.
        script.comments.iter().find_map(|comment| {
            let mut rest = parse(comment);
            rest.commands.drain(..1.min(rest.commands.len()));
            in_script(&rest, depth + 1)
        })
    };
    in_commands.or_else(in_comments).or_else(|| {
        // What a here-document says is run if it goes to a shell.
        let to_shell = script.commands.iter().any(|c| {
            program(&c.words).is_some_and(|p| SHELLS.contains(&p.name) || p.name == "ssh")
        });
        script
            .bodies
            .iter()
            .filter(|_| to_shell)
            .find_map(|body| in_script(&parse(body), depth + 1))
    })
}

/// Text in quotes may be a command for later or for elsewhere: `trap 'rm -r x' EXIT`, `ansible all
/// -a 'rm -r x'`. Since it may as well be plain text, this only looks for what deletes something.
fn in_quoted_text(command: &Command, depth: usize) -> Found {
    let texts = command.words.iter().filter(|w| w.text.contains(' '));
    texts
        .filter_map(|word| in_script(&parse(&word.text), depth + 1))
        .find(|(rule, _)| matches!(*rule, "rm -r" | "rm *" | "find -delete" | "mkfs" | "dd of="))
}

/// What a command comes down to: `rm` for `sudo -u app nice rm x`.
struct Program<'a> {
    name: &'a str,
    args: &'a [Word],
    /// It is run for a whole list of things, by `xargs`.
    bulk: bool,
}

fn program(words: &[Word]) -> Option<Program<'_>> {
    let (mut words, mut bulk) = (words, false);
    for _ in 0..MAX_DEPTH {
        let (first, args) = words.split_first()?;
        let name = base_name(&first.text);
        let Some(wrapper) = wrapper(name) else {
            return Some(Program { name, args, bulk });
        };
        bulk |= matches!(name, "xargs" | "parallel");
        words = wrapped(wrapper, args);
    }
    None
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn wrapped<'a>(wrapper: &Wrapper, args: &'a [Word]) -> &'a [Word] {
    let valued: Vec<&str> = [wrapper.valued, wrapper.more_valued].concat();
    let mut rest = behind_options(args, &valued);
    while rest.first().and_then(assignment).is_some() {
        rest = &rest[1..];
    }
    rest.get(wrapper.own..).unwrap_or_default()
}

/// What follows the options in front, `valued` being those with a value.
fn behind_options<'a>(args: &'a [Word], valued: &[&str]) -> &'a [Word] {
    let mut at = 0;
    while let Some(text) = args.get(at).map(|w| w.text.as_str()) {
        if text == "--" {
            at += 1;
            break;
        }
        if !text.starts_with('-') {
            break;
        }
        at += 1 + usize::from(valued.contains(&text));
    }
    args.get(at..).unwrap_or_default()
}

/// Options with a value of the programs in here that have subcommands.
const VALUED: &[&str] = &[
    "-n",
    "-c",
    "-o",
    "-t",
    "-H",
    "-M",
    "--namespace",
    "--context",
    "--kube-context",
    "--kubeconfig",
    "--cluster",
    "--host",
    "--config",
];

/// The words that are neither options nor the value of one.
fn bare<'a>(args: &'a [Word], valued: &[&str]) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut args = texts(args);
    while let Some(text) = args.next() {
        if valued.contains(&text) {
            args.next();
        } else if !text.starts_with('-') {
            found.push(text);
        }
    }
    found
}

fn joined(words: &[Word]) -> String {
    texts(words).collect::<Vec<_>>().join(" ")
}

fn in_words(words: &[Word], depth: usize) -> Found {
    if depth > MAX_DEPTH {
        return None;
    }
    let Program { name, args, bulk } = program(words)?;
    if bulk && deletes(name) {
        return Some(("xargs rm", "批量删除文件，无法撤销"));
    }
    if let Some(text) = text_to_run(name, args) {
        return in_script(&parse(&text), depth + 1);
    }
    if let Some(inner) = words_to_run(name, args) {
        return in_words(inner, depth + 1);
    }
    let bare_words = bare(args, VALUED);
    let verb = bare_words.first().copied().unwrap_or_default();
    if let Some((rule, _, reason)) = STOPPING
        .iter()
        .find(|(program, verbs, _)| *program == name && verbs.contains(&verb))
    {
        return Some((rule, reason));
    }
    if let Some((names, reason)) = ALWAYS.iter().find(|(names, _)| names.contains(&name)) {
        return Some((names[0], reason));
    }
    if verb == "stop" && texts(words).any(|w| w.starts_with("/etc/init.d/")) {
        return Some(("service stop", "停止服务"));
    }
    match name {
        "rm" => rm(args),
        "find" => find_action(args, depth),
        "dd" => texts(args)
            .filter_map(|a| a.strip_prefix("of="))
            .any(|file| !matches!(file, "/dev/null" | "/dev/stdout"))
            .then_some(("dd of=", "直接覆盖目标磁盘或文件")),
        _ if name.starts_with("mkfs") => Some(("mkfs", "格式化磁盘")),
        "wipefs" => (has_letter(args, "ao") || has_long(args, &["--all", "--offset"]))
            .then_some(("wipefs", "擦除磁盘上的文件系统标记")),
        "fdisk" | "gdisk" | "cfdisk" | "sfdisk" | "sgdisk" | "parted" => {
            let looks = match name {
                "sgdisk" => "p",
                "sfdisk" => "ld",
                _ => "l",
            };
            let looks = has_letter(args, looks)
                || has_long(args, &["--list", "--print", "--dump"])
                || verb == "print"
                || bare_words.last() == Some(&"print");
            (!looks).then_some(("fdisk", "修改磁盘分区"))
        }
        "mdadm" => has_long(
            args,
            &["--stop", "--zero-superblock", "--create", "--remove"],
        )
        .then_some(("mdadm", "停止或重建磁盘阵列")),
        "shutdown" => (!has_letter(args, "c")).then_some(("shutdown", "关机或重启主机")),
        "init" | "telinit" => matches!(verb, "0" | "1" | "6" | "s" | "S")
            .then_some(("init", "关机、重启或切换运行级别")),
        "service" => (bare_words.get(1) == Some(&"stop")).then_some(("service stop", "停止服务")),
        "kill" => kill(args),
        "killall" | "pkill" => {
            (!only_notifies(args)).then_some(("pkill", "按名称结束进程，可能停掉整个服务"))
        }
        "iptables" | "ip6tables" => {
            let closes =
                has_letter(args, "P") && texts(args).any(|a| matches!(a, "DROP" | "REJECT"));
            (closes || has_letter(args, "F") || has_long(args, &["--flush"]))
                .then_some(("iptables", "清空或封死防火墙规则，可能连不上主机"))
        }
        "ifconfig" => texts(args)
            .any(|a| a == "down")
            .then_some(("ifconfig down", "断开网络，当前连接也可能中断")),
        "ip" => {
            let has = |word: &str| texts(args).any(|a| a == word);
            (has("flush") || (has("set") && has("down")) || (has("del") && has("default")))
                .then_some(("ip", "断开网络，当前连接也可能中断"))
        }
        "nmcli" => texts(args)
            .any(|a| matches!(a, "down" | "off" | "disconnect"))
            .then_some(("nmcli", "断开网络，当前连接也可能中断")),
        "chmod" => chmod(args),
        "chown" | "chgrp" => (is_recursive(args) && operands(args).skip(1).any(is_system_dir))
            .then_some(("chown -R", "递归修改系统目录的归属")),
        "mv" => {
            let (to, from) = bare_words.split_last()?;
            (*to == "/dev/null" || from.iter().any(|dir| is_system_dir_itself(dir)))
                .then_some(("mv", "移走系统目录，或移进 /dev/null 丢掉"))
        }
        "crontab" => has_letter(args, "r").then_some(("crontab -r", "清空全部定时任务")),
        "userdel" | "deluser" => (has_letter(args, "r")
            || has_long(args, &["--remove", "--remove-home", "--remove-all-files"]))
        .then_some(("userdel -r", "删除用户和主目录")),
        "rsync" => texts(args)
            .any(|a| a == "--del" || a.starts_with("--delete") || a == "--remove-source-files")
            .then_some(("rsync --delete", "删除目标目录里多出来的文件")),
        "tee" if operands(args).any(is_disk) => Some(("tee /dev/sd", "直接覆盖磁盘内容")),
        "cp" if operands(args).last().is_some_and(is_disk) => {
            Some(("cp /dev/sd", "直接覆盖磁盘内容"))
        }
        "mysqladmin" => texts(args)
            .any(|a| matches!(a, "drop" | "shutdown"))
            .then_some(("mysqladmin", "删除数据库或关闭数据库服务")),
        "docker" | "podman" | "nerdctl" => docker(args),
        "docker-compose" => compose(args),
        "kubectl" | "oc" => kubectl(args),
        _ => None,
    }
}

fn deletes(name: &str) -> bool {
    matches!(name, "rm" | "unlink" | "shred" | "truncate")
}

/// A command line that is handed to a shell as text, like that of `sh -c`.
fn text_to_run(name: &str, args: &[Word]) -> Option<String> {
    let behind = |wanted: &dyn Fn(&str) -> bool| {
        let at = texts(args).position(wanted)?;
        args.get(at + 1).map(|w| w.text.clone())
    };
    match name {
        "eval" => Some(joined(args)),
        "su" | "runuser" => behind(&|a| matches!(a, "-c" | "--command")),
        "watch" => Some(joined(behind_options(args, &["-n", "--interval"]))),
        "ssh" => {
            const VALUED: &[&str] = &[
                "-b", "-c", "-D", "-E", "-e", "-F", "-I", "-i", "-J", "-L", "-l", "-m", "-O", "-o",
                "-p", "-Q", "-R", "-S", "-W", "-w",
            ];
            Some(joined(behind_options(args, VALUED).get(1..)?))
        }
        _ if SHELLS.contains(&name) => {
            behind(&|a| a.starts_with('-') && !a.starts_with("--") && a.contains('c'))
        }
        _ => None,
    }
}

/// The command that is run inside a container.
fn words_to_run<'a>(name: &str, args: &'a [Word]) -> Option<&'a [Word]> {
    let at = texts(args).position(|a| a == "exec")?;
    let args = &args[at + 1..];
    match name {
        "docker" | "podman" | "nerdctl" | "docker-compose" => {
            const VALUED: &[&str] = &[
                "-e",
                "-u",
                "-w",
                "--env",
                "--user",
                "--workdir",
                "--env-file",
            ];
            behind_options(args, VALUED).get(1..)
        }
        "kubectl" | "oc" => {
            let at = texts(args).position(|a| a == "--")?;
            args.get(at + 1..)
        }
        _ => None,
    }
}

fn is_recursive(args: &[Word]) -> bool {
    has_letter(args, "rR") || has_long(args, &["--recursive"])
}

fn rm(args: &[Word]) -> Found {
    if is_recursive(args) {
        return Some(("rm -r", "递归删除目录，无法撤销"));
    }
    operands(args)
        .any(|target| base_name(target) == "*")
        .then_some(("rm *", "删除目录下的全部文件，无法撤销"))
}

fn find_action(args: &[Word], depth: usize) -> Found {
    let found = ("find -delete", "批量删除文件，无法撤销");
    if texts(args).any(|a| a == "-delete") {
        return Some(found);
    }
    let mut commands = (0..args.len())
        .filter(|at| {
            ["-exec", "-ok"]
                .iter()
                .any(|a| args[*at].text.starts_with(a))
        })
        .map(|at| &args[at + 1..]);
    commands.find_map(|command| {
        let deletes = program(command).is_some_and(|p| deletes(p.name));
        if deletes {
            Some(found)
        } else {
            in_words(command, depth + 1)
        }
    })
}

/// What comes before the names or numbers of the processes.
fn signal(args: &[Word]) -> Option<&str> {
    let first = args.first()?.text.as_str();
    if matches!(first, "-s" | "-n" | "--signal") {
        return args.get(1).map(|w| w.text.as_str());
    }
    first
        .strip_prefix("--signal=")
        .or_else(|| first.strip_prefix('-'))
        .filter(|s| !s.is_empty() && !s.starts_with('-'))
}

fn kill(args: &[Word]) -> Found {
    let own = match args.first().map_or("", |a| a.text.as_str()) {
        "-s" | "-n" | "--signal" => 2,
        first if first.starts_with('-') && first != "--" => 1,
        _ => 0,
    };
    let targets = args.get(own..).unwrap_or_default();
    let notifies = only_notifies(args);
    texts(targets).find_map(|target| match target {
        "1" if !notifies => Some(("kill 1", "结束 1 号进程，主机会停机")),
        "-1" => Some(("kill -1", "结束全部进程")),
        _ => None,
    })
}

/// These signals ask for a reload or only check whether a process is there.
fn only_notifies(args: &[Word]) -> bool {
    signal(args).is_some_and(|s| {
        let name = s.strip_prefix("SIG").unwrap_or(s);
        matches!(
            name,
            "0" | "1" | "HUP" | "USR1" | "USR2" | "WINCH" | "CONT" | "10" | "12" | "28" | "18"
        )
    })
}

fn is_system_dir(path: &str) -> bool {
    let inside = path.strip_suffix('*').unwrap_or(path);
    is_system_dir_itself(inside)
}

fn is_system_dir_itself(path: &str) -> bool {
    let path = match path.trim_end_matches('/') {
        "" if path.starts_with('/') => "/",
        trimmed => trimmed,
    };
    SYSTEM_DIRS.contains(&path)
}

fn chmod(args: &[Word]) -> Found {
    let recursive = is_recursive(args);
    let mut operands = operands(args);
    let mode = operands.next()?;
    // The last digit is for everyone, and so are `o` and `a`.
    let for_everyone = if mode.bytes().all(|b| b.is_ascii_digit()) {
        mode.bytes().last().is_some_and(|b| (b - b'0') & 2 != 0)
    } else {
        mode.split(',').any(|part| {
            let Some(at) = part.find(['+', '=']) else {
                return false;
            };
            let (who, what) = part.split_at(at);
            what.contains('w') && who.contains(['o', 'a'])
        })
    };
    if recursive && for_everyone {
        return Some(("chmod -R 777", "递归开放所有人可写"));
    }
    ((recursive || for_everyone) && operands.any(is_system_dir))
        .then_some(("chmod", "修改系统目录的权限"))
}

fn docker(args: &[Word]) -> Found {
    let args = behind_options(args, VALUED);
    let mut verbs = operands(args);
    let (verb, object) = (verbs.next()?, verbs.next().unwrap_or_default());
    let rest = &args[1..];
    let (verb, object) = match verb {
        "compose" => return compose(rest),
        "container" => (object, ""),
        _ => (verb, object),
    };
    match (verb, object) {
        ("stop" | "kill", _) => Some(("docker stop", "停止容器")),
        ("rm" | "remove", _) => (has_letter(rest, "f") || has_long(rest, &["--force"]))
            .then_some(("docker rm -f", "强制删除运行中的容器")),
        ("volume", "rm" | "remove" | "prune") => Some(("docker volume rm", "删除数据卷，无法恢复")),
        ("system" | "image" | "network", "prune") | ("prune", _) => {
            Some(("docker prune", "清理容器、镜像或网络"))
        }
        ("stack" | "service", "rm" | "remove") => Some(("docker service rm", "删除整套服务")),
        ("swarm", "leave") => Some(("docker swarm leave", "退出集群，服务会停止")),
        _ => None,
    }
}

fn compose(args: &[Word]) -> Found {
    let args = behind_options(
        args,
        &[
            "-f",
            "-p",
            "--file",
            "--project-name",
            "--project-directory",
            "--profile",
            "--env-file",
        ],
    );
    matches!(operands(args).next()?, "down" | "stop" | "kill" | "rm")
        .then_some(("docker compose down", "停止或删除整套容器"))
}

fn kubectl(args: &[Word]) -> Found {
    let words = bare(args, VALUED);
    match *words.first()? {
        "delete" => {
            // Pods and jobs come back or are done, unless it is all of them.
            let kind = words.get(1).copied().unwrap_or_default().to_lowercase();
            let kind = kind.split('/').next().unwrap_or_default();
            let routine = matches!(
                kind,
                "pod" | "pods" | "po" | "job" | "jobs" | "event" | "events"
            );
            (!routine || has_long(args, &["--all"])).then_some(("kubectl delete", "删除集群资源"))
        }
        "drain" => Some(("kubectl drain", "清空节点上的全部工作负载")),
        "scale" => format!("{} ", joined(args).replace('=', " "))
            .contains("--replicas 0 ")
            .then_some(("kubectl scale", "副本数缩到 0，服务会停止")),
        "replace" => {
            has_long(args, &["--force"]).then_some(("kubectl replace", "删除并重建集群资源"))
        }
        _ => None,
    }
}

fn is_disk(path: &str) -> bool {
    path.strip_prefix("/dev/").is_some_and(|device| {
        [
            "sd", "hd", "vd", "xvd", "nvme", "mmcblk", "disk", "rdisk", "mapper/", "md", "dm-",
        ]
        .iter()
        .any(|kind| device.starts_with(kind))
    })
}

/// A redirect to a disk, or one that replaces a file the system cannot do without.
fn overwrites(command: &Command) -> Found {
    command.outputs.iter().find_map(|output| {
        let path = output.file.text.as_str();
        if is_disk(path) {
            return Some(("> /dev/sd", "直接覆盖磁盘内容"));
        }
        if path == "/proc/sysrq-trigger" {
            return Some(("sysrq", "直接触发内核操作，可能立即重启"));
        }
        let vital = matches!(
            path,
            "/etc/passwd" | "/etc/shadow" | "/etc/group" | "/etc/sudoers" | "/etc/fstab"
        ) || path.starts_with("/etc/ssh/")
            || path.starts_with("/boot/");
        (vital && !output.append).then_some(("> /etc", "覆盖关键系统文件"))
    })
}

/// Something from the network that goes straight to a shell.
fn downloaded_script(command: &Command, before: &[Command]) -> Found {
    let downloads = |c: &Command| {
        program(&c.words).is_some_and(|p| matches!(p.name, "curl" | "wget" | "fetch"))
    };
    let Program { name, args, .. } = program(&command.words)?;
    let from_pipe = before
        .iter()
        .any(|c| c.pipeline == command.pipeline && downloads(c));
    let from_inside = command
        .inner
        .iter()
        .flat_map(|s| &s.commands)
        .any(downloads);
    let runs = if SHELLS.contains(&name) {
        // With `-c` the script is another one, unless that is what was downloaded.
        from_inside || (from_pipe && text_to_run(name, args).is_none())
    } else if matches!(name, "eval" | "source" | ".") {
        from_inside
    } else {
        // `python -m json.tool` is only there to make it readable.
        let bare = args.iter().all(|a| a.text == "-");
        let interpreter = ["python", "perl", "ruby", "node", "php"]
            .iter()
            .any(|i| name.starts_with(i));
        from_pipe && interpreter && bare
    };
    runs.then_some(("curl | sh", "直接执行从网络下载的脚本"))
}

/// Statements that reach a database, on the command line or typed into its client.
fn in_database(script: &Script, line: &str) -> Found {
    let first = script.commands.first()?.words.first()?;
    let is_statement = matches!(
        first.text.to_lowercase().as_str(),
        "drop" | "truncate" | "delete" | "update" | "flushall" | "flushdb"
    ) && !has_letter(&script.commands[0].words, "sr");
    if !is_statement && !script.commands.iter().any(mentions_a_client) {
        return None;
    }
    let text = line.to_lowercase();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if ["flushall", "flushdb"].iter().any(|s| text.contains(s)) {
        return Some(("flushall", "清空 Redis 数据"));
    }
    if ["database", "schema", "table", "tablespace", "keyspace"]
        .iter()
        .any(|what| text.contains(&format!("drop {what}")))
        || [".dropdatabase(", ".drop(", ".deletemany({})"]
            .iter()
            .any(|s| text.contains(s))
    {
        return Some(("drop", "删除数据库或数据表"));
    }
    if text.contains("truncate ") {
        return Some(("truncate", "清空整张数据表"));
    }
    let whole_table = text.split(';').any(|statement| {
        let changes = statement.contains("delete from ")
            || (statement.contains("update ") && statement.contains(" set "));
        changes && !statement.contains(" where") && !statement.contains(" limit ")
    });
    whole_table.then_some(("no where", "没有 WHERE 条件，会改动整张表"))
}

/// Looks at all words, since the client may be run by `docker exec` or `sudo`.
fn mentions_a_client(command: &Command) -> bool {
    texts(&command.words).any(|word| DATABASE_CLIENTS.contains(&base_name(word)))
        || command
            .inner
            .iter()
            .flat_map(|s| &s.commands)
            .any(mentions_a_client)
}
