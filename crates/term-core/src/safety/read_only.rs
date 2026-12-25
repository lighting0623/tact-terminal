//! Which command lines only look at things.
//!
//! This decides what an AI may run without asking. So everything here is a list of what is fine: a
//! command, an option or a script that is not known to leave things as they are counts as changing
//! them.

use super::parse::{Command, Output, Script, Word};
use super::words::{
    Wrapper, assignment, has_letter, has_long, operands, texts, wrapper as find_wrapper,
};

/// None of these writes a file or runs a program, whatever its arguments are.
const ANY_ARGUMENTS: &[&str] = &[
    "ls",
    "ll",
    "la",
    "pwd",
    "whoami",
    "id",
    "uname",
    "uptime",
    "free",
    "df",
    "du",
    "cat",
    "head",
    "tail",
    "wc",
    "cut",
    "tr",
    "grep",
    "egrep",
    "fgrep",
    "stat",
    "which",
    "whereis",
    "type",
    "ps",
    "pgrep",
    "netstat",
    "ping",
    "dig",
    "nslookup",
    "host",
    "traceroute",
    "printenv",
    "cal",
    "lscpu",
    "lsblk",
    "lsusb",
    "last",
    "w",
    "who",
    "echo",
    "true",
    "false",
    "readlink",
    "realpath",
    "basename",
    "dirname",
    "md5sum",
    "sha256sum",
    "shasum",
    "jq",
    "vmstat",
    "iostat",
    "mpstat",
    "top",
    "cd",
];

/// Where a program can be named by its path. Elsewhere anything can hide behind a familiar name.
const PROGRAM_DIRS: &[&str] = &[
    "/bin",
    "/sbin",
    "/usr/bin",
    "/usr/sbin",
    "/usr/local/bin",
    "/usr/local/sbin",
    "/opt/homebrew/bin",
];

pub(super) fn is_read_only(script: &Script) -> bool {
    !script.unclear && !script.commands.is_empty() && script.commands.iter().all(only_reads)
}

fn only_reads(command: &Command) -> bool {
    command.outputs.iter().all(goes_nowhere)
        && command.inner.iter().all(is_read_only)
        && command
            .env
            .iter()
            .all(|(name, value)| harmless_variable(name, &value.text, value.dynamic))
        && if command.words.is_empty() {
            // Only redirects, as in `{ …; } 2>/dev/null`. A variable could change what comes next.
            command.env.is_empty()
        } else {
            words_only_read(&command.words, false)
        }
}

fn goes_nowhere(output: &Output) -> bool {
    let file = &output.file;
    !file.dynamic && matches!(&*file.text, "/dev/null" | "/dev/stdout" | "/dev/stderr")
}

/// Many variables name a program to run, a file to load or where to look for commands.
fn harmless_variable(name: &str, value: &str, dynamic: bool) -> bool {
    match name {
        "LANG" | "LANGUAGE" | "TZ" | "TERM" | "COLUMNS" | "LINES" | "NO_COLOR" | "CLICOLOR"
        | "CLICOLOR_FORCE" | "FORCE_COLOR" => true,
        // This is how to turn the pager off.
        "PAGER" | "GIT_PAGER" | "SYSTEMD_PAGER" => !dynamic && matches!(value, "" | "cat"),
        _ => name.starts_with("LC_"),
    }
}

fn program(word: &Word) -> Option<&str> {
    // On its own `[` is no pattern but another name for `test`.
    if word.dynamic || (word.glob && word.text != "[") {
        return None;
    }
    match word.text.rsplit_once('/') {
        None => Some(&word.text),
        Some((dir, name)) => PROGRAM_DIRS.contains(&dir).then_some(name),
    }
}

