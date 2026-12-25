//! Keeps the echo of our own remote bootstrap off the screen.
//!
//! Bringing blocks to a remote shell starts with typing a cryptic line into it (see
//! [`crate::remote_hook`]). The shell echoes what is typed, so that line would flash by on every
//! connect, and stay behind in the `ssh …` block. Rows are compared with the line itself, so nothing
//! but our own text is ever left out, and the grid is never modified.
//!
//! Side panels open right after connecting, so rows are often cut short by a narrower grid, sometimes
//! while the echo is still arriving. Every row is therefore recognized on its own.

use crate::cell::{Cell, TermLine};
use crate::remote_hook::REQUEST;

/// What gets echoed.
const TYPED: &str = REQUEST.trim_ascii();

/// The beginning, behind the prompt. Enough to recognize the first row by.
const HEAD: &str = ": __MT_HOOKED";

/// No two parts of `TYPED` are the same over this length, so a row that long has only one place in it.
const UNIQUE_LEN: usize = 24;

/// One echo: from (`row`, `col`) up to but not including row `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Echo {
    row: usize,
    /// Cells before this column are the shell prompt, which stays visible.
    col: usize,
    end: usize,
}

/// Copy `rows` without any bootstrap echo. `cursor` is a (row, column) within `rows`; returned is
/// where it ends up in the copy.
pub(crate) fn without_bootstrap_echo<'a>(
    rows: impl Iterator<Item = &'a TermLine> + Clone,
    cursor: (usize, usize),
) -> (Vec<TermLine>, (usize, usize)) {
    let mut echoes = find_echoes(rows.clone()).into_iter().peekable();
    if echoes.peek().is_none() {
        return (rows.cloned().collect(), cursor);
    }

    let mut out: Vec<TermLine> = Vec::with_capacity(rows.size_hint().0);
    let mut new_cursor = None;
    for (i, line) in rows.enumerate() {
        while echoes.peek().is_some_and(|e| e.end <= i) {
            echoes.next();
        }
        match echoes.peek() {
            Some(echo) if echo.row <= i => {
                if i == echo.row {
                    let mut prompt = line.clone();
                    prompt.cells[echo.col..].fill(Cell::default());
                    prompt.wrapped = false;
                    let has_cursor = (echo.row..echo.end).contains(&cursor.0);
                    if has_cursor {
                        new_cursor = Some((out.len(), echo.col));
                    }
                    if has_cursor || !prompt.is_empty() {
                        out.push(prompt);
                    }
                }
            }
            _ => {
                if i == cursor.0 {
                    new_cursor = Some((out.len(), cursor.1));
                }
                out.push(line.clone());
            }
        }
    }
    let end = (out.len().saturating_sub(1), cursor.1);
    (out, new_cursor.unwrap_or(end))
}

fn find_echoes<'a>(rows: impl Iterator<Item = &'a TermLine>) -> Vec<Echo> {
    let mut echoes = Vec::new();
    // The echo we are in, and how much of `TYPED` it has covered so far.
    let mut open: Option<(Echo, usize)> = None;
    let mut prev: Option<&TermLine> = None;

    for (i, line) in rows.enumerate() {
        if let Some((echo, pos)) = open.take() {
            open = follow(pos, line).map(|pos| (echo, pos));
            if open.is_none() {
                echoes.push(Echo { end: i, ..echo });
            }
        }
        if open.is_none() {
            open = start(i, line, prev);
        }
        prev = Some(line);
    }
    echoes.extend(open.map(|(echo, _)| Echo {
        end: usize::MAX,
        ..echo
    }));
    echoes
}

