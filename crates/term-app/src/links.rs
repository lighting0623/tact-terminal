use std::path::Path;
use std::process::Command;

use term_completer::paths::is_windows_path;
use term_core::TermLine;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetectedLink {
    Url(String),
    FilePath {
        path: String,
        line: Option<usize>,
        col: Option<usize>,
    },
}

/// Whether a character stands between two words without being a blank, or around them.
pub fn is_separator(c: char) -> bool {
    matches!(c,
        '"' | '\'' | '`' | '<' | '>' | '[' | ']' | '{' | '}' | '(' | ')' | '|' | ';'
        // “ ” ‘ ’ …
        | '\u{2018}'..='\u{201f}' | '\u{2026}'
        // What tables and trees are drawn with.
        | '\u{2500}'..='\u{259f}'
        // 、 。 《 》 「 」 【 】
        | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{301f}'
        // ！ （ ） ， ： ； ？ ～ and the like
        | '\u{ff01}'..='\u{ff0f}' | '\u{ff1a}'..='\u{ff20}'
        | '\u{ff3b}'..='\u{ff40}' | '\u{ff5b}'..='\u{ff65}'
    )
}

/// What follows a word, and only belongs to it in front of another character.
pub const CLOSING: [char; 5] = ['.', ',', ':', '!', '?'];

/// Detect a clickable URL (`https://...`, `http://...`, `file://...`) or file path
/// (`/etc/nginx/nginx.conf`, `~/project/a.rs:42:10`, `crates/term-app/src/main.rs:12`)
/// at cell column `col` of a terminal output line. With `is_windows` folders can have a `\` between them.
pub fn detect_link_at_cell(line: &TermLine, col: usize, is_windows: bool) -> Option<DetectedLink> {
    if line.cells.is_empty() {
        return None;
    }
    let mut text = String::with_capacity(line.cells.len());
    let mut target_byte: Option<usize> = None;

    for (idx, cell) in line.cells.iter().enumerate() {
        if cell.flags.is_spacer() {
            if idx == col && target_byte.is_none() {
                target_byte = Some(text.len());
            }
            continue;
        }
        let ch = if cell.ch == '\0' { ' ' } else { cell.ch };
        if idx == col {
            target_byte = Some(text.len());
        }
        text.push(ch);
    }
    let byte_idx = target_byte?;
    if byte_idx >= text.len() {
        return None;
    }

    // Expand left/right around `byte_idx` to grab the whitespace/delimiter-bounded token
    let is_token_char =
        |c: char| !c.is_whitespace() && !is_separator(c) && !('\u{4e00}'..='\u{9fff}').contains(&c);

    let ch_at = text[byte_idx..].chars().next()?;
    if !is_token_char(ch_at) {
        return None;
    }

    let mut start = byte_idx;
    for (i, c) in text[..byte_idx].char_indices().rev() {
        if is_token_char(c) {
            start = i;
        } else {
            break;
        }
    }
    let mut end = byte_idx + ch_at.len_utf8();
    for (rel, c) in text[end..].char_indices() {
        if is_token_char(c) {
            end = byte_idx + ch_at.len_utf8() + rel + c.len_utf8();
        } else {
            break;
        }
    }

    let token = text[start..end].trim_end_matches(CLOSING);
    if token.is_empty() {
        return None;
    }

    if token.starts_with("https://") || token.starts_with("http://") || token.starts_with("file://")
    {
        return Some(DetectedLink::Url(token.to_string()));
    }

    // Parse optional `:line` or `:line:col` suffix on file paths
    let (raw_path, line_num, col_num) = split_path_line_col(token);
    let is_path = match is_windows {
        true => is_windows_path(raw_path) || looks_like_file_path(&raw_path.replace('\\', "/")),
        false => looks_like_file_path(raw_path),
    };
    if is_path {
        return Some(DetectedLink::FilePath {
            path: raw_path.to_string(),
            line: line_num,
            col: col_num,
        });
    }
    None
}

fn split_path_line_col(token: &str) -> (&str, Option<usize>, Option<usize>) {
    let number_behind = |text: &'_ str| {
        let (rest, number) = text.rsplit_once(':')?;
        let is_number = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
        (is_number && !rest.is_empty()).then(|| (rest.len(), number.parse().ok()))
    };
    let Some((end, last)) = number_behind(token) else {
        return (token, None, None);
    };
    match number_behind(&token[..end]) {
        Some((end, line)) => (&token[..end], line, last),
        None => (&token[..end], last, None),
    }
}

fn looks_like_file_path(p: &str) -> bool {
    if p.len() < 2 || p.contains("://") {
        return false;
    }
    if p.starts_with('/') || p.starts_with("~/") || p.starts_with("./") || p.starts_with("../") {
        return p.len() >= 2 && p.chars().any(|c| c.is_alphanumeric());
    }
    // Relative source/config path containing a `/` and a filename/extension
    if p.contains('/') {
        let last = p.rsplit('/').next().unwrap_or("");
        return !last.is_empty() && (last.contains('.') || last.len() >= 2);
    }
    false
}

/// Resolve a clicked local file path against the tab's current working directory and `~`.
pub fn resolve_local_path(raw: &str, cwd: &str) -> String {
    // One that says where it begins takes the place of the folder.
    let path = Path::new(cwd).join(term_ssh::expand_tilde_path(raw));
    path.to_string_lossy().to_string()
}