/// `more`: other words follow that are not known here, like those that `xargs` adds.
fn words_only_read(words: &[Word], more: bool) -> bool {
    let Some((first, args)) = words.split_first() else {
        return false;
    };
    let Some(name) = program(first) else {
        return false;
    };
    if let Some(wrapper) = find_wrapper(name) {
        return wrapper.transparent && wrapped_only_reads(wrapper, args, more);
    }
    if ANY_ARGUMENTS.contains(&name) {
        return true;
    }
    if name == "printf" {
        return printf(args, more);
    }
    // From here on it depends on the arguments, so they have to be known.
    if more || args.iter().any(|a| a.dynamic) {
        return false;
    }
    if name == "find" {
        return find(args);
    }
    if args.iter().any(|a| a.leading_glob) {
        return false;
    }
    let first_arg = args.first().map_or("", |a| a.text.as_str());
    match name {
        "awk" | "gawk" | "mawk" | "nawk" => awk(args),
        "sed" => sed(args),
        "sort" => !has_letter(args, "o") && !has_long(args, &["--output", "--compress-program"]),
        "uniq" => uniq(args),
        // An index in the name of a variable is evaluated, commands included.
        "test" | "[" => {
            !texts(args).any(|a| matches!(a, "-v" | "-R")) && args.iter().all(is_plain_value)
        }
        "tree" => !has_letter(args, "oR"),
        "file" => !has_letter(args, "C") && !has_long(args, &["--compile"]),
        "rg" => {
            !texts(args).any(|a| matches!(a.split('=').next(), Some("--pre" | "--hostname-bin")))
        }
        "date" => date(args),
        "hostname" => texts(args).all(|a| {
            matches!(
                a,
                "-f" | "-i"
                    | "-I"
                    | "-s"
                    | "-d"
                    | "-A"
                    | "--fqdn"
                    | "--long"
                    | "--short"
                    | "--domain"
                    | "--ip-address"
                    | "--all-ip-addresses"
                    | "--all-fqdns"
            )
        }),
        "ifconfig" => {
            texts(args).all(|a| !a.starts_with('-') || matches!(a, "-a" | "-s" | "-v" | "-l"))
                && operands(args).count() <= 1
        }
        "ip" => ip(args),
        "ss" => !has_letter(args, "KD") && !has_long(args, &["--kill", "--diag"]),
        // `-D` writes its cache. A `D` behind one of the other letters belongs to a value.
        "lsof" => !texts(args).filter(|a| a.starts_with('-')).any(|a| {
            a.split(|c| "cdipsu".contains(c))
                .next()
                .unwrap_or(a)
                .contains('D')
        }),
        "lspci" => !has_letter(args, "MH"),
        "dmesg" => {
            !has_letter(args, "CcDEn")
                && !has_long(
                    args,
                    &[
                        "--clear",
                        "--read-clear",
                        "--console-off",
                        "--console-on",
                        "--console-level",
                    ],
                )
        }
        "sar" => !has_letter(args, "o"),
        "nvidia-smi" => nvidia_smi(args),
        "journalctl" => !has_long(
            args,
            &[
                "--vacuum-size",
                "--vacuum-time",
                "--vacuum-files",
                "--rotate",
                "--flush",
                "--sync",
                "--relinquish-var",
                "--smart-relinquish-var",
                "--setup-keys",
                "--update-catalog",
                "--cursor-file",
                "--image",
            ],
        ),
        "systemctl" => systemctl(args),
        "git" => git(args),
        "docker" => docker(args),
        "docker-compose" => docker_compose(args),
        "kubectl" => kubectl(args),
        "helm" => {
            !has_long(args, &["--kubeconfig"])
                && after_options(args, &["-A"], &["-n", "--namespace", "--kube-context"])
                    .and_then(<[Word]>::first)
                    .is_some_and(|sub| {
                        matches!(&*sub.text, "list" | "ls" | "status" | "get" | "version")
                    })
        }
        "crictl" => matches!(first_arg, "ps" | "pods" | "images" | "logs" | "inspect"),
        "nginx" => {
            !args.is_empty() && texts(args).all(|a| matches!(a, "-t" | "-T" | "-v" | "-V" | "-q"))
        }
        "history" => args.len() <= 1 && first_arg.bytes().all(|b| b.is_ascii_digit()),
        "crontab" => {
            let args: Vec<_> = texts(args).collect();
            matches!(args[..], ["-l"] | ["-l", "-u", _] | ["-u", _, "-l"])
        }
        "fdisk" | "gdisk" | "sfdisk" | "parted" => {
            matches!(first_arg, "-l" | "--list") && operands(args).count() == args.len() - 1
        }
        "mount" => args.is_empty() || (args.len() == 1 && first_arg == "-l"),
        "iptables" | "ip6tables" => {
            let listing = has_letter(args, "LS") || has_long(args, &["--list", "--list-rules"]);
            listing
                && texts(args).all(|a| match a.strip_prefix('-') {
                    Some(long) if long.starts_with('-') => matches!(
                        long,
                        "-list"
                            | "-list-rules"
                            | "-line-numbers"
                            | "-numeric"
                            | "-verbose"
                            | "-table"
                    ),
                    Some(letters) => letters.chars().all(|c| "LSnvxt".contains(c)),
                    None => true,
                })
        }
        "ufw" => first_arg == "status",
        _ => false,
    }
}