/// Check whether an echo starts in row `i`, or started in the row above without being noticed yet.
fn start(i: usize, line: &TermLine, prev: Option<&TermLine>) -> Option<(Echo, usize)> {
    let echo = |row, col| Echo { row, col, end: 0 };
    if may_hold_head(line) {
        let text = row_text(line);
        if let Some(col) = text.find(HEAD) {
            let len = readings(&text[col..], is_full(line))
                .find(|t| TYPED.starts_with(t))?
                .len();
            return Some((echo(i, col), len));
        }
    }
    if may_be_inner_row(line) {
        let pos = locate(&row_text(line), is_full(line))?;
        // The row above ends with the beginning, unless a narrower grid has cut that off.
        let head_col = prev.and_then(|prev| {
            readings(&row_text(prev), is_full(prev)).find_map(|text| {
                (1..HEAD.len())
                    .rev()
                    .map(|n| (text.strip_suffix(&TYPED[..n]), n))
                    .find_map(|(prompt, _)| prompt.filter(|p| p.is_empty() || p.ends_with(' ')))
                    .map(str::len)
            })
        });
        return Some(match head_col {
            Some(col) => (echo(i - 1, col), pos),
            None => (echo(i, 0), pos),
        });
    }
    None
}

/// If the row continues `TYPED` after `pos`, return the position it reaches.
fn follow(pos: usize, line: &TermLine) -> Option<usize> {
    let text = row_text(line);
    let rest = &TYPED[pos..];
    // Rows are trimmed, so a space at a line break is missing in either of them.
    let gap = rest.len() - rest.trim_start().len();
    if text.is_empty() {
        return (gap > 0).then_some(pos + gap);
    }
    if rest[gap..].starts_with(text.trim_start()) {
        return Some(pos + gap + text.trim_start().len());
    }
    // The rows before were cut short: find the place again. A short text only counts as the end.
    locate(&text, is_full(line)).or_else(|| rest.ends_with(&text).then_some(TYPED.len()))
}

/// Find a row in `TYPED` by its text alone, and return the position it reaches.
fn locate(text: &str, full: bool) -> Option<usize> {
    readings(text, full)
        .filter(|t| t.len() >= UNIQUE_LEN)
        .find_map(|t| TYPED.find(t).map(|at| at + t.len()))
}

/// `text`, and for a full row also without the last cell: when the grid gets narrower, the cursor is
/// pushed back onto it, and the echo goes on from there.
fn readings(text: &str, full: bool) -> impl Iterator<Item = &str> {
    let shorter = full.then(|| &text[..text.len() - 1]);
    std::iter::once(text).chain(shorter)
}

fn is_full(line: &TermLine) -> bool {
    line.cells.last().is_some_and(|c| c.ch != ' ')
}

/// Cheap test that keeps a long scrollback affordable on every frame: `MT_HOOKED` is nine cells in a
/// row, so probing every ninth cell cannot miss it.
fn may_hold_head(line: &TermLine) -> bool {
    const RUN: usize = "MT_HOOKED".len();
    line.cells
        .iter()
        .skip(RUN - 1)
        .step_by(RUN)
        .any(|c| matches!(c.ch, 'M' | 'T' | '_' | 'H' | 'O' | 'K' | 'E' | 'D'))
        && line
            .cells
            .windows(6)
            .any(|w| w.iter().map(|c| c.ch).eq("__MT_H".chars()))
}

/// Just as cheap: does the row start with neighbours that also are neighbours in `TYPED`?
fn may_be_inner_row(line: &TermLine) -> bool {
    line.cells.len() >= UNIQUE_LEN
        && [0, 8, 16].into_iter().all(|i| {
            match (
                u8::try_from(line.cells[i].ch),
                u8::try_from(line.cells[i + 1].ch),
            ) {
                (Ok(a), Ok(b)) => {
                    let bit = pair_bit(a, b);
                    PAIRS[bit / 64] >> (bit % 64) & 1 == 1
                }
                _ => false,
            }
        })
}

/// Bit set of all neighbouring characters in `TYPED`.
const PAIRS: [u64; 64] = {
    let typed = TYPED.as_bytes();
    let mut set = [0; 64];
    let mut i = 1;
    while i < typed.len() {
        let bit = pair_bit(typed[i - 1], typed[i]);
        set[bit / 64] |= 1 << (bit % 64);
        i += 1;
    }
    set
};