/// Escape strings safely for AppleScript string literals (`"` and `\`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn escape_applescript_str(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r'], " ")
}

/// Fire a native desktop notification on a detached background thread (zero UI stall).
pub fn send_desktop_notification(title: &str, subtitle: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification \"{}\" with title \"{}\" subtitle \"{}\"",
            escape_applescript_str(body),
            escape_applescript_str(title),
            escape_applescript_str(subtitle),
        );
        std::thread::spawn(move || {
            let _ = Command::new("osascript").args(["-e", &script]).output();
        });
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let full_title = if subtitle.trim().is_empty() {
            title.to_string()
        } else {
            format!("{title} · {subtitle}")
        };
        // The texts can say anything, so they are kept out of the script.
        const SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; \
             $n = New-Object System.Windows.Forms.NotifyIcon; \
             $n.Icon = [System.Drawing.SystemIcons]::Information; \
             $n.Visible = $true; \
             $n.ShowBalloonTip(3500, $env:TACT_TITLE, $env:TACT_TEXT, \
             [System.Windows.Forms.ToolTipIcon]::Info); \
             Start-Sleep -Milliseconds 3800; $n.Dispose()";
        let text = body.to_string();
        std::thread::spawn(move || {
            let _ = Command::new("powershell.exe")
                .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", SCRIPT])
                .env("TACT_TITLE", full_title)
                .env("TACT_TEXT", text)
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        });
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        let summary = if subtitle.trim().is_empty() {
            title.to_string()
        } else {
            format!("{title} · {subtitle}")
        };
        let body_owned = body.to_string();
        std::thread::spawn(move || {
            let _ = Command::new("notify-send")
                .args([&summary, &body_owned])
                .output();
        });
    }
}

/// Backward-compatible wrapper calling [`send_desktop_notification`].
pub fn send_macos_notification(title: &str, subtitle: &str, body: &str) {
    send_desktop_notification(title, subtitle, body);
}

#[cfg(test)]
mod tests {
    use super::*;
    use term_core::{Cell, CellFlags, TermColor};

    fn line_from_str(s: &str) -> TermLine {
        TermLine {
            cells: s
                .chars()
                .map(|ch| Cell {
                    ch,
                    fg: TermColor::Default,
                    bg: TermColor::Default,
                    flags: CellFlags::empty(),
                })
                .collect(),
            wrapped: false,
        }
    }

    #[test]
    fn detects_urls_and_file_paths_with_line_and_col() {
        let l1 = line_from_str("Listening on https://api.example.com:8443/v1/health?ok=1, ready!");
        let col = "Listening on https://api".chars().count();
        assert_eq!(
            detect_link_at_cell(&l1, col, false),
            Some(DetectedLink::Url(
                "https://api.example.com:8443/v1/health?ok=1".into()
            ))
        );

        let l2 = line_from_str("  --> crates/term-app/src/workspace.rs:420:15");
        let col2 = "  --> crates/term-app".chars().count();
        assert_eq!(
            detect_link_at_cell(&l2, col2, false),
            Some(DetectedLink::FilePath {
                path: "crates/term-app/src/workspace.rs".into(),
                line: Some(420),
                col: Some(15),
            })
        );

        let l3 = line_from_str("配置文件路径 /etc/nginx/nginx.conf 已重载");
        let col3 = "配置文件路径 /etc/nginx".chars().count();
        assert_eq!(
            detect_link_at_cell(&l3, col3, false),
            Some(DetectedLink::FilePath {
                path: "/etc/nginx/nginx.conf".into(),
                line: None,
                col: None,
            })
        );

        // On Windows folders look different, and in other places a `\` is no sign of one.
        let found = |text: &str, part: &str, is_windows| {
            let col = text[..text.find(part).unwrap()].chars().count();
            match detect_link_at_cell(&line_from_str(text), col, is_windows) {
                Some(DetectedLink::FilePath { path, line, col }) => Some((path, line, col)),
                _ => None,
            }
        };
        for (text, part, path, line, col) in [
            (
                r"--> src\main.rs:42:7",
                "main",
                r"src\main.rs",
                Some(42),
                Some(7),
            ),
            (r"at C:\a\b.rs:10", "b.rs", r"C:\a\b.rs", Some(10), None),
            (r"open D:\备份.txt", "txt", r"txt", None, None),
            (r"in .\out\x86, ok", "out", r".\out\x86", None, None),
            (r"(C:/a/b)", "a/", "C:/a/b", None, None),
            (
                r"\\nas\photos\1.jpg",
                "nas",
                r"\\nas\photos\1.jpg",
                None,
                None,
            ),
        ] {
            let expected = (path != "txt").then(|| (path.to_string(), line, col));
            assert_eq!(found(text, part, true), expected, "{text}");
        }
        assert_eq!(found(r"grep \d+\.txt", "d+", false), None);
        assert_eq!(found(r"at C:\a\b.rs:10", "b.rs", false), None);

        assert_eq!(
            escape_applescript_str("say \"hi\"\\ok\nnow"),
            "say \\\"hi\\\"\\\\ok now"
        );
    }
}