fn wrapped_only_reads(wrapper: &Wrapper, args: &[Word], more: bool) -> bool {
    if wrapper.name == "command"
        && args
            .first()
            .is_some_and(|a| matches!(&*a.text, "-v" | "-V"))
    {
        return true;
    }
    let Some(mut rest) = after_options(args, wrapper.plain, wrapper.valued) else {
        return false;
    };
    let options = &args[..args.len() - rest.len()];
    if matches!(wrapper.name, "sudo" | "env") {
        while let Some((name, value)) = rest.first().and_then(assignment) {
            if !harmless_variable(name, value, rest[0].dynamic) {
                return false;
            }
            rest = &rest[1..];
        }
    }
    let Some((own, rest)) = rest.split_at_checked(wrapper.own) else {
        return false;
    };
    if own.iter().any(|w| w.dynamic || w.leading_glob) {
        return false;
    }
    let adds_words = wrapper.name == "xargs";
    if adds_words && !fixed_program(options, rest) {
        return false;
    }
    if rest.is_empty() {
        // `env` prints the variables and `xargs` its input. With more words they would run those.
        return !more && matches!(wrapper.name, "env" | "xargs");
    }
    words_only_read(rest, more || adds_words)
}

/// `xargs -I x x` runs whatever it reads.
fn fixed_program(options: &[Word], command: &[Word]) -> bool {
    let mut options = texts(options);
    while let Some(option) = options.next() {
        let Some(attached) = option.strip_prefix("-I") else {
            continue;
        };
        let placeholder = if attached.is_empty() {
            options.next().unwrap_or_default()
        } else {
            attached
        };
        if !matches!(placeholder, "{}" | "%" | "@")
            || command
                .first()
                .is_some_and(|c| c.text.contains(placeholder))
        {
            return false;
        }
    }
    true
}

/// What follows the options in front. `None` if one of them is not listed.
fn after_options<'a>(args: &'a [Word], plain: &[&str], valued: &[&str]) -> Option<&'a [Word]> {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        let text = word.text.as_str();
        if text == "--" {
            at += 1;
            break;
        }
        if text.len() < 2 || !text.starts_with('-') {
            break;
        }
        let takes_next = valued.contains(&text);
        let known = takes_next
            || plain.contains(&text)
            || valued.iter().any(|v| {
                text.strip_prefix(v)
                    .is_some_and(|value| !v.starts_with("--") || value.starts_with('='))
            })
            // Several letters in one word.
            || (!text.starts_with("--")
                && text[1..]
                    .chars()
                    .all(|c| plain.iter().any(|p| p.len() == 2 && p.ends_with(c))));
        let end = at + 1 + usize::from(takes_next);
        let own = args.get(at..end)?;
        if !known || own.iter().any(|w| w.dynamic || w.leading_glob) {
            return None;
        }
        at = end;
    }
    Some(&args[at..])
}