const fn pair_bit(a: u8, b: u8) -> usize {
    (a as usize * 31 + b as usize) % (64 * 64)
}

/// Row as ASCII, one byte per cell, so byte offsets are columns. `TYPED` is plain ASCII; anything
/// else becomes a byte that cannot match it.
fn row_text(line: &TermLine) -> String {
    let mut text: String = line
        .cells
        .iter()
        .map(|c| {
            if matches!(c.ch, ' '..='~') {
                c.ch
            } else {
                '\u{1}'
            }
        })
        .collect();
    text.truncate(text.trim_end_matches(' ').len());
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TerminalEngine, ViewportMode};

    const INIT: &[u8] = b"\x1b]9999;init;bash;/root;root;web;;remote\x07";

    fn texts(lines: &[TermLine]) -> Vec<String> {
        lines.iter().map(TermLine::to_plain_text).collect()
    }

    /// Native SSH engine that has just printed `prompt` and is about to receive the echo.
    fn connected(cols: usize, prompt: &str) -> TerminalEngine {
        let mut engine = TerminalEngine::new_with_remote(cols, 24, "web", true);
        engine.feed_bytes(b"Welcome to Ubuntu\r\n");
        engine.feed_bytes(prompt.as_bytes());
        engine
    }

    #[test]
    fn assumptions_about_the_typed_line_hold() {
        assert!(TYPED.starts_with(HEAD));
        for i in 0..=TYPED.len() - UNIQUE_LEN {
            let part = &TYPED[i..i + UNIQUE_LEN];
            assert_eq!(TYPED.matches(part).count(), 1, "{part}");
        }
    }

    #[test]
    fn echo_is_hidden_while_typed_and_afterwards_at_any_width() {
        // Every width breaks the line, and its head, at a different place.
        for cols in 36..=140 {
            let mut engine = connected(cols, "root@web:~# ");
            let echo = REQUEST.trim_end();

            // Half of it has arrived: prompt only, cursor resting behind it.
            let (first, second) = echo.split_at(echo.len() / 2);
            engine.feed_bytes(first.as_bytes());
            let (lines, (row, col, _)) = engine.classic_view();
            assert_eq!(
                texts(&lines),
                ["Welcome to Ubuntu", "root@web:~#"],
                "{cols}"
            );
            assert_eq!((row, col), (1, 13), "{cols}");

            // Complete, and the shell did not understand it: whatever follows is shown as usual.
            engine.feed_bytes(second.as_bytes());
            engine.feed_bytes("\r\nsh: 1: 语法错误\r\nroot@web:~# ".as_bytes());
            assert_eq!(engine.viewport_mode(), ViewportMode::Classic);
            let (lines, (row, col, _)) = engine.classic_view();
            assert_eq!(
                texts(&lines),
                [
                    "Welcome to Ubuntu",
                    "root@web:~#",
                    "sh: 1: 语法错误",
                    "root@web:~#"
                ],
                "{cols}"
            );
            assert_eq!((row, col), (3, 12), "{cols}");
        }
    }

    #[test]
    fn ssh_block_keeps_the_login_text_but_not_the_echo() {
        let mut engine = TerminalEngine::new(80, 24, "mbp");
        engine.feed_bytes(b"\x1b]9999;init;zsh;/Users/me;me;mbp;;local\x07");
        engine.feed_bytes(b"\x1b]9999;preexec;ssh root@web;/Users/me\x07");
        engine.feed_bytes(b"Last login: Mon\r\nroot@web:~# ");
        engine.expect_bootstrap_echo();
        engine.feed_bytes(REQUEST.trim_end().as_bytes());
        assert_eq!(
            engine.active_block().expect("running").plain_output(),
            "Last login: Mon\nroot@web:~#"
        );

        engine.feed_bytes(b"\r\n");
        engine.feed_bytes(INIT);
        let block = &engine.blocks()[0];
        assert!(!block.status.is_running());
        assert_eq!(block.plain_output(), "Last login: Mon\nroot@web:~#");
        assert_eq!(
            texts(&block.output_lines()),
            ["Last login: Mon", "root@web:~#"]
        );

        // The mirrored classic screen is just as clean, and later output is untouched.
        engine.feed_bytes(b"\x1b]9999;preexec;ls;/root\x07file.txt\r\n");
        engine.feed_bytes(b"\x1b]9999;precmd;0;/root;;root;web;remote\x07");
        assert_eq!(engine.blocks()[1].plain_output(), "file.txt");
        let classic = texts(&engine.classic_lines()).join("\n");
        assert!(!classic.contains("__MT_"), "{classic}");
        assert!(classic.contains("Last login: Mon") && classic.contains("file.txt"));
    }

    #[test]
    fn echo_typed_before_the_shell_was_ready_shows_up_twice_and_is_hidden_twice() {
        let mut engine = connected(80, "");
        engine.feed_bytes(REQUEST.trim_end().as_bytes());
        engine.feed_bytes(b"\r\nroot@web:~# ");
        engine.feed_bytes(REQUEST.trim_end().as_bytes());
        let lines = texts(&engine.classic_lines());
        assert_eq!(lines, ["Welcome to Ubuntu", "root@web:~#"]);
    }

    #[test]
    fn output_that_merely_looks_similar_is_left_alone() {
        let mut engine = connected(80, "root@web:~# ");
        engine.feed_bytes(b": __MT_HOOKED ; echo hi\r\nhi\r\n__MT_ORIGIN=remote\r\n");
        assert_eq!(
            texts(&engine.classic_lines()),
            [
                "Welcome to Ubuntu",
                "root@web:~# : __MT_HOOKED ; echo hi",
                "hi",
                "__MT_ORIGIN=remote",
                ""
            ]
        );
    }

    #[test]
    fn echo_cut_short_by_the_remote_does_not_swallow_what_follows() {
        // Some appliances only take so many characters per line.
        let mut engine = connected(80, "<H3C>");
        engine.feed_bytes(&TYPED.as_bytes()[..200]);
        engine.feed_bytes(b"\r\n % Too many parameters\r\n<H3C>");
        assert_eq!(
            texts(&engine.classic_lines()),
            [
                "Welcome to Ubuntu",
                "<H3C>",
                " % Too many parameters",
                "<H3C>"
            ]
        );
    }

    /// Compares with a shell that never had the line typed into it.
    #[test]
    fn resizing_before_during_or_after_the_echo_keeps_it_hidden() {
        let echo = REQUEST.trim_end();
        let after = "\r\nrouter# ls\r\nfile.txt\r\n";
        let widths = [
            (120, 52),
            (120, 90),
            (160, 45),
            (100, 36),
            (80, 140),
            (52, 120),
            (300, 60),
        ];
        for prompt in ["router# ", "deploy@app-server-01:/srv/current/config$ "] {
            for (from, to) in widths {
                // A prompt that no longer fits loses its last cell to the cursor pushed back there.
                let visible = |engine: &TerminalEngine| {
                    let mut lines = texts(&engine.classic_lines());
                    if prompt.len() > to {
                        lines[1].truncate(to - 1);
                    }
                    (lines, engine.classic_view().1)
                };
                let mut untouched = connected(from, prompt);
                untouched.resize(to, 24);
                untouched.feed_bytes(after.as_bytes());
                let expected = visible(&untouched);

                for cut in 0..=echo.len() {
                    let mut engine = connected(from, prompt);
                    let (first, second) = echo.split_at(cut);
                    engine.feed_bytes(first.as_bytes());
                    engine.resize(to, 24);
                    engine.feed_bytes(second.as_bytes());
                    engine.feed_bytes(after.as_bytes());
                    assert_eq!(
                        visible(&engine),
                        expected,
                        "{prompt}: {from} -> {to} columns after {cut} characters"
                    );
                }
            }
        }
    }
}
