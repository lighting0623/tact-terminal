//! What both sides of the judgement need to know about the words of a command.

use super::parse::Word;

pub(super) fn texts(words: &[Word]) -> impl Iterator<Item = &str> {
    words.iter().map(|w| w.text.as_str())
}

/// The words that are not options.
pub(super) fn operands(words: &[Word]) -> impl Iterator<Item = &str> {
    texts(words).filter(|t| !t.starts_with('-'))
}

/// One of `letters` is among the short options, which may be written together: the `r` of `-fr`.
pub(super) fn has_letter(words: &[Word], letters: &str) -> bool {
    texts(words)
        .filter(|t| t.starts_with('-') && !t.starts_with("--"))
        .any(|t| t.contains(|c| letters.contains(c)))
}

/// One of the long options `names` is there. It may be cut short (`--out` for `--output`) and have
/// a value (`--output=x`).
pub(super) fn has_long(words: &[Word], names: &[&str]) -> bool {
    texts(words)
        .filter(|t| t.len() > 2 && t.starts_with("--"))
        .filter_map(|t| t.split('=').next())
        .any(|given| names.iter().any(|name| name.starts_with(given)))
}

/// A command whose purpose is to run another one: `sudo rm x`.
pub(super) struct Wrapper {
    pub name: &'static str,
    /// Options that do not matter for what the other command may do.
    pub plain: &'static [&'static str],
    /// The same, for those that have a value.
    pub valued: &'static [&'static str],
    /// Other options that have a value.
    pub more_valued: &'static [&'static str],
    /// How many words of its own come before the command, like the duration of `timeout`.
    pub own: usize,
    /// Something that only reads is still only reading when it is run by this.
    pub transparent: bool,
}

const PLAIN: Wrapper = Wrapper {
    name: "",
    plain: &[],
    valued: &[],
    more_valued: &[],
    own: 0,
    transparent: false,
};

const WRAPPERS: &[Wrapper] = &[
    Wrapper {
        name: "sudo",
        plain: &["-n", "-E", "-H", "-S"],
        valued: &["-u", "--user", "-g", "--group"],
        more_valued: &[
            "-C", "-D", "-h", "-p", "-R", "-r", "-T", "-t", "-U", "--chdir", "--host", "--prompt",
        ],
        transparent: true,
        ..PLAIN
    },
    Wrapper {
        name: "env",
        plain: &["-i", "-0", "--ignore-environment", "--null"],
        valued: &["-u", "--unset"],
        more_valued: &["-C", "--chdir", "-S", "--split-string"],
        transparent: true,
        ..PLAIN
    },
    Wrapper {
        name: "timeout",
        plain: &["-v", "--foreground", "--preserve-status", "--verbose"],
        valued: &["-k", "-s", "--kill-after", "--signal"],
        own: 1,
        transparent: true,
        ..PLAIN
    },
    Wrapper {
        name: "nice",
        valued: &["-n", "--adjustment"],
        transparent: true,
        ..PLAIN
    },
    Wrapper {
        name: "ionice",
        plain: &["-t"],
        valued: &["-c", "-n", "--class", "--classdata"],
        transparent: true,
        ..PLAIN
    },
    Wrapper {
        name: "stdbuf",
        valued: &["-i", "-o", "-e"],
        transparent: true,
        ..PLAIN
    },
    Wrapper {
        name: "time",
        plain: &["-p", "-v", "-l"],
        more_valued: &["-f", "-o"],
        transparent: true,
        ..PLAIN
    },
    Wrapper {
        name: "command",
        plain: &["-p"],
        transparent: true,
        ..PLAIN
    },
    Wrapper {
        name: "xargs",
        plain: &["-0", "-r", "-t", "-x", "--null", "--no-run-if-empty"],
        valued: &["-n", "-P", "-L", "-s", "-d", "-E", "-I"],
        more_valued: &["-a", "-J", "-R", "-S", "--arg-file"],
        transparent: true,
        ..PLAIN
    },
    // These leave something behind, or it is not worth telling whether they do.
    Wrapper {
        name: "nohup",
        ..PLAIN
    },
    Wrapper {
        name: "setsid",
        ..PLAIN
    },
    Wrapper {
        name: "exec",
        more_valued: &["-a"],
        ..PLAIN
    },
    Wrapper {
        name: "builtin",
        ..PLAIN
    },
    Wrapper {
        name: "doas",
        more_valued: &["-u", "-C"],
        ..PLAIN
    },
    Wrapper {
        name: "busybox",
        ..PLAIN
    },
    Wrapper {
        name: "toybox",
        ..PLAIN
    },
    Wrapper {
        name: "caffeinate",
        more_valued: &["-t", "-w"],
        ..PLAIN
    },
    Wrapper {
        name: "parallel",
        more_valued: &["-j", "--jobs", "-n", "-I", "-a"],
        ..PLAIN
    },
    Wrapper {
        name: "chroot",
        own: 1,
        ..PLAIN
    },
    Wrapper {
        name: "flock",
        more_valued: &["-w", "-E", "--timeout"],
        own: 1,
        ..PLAIN
    },
];

pub(super) fn wrapper(name: &str) -> Option<&'static Wrapper> {
    WRAPPERS.iter().find(|w| w.name == name)
}

/// `NAME=value` as `sudo` and `env` take it, which they do even when it is quoted.
pub(super) fn assignment(word: &Word) -> Option<(&str, &str)> {
    let (name, value) = word.text.split_once('=')?;
    let is_name = !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    is_name.then_some((name, value))
}