/// Where a number is wanted ksh takes a calculation, and `a[$(cmd)]` is one that runs a command.
fn is_plain_value(word: &Word) -> bool {
    !word.dynamic && !word.text.contains(['$', '`'])
}

fn printf(args: &[Word], more: bool) -> bool {
    let Some((format, values)) = args.split_first() else {
        return false;
    };
    // With `-v` it sets a variable.
    if format.dynamic || format.text.starts_with('-') {
        return false;
    }
    let only_text = format.text.split('%').skip(1).all(|conversion| {
        let kind =
            conversion.trim_start_matches(|c: char| c.is_ascii_digit() || "-+ .".contains(c));
        kind.is_empty() || kind.starts_with(['s', 'b', 'c', 'q'])
    });
    only_text || (!more && values.iter().all(is_plain_value))
}

fn find(args: &[Word]) -> bool {
    let mut args = args.iter();
    while let Some(word) = args.next() {
        let text = word.text.as_str();
        // `*.log` cannot turn into an action, since none of them has a dot in its name.
        if word.leading_glob && !text.contains('.') {
            return false;
        }
        if matches!(text, "-exec" | "-execdir") {
            let command: Vec<Word> = args
                .by_ref()
                .take_while(|w| !matches!(&*w.text, ";" | "+"))
                .cloned()
                .collect();
            // `{}` becomes the path of a file, or many of them.
            if !words_only_read(&command, true) {
                return false;
            }
        } else if ["-delete", "-ok", "-fprint", "-fls"]
            .iter()
            .any(|action| text.starts_with(action))
        {
            return false;
        }
    }
    true
}

fn uniq(args: &[Word]) -> bool {
    let mut args = args.iter();
    while let Some(word) = args.next() {
        match word.text.as_str() {
            "-f" | "-s" | "-w" | "--skip-fields" | "--skip-chars" | "--check-chars" => {
                args.next();
            }
            option if option.len() > 1 && option.starts_with('-') => {}
            // Whatever comes after the file to read is one to write to, even if it looks like an
            // option. And a pattern can stand for both.
            _ => return !word.glob && args.next().is_none(),
        }
    }
    true
}

fn date(args: &[Word]) -> bool {
    let mut args = texts(args);
    while let Some(arg) = args.next() {
        let fine = match arg {
            "-d" | "--date" | "-r" | "--reference" => args.next().is_some(),
            "-u" | "-R" | "--utc" | "--universal" | "--rfc-email" => true,
            // Everything else sets the clock or could do so.
            _ => [
                "+",
                "--date=",
                "--reference=",
                "--iso-8601",
                "--rfc-3339=",
                "-I",
                "-v",
            ]
            .iter()
            .any(|p| arg.starts_with(p)),
        };
        if !fine {
            return false;
        }
    }
    true
}

fn awk(args: &[Word]) -> bool {
    let mut args = texts(args);
    while let Some(arg) = args.next() {
        let program = match arg {
            "-F" | "-v" => {
                args.next();
                continue;
            }
            "--" => args.next().unwrap_or_default(),
            _ if arg.starts_with("-F") || arg.starts_with("-v") => continue,
            // `-f` runs a file, `-i inplace` changes the files it is given.
            _ if arg.starts_with('-') => return false,
            _ => arg,
        };
        return awk_program_only_reads(program) && args.all(|file| !file.starts_with('-'));
    }
    false
}

fn awk_program_only_reads(program: &str) -> bool {
    // `>` compares and `|` is part of a pattern, unless there is a `print` in front of it.
    let output = program.find("print").map_or("", |at| &program[at..]);
    !["system", "getline", "@"]
        .iter()
        .any(|word| program.contains(word))
        && !output.contains('>')
        && !output.replace("||", "").contains('|')
}

