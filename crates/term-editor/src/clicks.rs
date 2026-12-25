//! What clicking several times in a row selects: every click takes a little more of the line. It is
//! the same in an input as in what commands have printed.

use std::ops::Range;

/// Where the mouse is in a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointed {
    /// The gap between two characters that is next to it. A click puts the cursor there.
    pub gap: usize,
    /// The character it is on.
    pub on: usize,
}

/// How much of a line is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Word,
    /// All of its words.
    Text,
    /// And the spaces and tabs in front of them.
    Indented,
    /// And those behind them.
    Line,
}

impl Reach {
    pub fn of(clicks: usize, line: &str) -> Self {
        match clicks {
            0..=2 => Self::Word,
            3 => Self::Text,
            // No click is to leave everything as it was while there is more to be had.
            4 if line.starts_with(char::is_whitespace) => Self::Indented,
            _ => Self::Line,
        }
    }

    /// The part of `line` that is selected, if it is `word` that was clicked.
    pub fn range(self, line: &str, word: Range<usize>) -> Range<usize> {
        let start = line.len() - line.trim_start().len();
        let end = line.trim_end().len();
        match self {
            // Nothing but blanks
            _ if start >= end => 0..line.len(),
            Self::Word => word,
            Self::Text => start..end,
            Self::Indented => 0..end,
            Self::Line => 0..line.len(),
        }
    }
}

/// The run of characters of one kind that the one at `at` is in, or the last one if that is behind
/// the text.
pub fn run_at<K: PartialEq>(text: &str, at: usize, kind: impl Fn(char) -> K) -> Range<usize> {
    let mut run = 0..0;
    let mut last = None;
    for (i, ch) in text.char_indices() {
        let this = Some(kind(ch));
        if this != last {
            if i > at {
                break;
            }
            run.start = i;
            last = this;
        }
        run.end = i + ch.len_utf8();
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is selected after each click on the character that `mark` begins with.
    fn clicks(line: &str, mark: &str) -> Vec<String> {
        let at = line.find(mark).expect("in the line");
        let word = run_at(line, at, char::is_whitespace);
        (2..=7)
            .map(|clicks| Reach::of(clicks, line).range(line, word.clone()))
            .map(|range| line[range].to_string())
            .collect()
    }

    #[test]
    fn every_click_takes_a_little_more() {
        assert_eq!(
            clicks("      - /dev/net/tun  ", "net"),
            [
                "/dev/net/tun",
                "- /dev/net/tun",
                "      - /dev/net/tun",
                "      - /dev/net/tun  ",
                "      - /dev/net/tun  ",
                "      - /dev/net/tun  ",
            ]
        );
        assert_eq!(
            clicks("\tgo build\t", "go")[1..4],
            ["go build", "\tgo build", "\tgo build\t"]
        );
        // Without an indentation the blanks at the end are next.
        assert_eq!(clicks("a b  ", "a")[..4], ["a", "a b", "a b  ", "a b  "]);
        assert_eq!(clicks("  a b", "b")[..4], ["b", "a b", "  a b", "  a b"]);
        assert_eq!(clicks("a b", "b")[..4], ["b", "a b", "a b", "a b"]);
        assert_eq!(clicks("   ", " ")[..3], ["   ", "   ", "   "]);
    }

    #[test]
    fn a_run_is_found_from_every_place_in_it() {
        let run = |at| run_at("ab  你好 c", at, char::is_whitespace);
        assert_eq!([run(0), run(1), run(2), run(3)], [0..2, 0..2, 2..4, 2..4]);
        assert_eq!([run(4), run(7), run(10)], [4..10, 4..10, 10..11]);
        assert_eq!([run(11), run(12), run(99)], [11..12, 11..12, 11..12]);
        assert_eq!(run_at("", 0, char::is_whitespace), 0..0);
    }
}
