//! How shells write words and paths. On Windows `\` stands between folders, so PowerShell needs another
//! sign that takes the meaning from a character: the backtick.

use crate::paths::{drive_in_unix, is_drive, is_windows_path, separator_of};

/// The way a shell reads what is typed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dialect {
    /// bash, zsh, fish and the like.
    #[default]
    Posix,
    /// The same in a Linux that runs inside of Windows.
    Wsl,
    PowerShell,
    /// The command prompt of Windows.
    Cmd,
}

impl Dialect {
    /// That of a program such as `/bin/zsh` or `pwsh.exe`.
    pub fn of(program: &str) -> Self {
        let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
        let name = name.to_ascii_lowercase();
        match name.strip_suffix(".exe").unwrap_or(&name) {
            "pwsh" | "powershell" => Self::PowerShell,
            "cmd" => Self::Cmd,
            "wsl" => Self::Wsl,
            _ => Self::Posix,
        }
    }

    pub(crate) fn is_posix(self) -> bool {
        matches!(self, Self::Posix | Self::Wsl)
    }

    /// It takes the meaning from the character behind it.
    pub fn escape_sign(self) -> char {
        match self {
            Self::Posix | Self::Wsl => '\\',
            Self::PowerShell => '`',
            Self::Cmd => '^',
        }
    }

    /// What can stand between two folders.
    pub fn separators(self) -> &'static [char] {
        if self.is_posix() {
            &['/']
        } else {
            &['/', '\\']
        }
    }

    /// Whether a word is the way to something rather than a name to look for.
    pub(crate) fn is_way(self, word: &str) -> bool {
        word.contains(self.separators())
            || word.starts_with(['.', '~'])
            || (!self.is_posix() && is_drive(word))
    }

    /// The name at the end of a path that is being typed. `~` and `C:` stand for all that is in there.
    pub(crate) fn last_name(self, path: &str) -> &str {
        if path == "~" || (!self.is_posix() && is_drive(path)) {
            return "";
        }
        path.rsplit(self.separators()).next().unwrap_or(path)
    }

    /// Between the folders of a path on this computer such as `path`, the way it is typed.
    pub fn slash_in(self, path: &str) -> char {
        if self.is_posix() {
            '/'
        } else {
            separator_of(path)
        }
    }

    /// `text` as one word that stands for nothing but itself. A leading `~/` is still home.
    pub fn escape(self, text: &str) -> String {
        match self {
            Self::Posix | Self::Wsl => escape_for_posix(text),
            Self::PowerShell => text
                .char_indices()
                .flat_map(|(at, ch)| {
                    let has_meaning = ch.is_whitespace()
                        || "`$'\"(){};,|&<>".contains(ch)
                        // Curly quotes are quotes there as well.
                        || matches!(ch, '\u{2018}'..='\u{201e}')
                        || (at == 0 && "@#".contains(ch));
                    has_meaning.then_some('`').into_iter().chain([ch])
                })
                .collect(),
            Self::Cmd => {
                let has_meaning = |ch: char| ch.is_whitespace() || "&()^=;!,'`+|<>%".contains(ch);
                match text.contains(has_meaning) {
                    true => format!("\"{text}\""),
                    false => text.to_string(),
                }
            }
        }
    }

    /// The same for a path on this computer.
    pub fn escape_path(self, path: &str) -> String {
        if self.is_posix() && is_windows_path(path) {
            return self.escape(&drive_in_unix(path, self == Self::Wsl));
        }
        self.escape(path)
    }
}

/// `text` with everything escaped that a shell would take apart or expand.
fn escape_for_posix(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (idx, ch) in text.char_indices() {
        let plain = !ch.is_ascii()
            || ch.is_ascii_alphanumeric()
            || "_-./:@%+,".contains(ch)
            || (idx > 0 && "=~#".contains(ch))
            || (idx == 0 && text.starts_with("~/"));
        if !plain {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_stands_for_itself_in_every_shell() {
        for (text, posix, powershell, cmd) in [
            ("src", "src", "src", "src"),
            ("My Docs", r"My\ Docs", "My` Docs", "\"My Docs\""),
            ("中文 目录", r"中文\ 目录", "中文` 目录", "\"中文 目录\""),
            (
                "a&b (1).txt",
                r"a\&b\ \(1\).txt",
                "a`&b` `(1`).txt",
                "\"a&b (1).txt\"",
            ),
            ("it's", r"it\'s", "it`'s", "\"it's\""),
            ("$x,y;z", r"\$x,y\;z", "`$x`,y`;z", "\"$x,y;z\""),
            ("“报告”", "“报告”", "`“报告`”", "“报告”"),
            ("#1", r"\#1", "`#1", "#1"),
            ("@me", "@me", "`@me", "@me"),
            ("a@b#c", "a@b#c", "a@b#c", "a@b#c"),
            ("~/a b", r"~/a\ b", "~/a` b", "\"~/a b\""),
        ] {
            assert_eq!(Dialect::Posix.escape(text), posix, "{text}");
            assert_eq!(Dialect::PowerShell.escape(text), powershell, "{text}");
            assert_eq!(Dialect::Cmd.escape(text), cmd, "{text}");
        }
        let path = r"C:\Program Files\a.txt";
        for (dialect, escaped) in [
            (Dialect::Posix, r"C:/Program\ Files/a.txt"),
            (Dialect::Wsl, r"/mnt/c/Program\ Files/a.txt"),
            (Dialect::PowerShell, r"C:\Program` Files\a.txt"),
            (Dialect::Cmd, "\"C:\\Program Files\\a.txt\""),
        ] {
            assert_eq!(dialect.escape_path(path), escaped);
        }
        assert_eq!(Dialect::Posix.slash_in(path), '/');
        assert_eq!(Dialect::PowerShell.slash_in(path), '\\');
        assert_eq!(Dialect::PowerShell.slash_in("/srv"), '/');
        // On other systems it is a character like any other.
        assert_eq!(Dialect::Posix.escape_path(r"/srv/a\b"), r"/srv/a\\b");
    }

    #[test]
    fn a_shell_is_known_by_its_program() {
        for (program, dialect) in [
            (
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                Dialect::PowerShell,
            ),
            (r"C:\Windows\System32\PowerShell.EXE", Dialect::PowerShell),
            ("/opt/homebrew/bin/pwsh", Dialect::PowerShell),
            (r"C:\WINDOWS\system32\cmd.exe", Dialect::Cmd),
            ("wsl.exe", Dialect::Wsl),
            (r"C:\Program Files\Git\bin\bash.exe", Dialect::Posix),
            ("/bin/zsh", Dialect::Posix),
            ("", Dialect::Posix),
        ] {
            assert_eq!(Dialect::of(program), dialect, "{program}");
        }
    }

    #[test]
    fn the_name_that_is_looked_for_stands_at_the_end() {
        assert_eq!(Dialect::Posix.last_name("~/De"), "De");
        assert_eq!(Dialect::Posix.last_name(r"a\b"), r"a\b");
        assert_eq!(Dialect::Posix.last_name("C:"), "C:");
        assert_eq!(Dialect::PowerShell.last_name(r"C:\Pro"), "Pro");
        assert_eq!(Dialect::PowerShell.last_name("C:"), "");
        assert_eq!(Dialect::PowerShell.last_name(r"~\"), "");
        assert!(Dialect::PowerShell.is_way("C:") && !Dialect::Posix.is_way("C:"));
        assert!(Dialect::PowerShell.is_way(r"a\b") && !Dialect::Posix.is_way(r"a\b"));
    }
}