fn sed(args: &[Word]) -> bool {
    let mut scripts = Vec::new();
    let mut files = Vec::new();
    let mut args = texts(args);
    while let Some(arg) = args.next() {
        if let Some(script) = arg.strip_prefix("--expression=") {
            scripts.push(script);
        } else if arg.starts_with("--") {
            match arg {
                "--expression" => scripts.push(args.next().unwrap_or("?")),
                "--quiet" | "--silent" | "--regexp-extended" | "--posix" | "--separate"
                | "--unbuffered" | "--null-data" => {}
                _ => return false,
            }
        } else if let Some(letters) = arg.strip_prefix('-').filter(|l| !l.is_empty()) {
            // `-i` changes the files and `-f` runs one.
            let Some(at) = letters.find(|c| !"nErsuz".contains(c)) else {
                continue;
            };
            match letters[at..].strip_prefix('e') {
                Some("") => scripts.push(args.next().unwrap_or("?")),
                Some(script) => scripts.push(script),
                None => return false,
            }
        } else {
            files.push(arg);
        }
    }
    if scripts.is_empty() {
        scripts.extend(files.first());
    }
    !scripts.is_empty() && scripts.into_iter().all(sed_script_only_reads)
}

/// Follows the commands that are used for looking at files. `w` writes one, and `e` runs a command.
fn sed_script_only_reads(script: &str) -> bool {
    let chars: Vec<char> = script.chars().collect();
    let mut at = 0;
    loop {
        while chars
            .get(at)
            .is_some_and(|c| c.is_ascii_whitespace() || matches!(c, ';' | '{' | '}'))
        {
            at += 1;
        }
        if at == chars.len() {
            return true;
        }
        let Some(next) = sed_command(&chars, at) else {
            return false;
        };
        at = next;
    }
}

/// Where the command that starts at `at` ends. `None` if it is not known to only read.
fn sed_command(chars: &[char], at: usize) -> Option<usize> {
    let digits = |from: usize| {
        let rest = chars.get(from..).unwrap_or_default();
        from + rest.iter().take_while(|c| c.is_ascii_digit()).count()
    };
    let mut at = sed_address(chars, at)?;
    if chars.get(at) == Some(&',') {
        at = sed_address(chars, at + 1)?;
    }
    while matches!(chars.get(at), Some(' ' | '!')) {
        at += 1;
    }
    let end = match *chars.get(at)? {
        'q' | 'Q' => digits(at + 1),
        c if "pdn=NPDhHgGx".contains(c) => at + 1,
        's' => {
            let delimiter = *chars.get(at + 1)?;
            if !"/|#,@:!%~_+".contains(delimiter) {
                return None;
            }
            let replacement = sed_pattern(chars, at + 2, delimiter)?;
            let mut end = sed_replacement(chars, replacement, delimiter)?;
            while chars
                .get(end)
                .is_some_and(|c| c.is_ascii_digit() || "gpiImM".contains(*c))
            {
                end += 1;
            }
            end
        }
        _ => return None,
    };
    let rest = chars.get(end..).unwrap_or_default();
    let next = rest.iter().find(|c| **c != ' ');
    next.is_none_or(|c| matches!(c, ';' | '}' | '\n'))
        .then_some(end)
}

fn sed_address(chars: &[char], at: usize) -> Option<usize> {
    let number = |from: usize| {
        let rest = chars.get(from..).unwrap_or_default();
        from + rest.iter().take_while(|c| c.is_ascii_digit()).count()
    };
    match chars.get(at) {
        Some('$') => Some(at + 1),
        Some('+' | '~') => Some(number(at + 1)),
        Some(c) if c.is_ascii_digit() => {
            let end = number(at);
            Some(if chars.get(end) == Some(&'~') {
                number(end + 1)
            } else {
                end
            })
        }
        Some('/') => {
            let end = sed_pattern(chars, at + 1, '/')?;
            Some(end + usize::from(matches!(chars.get(end), Some('I' | 'M'))))
        }
        _ => Some(at),
    }
}

/// Behind the pattern that starts at `at` and the delimiter that ends it.
fn sed_pattern(chars: &[char], mut at: usize, delimiter: char) -> Option<usize> {
    loop {
        match *chars.get(at)? {
            c if c == delimiter => return Some(at + 1),
            '\n' => return None,
            '\\' => at += 2,
            '[' => {
                at += 1;
                at += usize::from(chars.get(at) == Some(&'^'));
                // Right at the start it does not end the list.
                at += usize::from(chars.get(at) == Some(&']'));
                loop {
                    match *chars.get(at)? {
                        ']' => break,
                        // GNU ends the pattern here and BSD does not, so it is anyone's guess.
                        c if c == delimiter || c == '\n' => return None,
                        // `[:alpha:]`
                        '[' if matches!(chars.get(at + 1), Some(':' | '.' | '=')) => {
                            let kind = chars[at + 1];
                            let len = chars[at + 2..].windows(2).position(|w| w == [kind, ']'])?;
                            if chars[at..at + 2 + len].contains(&delimiter) {
                                return None;
                            }
                            at += len + 4;
                        }
                        _ => at += 1,
                    }
                }
                at += 1;
            }
            _ => at += 1,
        }
    }
}

fn sed_replacement(chars: &[char], mut at: usize, delimiter: char) -> Option<usize> {
    loop {
        match *chars.get(at)? {
            c if c == delimiter => return Some(at + 1),
            '\n' => return None,
            '\\' => at += 2,
            _ => at += 1,
        }
    }
}

fn ip(args: &[Word]) -> bool {
    const OPTIONS: &[&str] = &[
        "-4", "-6", "-0", "-s", "-stats", "-d", "-details", "-br", "-brief", "-c", "-color", "-j",
        "-json", "-p", "-pretty", "-o", "-oneline", "-h", "-human",
    ];
    let Some([object, rest @ ..]) = after_options(args, OPTIONS, &[]) else {
        return false;
    };
    let action = rest.first().map(|a| a.text.as_str());
    match object.text.as_str() {
        // `ip link s` is short for `set`, elsewhere `s` stands for `show`.
        "a" | "addr" | "address" | "r" | "route" if action == Some("s") => true,
        "a" | "addr" | "address" | "r" | "route" | "l" | "link" | "n" | "neigh" => {
            action.is_none_or(|a| matches!(a, "show" | "list" | "ls" | "get"))
        }
        _ => false,
    }
}

fn nvidia_smi(args: &[Word]) -> bool {
    let subcommand = args.first().filter(|a| !a.text.starts_with('-'));
    subcommand.is_none_or(|s| matches!(&*s.text, "dmon" | "pmon" | "topo"))
        && texts(args).filter(|a| a.starts_with('-')).all(|a| {
            matches!(
                a,
                "-L" | "-q" | "-x" | "-i" | "-l" | "-lms" | "-d" | "-m" | "--list-gpus"
            ) || ["--query-", "--format=", "--id=", "--loop=", "--loop-ms="]
                .iter()
                .any(|p| a.starts_with(p))
        })
}

fn systemctl(args: &[Word]) -> bool {
    const PLAIN: &[&str] = &[
        "-a",
        "-l",
        "-q",
        "--all",
        "--full",
        "--quiet",
        "--user",
        "--system",
        "--failed",
        "--plain",
        "--no-pager",
        "--no-legend",
    ];
    const VALUED: &[&str] = &[
        "-n",
        "-o",
        "-p",
        "-t",
        "--lines",
        "--output",
        "--property",
        "--state",
        "--type",
    ];
    // Behind the verb there can be options as well.
    texts(args)
        .filter(|a| a.starts_with('-'))
        .all(|a| PLAIN.contains(&a) || VALUED.iter().any(|v| a.starts_with(v)))
        && after_options(args, PLAIN, VALUED).is_some_and(|rest| {
            rest.first().is_none_or(|verb| {
                matches!(
                    &*verb.text,
                    "status"
                        | "list-units"
                        | "list-unit-files"
                        | "list-timers"
                        | "is-active"
                        | "is-enabled"
                        | "is-failed"
                        | "show"
                        | "cat"
                )
            })
        })
}

fn git(args: &[Word]) -> bool {
    let Some([sub, rest @ ..]) = after_options(args, &["--no-pager"], &["-C"]) else {
        return false;
    };
    // The names behind these are looked for. Without them, a name is one for something new.
    let is_search = |a: &str| {
        [
            "--list",
            "--contains",
            "--no-contains",
            "--merged",
            "--no-merged",
            "--points-at",
        ]
        .contains(&a.split('=').next().unwrap_or(a))
    };
    let is_layout = |a: &str| {
        ["--sort", "--format", "--color", "--column", "--abbrev"]
            .contains(&a.split('=').next().unwrap_or(a))
    };
    let lists_names = |letters: &str, list_letter: &str| {
        let searching = texts(rest).any(|a| is_search(a) || a == list_letter);
        texts(rest).all(|a| match a.strip_prefix('-') {
            None => searching,
            Some(long) if long.starts_with('-') => {
                is_search(a)
                    || is_layout(a)
                    || matches!(
                        a,
                        "--all" | "--remotes" | "--verbose" | "--show-current" | "--no-color"
                    )
            }
            Some(short) => a == list_letter || short.chars().all(|c| letters.contains(c)),
        })
    };
    match sub.text.as_str() {
        "status" | "rev-parse" | "ls-files" | "describe" => true,
        "log" | "diff" | "show" => !has_long(rest, &["--output"]),
        "branch" => lists_names("arvq", "--list"),
        "tag" => lists_names("n0123456789", "-l"),
        "remote" => match rest.first().map(|a| a.text.as_str()) {
            None => true,
            Some("-v" | "--verbose") => rest.len() == 1,
            Some(action) => matches!(action, "show" | "get-url"),
        },
        _ => false,
    }
}

fn docker(args: &[Word]) -> bool {
    let Some([sub, rest @ ..]) = after_options(args, &[], &["-c", "--context"]) else {
        return false;
    };
    let action = rest.first().map_or("", |a| a.text.as_str());
    match sub.text.as_str() {
        "ps" | "images" | "logs" | "inspect" | "stats" | "info" | "version" | "top" | "port" => {
            true
        }
        "container" => matches!(
            action,
            "ls" | "ps" | "logs" | "inspect" | "stats" | "top" | "port"
        ),
        "image" => matches!(action, "ls" | "inspect"),
        "network" | "volume" => matches!(action, "ls" | "inspect"),
        "compose" => docker_compose(rest),
        _ => false,
    }
}

fn docker_compose(args: &[Word]) -> bool {
    const VALUED: &[&str] = &[
        "-f",
        "-p",
        "--file",
        "--project-name",
        "--project-directory",
        "--profile",
        "--env-file",
    ];
    let Some([sub, rest @ ..]) = after_options(args, &[], VALUED) else {
        return false;
    };
    match sub.text.as_str() {
        "ps" | "logs" | "images" => true,
        "config" => !has_letter(rest, "o") && !has_long(rest, &["--output"]),
        _ => false,
    }
}

fn kubectl(args: &[Word]) -> bool {
    // A configuration can name a program to log in with. The others write files.
    let risky = [
        "--kubeconfig",
        "--profile",
        "--log-",
        "--cache-dir",
        "--output-directory",
    ];
    if texts(args).any(|a| risky.iter().any(|r| a.starts_with(r))) {
        return false;
    }
    let valued = ["-n", "--namespace", "--context", "--cluster"];
    let Some([sub, rest @ ..]) = after_options(args, &["-A", "--all-namespaces"], &valued) else {
        return false;
    };
    let action = rest.first().map_or("", |a| a.text.as_str());
    match sub.text.as_str() {
        "get" | "describe" | "logs" | "top" | "version" | "cluster-info" | "api-resources" => true,
        "config" => matches!(action, "view" | "current-context" | "get-contexts"),
        "rollout" => matches!(action, "status" | "history"),
        _ => false,
    }
}
