use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Command,
    Subcommand,
    Flag,
    StringLit,
    Variable,
    Operator,
    Comment,
    Path,
    Plain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxSpan {
    pub range: Range<usize>,
    pub kind: TokenKind,
}

/// Highlight a shell command string into non-overlapping, contiguous spans
/// covering the entire byte range `0..input.len()`. `escape` takes the meaning from the character
/// behind it, and tells the shells apart: with another one than `\` they have that between folders.
pub fn highlight_shell(input: &str, escape: char) -> Vec<SyntaxSpan> {
    let slashes: &[char] = if escape == '\\' { &['/'] } else { &['/', '\\'] };
    let is_powershell = escape == '`';
    let is_escape = |byte: u8| char::from(byte) == escape;
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0;
    let mut expect_command = true;
    let mut command_word_seen = false;
    let mut subcommand_checked = false;

    while i < len {
        let b = bytes[i];

        // Whitespace
        if b.is_ascii_whitespace() {
            let start = i;
            while i < len && bytes[i].is_ascii_whitespace() {
                if bytes[i] == b'\n' {
                    expect_command = true;
                    command_word_seen = false;
                    subcommand_checked = false;
                }
                i += 1;
            }
            spans.push(SyntaxSpan {
                range: start..i,
                kind: TokenKind::Plain,
            });
            continue;
        }

        // Comment
        if b == b'#' {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            spans.push(SyntaxSpan {
                range: start..i,
                kind: TokenKind::Comment,
            });
            continue;
        }

        // Operators: |, ||, &, &&, ;, >, >>, <, 2>&1
        if matches!(b, b'|' | b'&' | b';' | b'>' | b'<') {
            let start = i;
            i += 1;
            if i < len
                && ((b == b'|' && bytes[i] == b'|')
                    || (b == b'&' && bytes[i] == b'&')
                    || (b == b'>' && bytes[i] == b'>')
                    || (b == b'>' && bytes[i] == b'&')
                    || (b == b'<' && bytes[i] == b'<'))
            {
                i += 1;
            }
            spans.push(SyntaxSpan {
                range: start..i,
                kind: TokenKind::Operator,
            });
            if matches!(b, b'|' | b'&' | b';') {
                expect_command = true;
                command_word_seen = false;
                subcommand_checked = false;
            }
            continue;
        }

        // Single-quoted string
        if b == b'\'' {
            let start = i;
            i += 1;
            while i < len && bytes[i] != b'\'' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            spans.push(SyntaxSpan {
                range: start..i,
                kind: TokenKind::StringLit,
            });
            expect_command = false;
            continue;
        }

        // Double-quoted string
        if b == b'"' {
            let start = i;
            i += 1;
            while i < len {
                if is_escape(bytes[i]) && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            spans.push(SyntaxSpan {
                range: start..i,
                kind: TokenKind::StringLit,
            });
            expect_command = false;
            continue;
        }

        // Variable expansion: $VAR, ${VAR}, $(...), $?
        if b == b'$' {
            let start = i;
            i += 1;
            if i < len && bytes[i] == b'{' {
                i += 1;
                while i < len && bytes[i] != b'}' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
            } else if i < len && bytes[i] == b'(' {
                let mut depth = 1usize;
                i += 1;
                while i < len && depth > 0 {
                    if bytes[i] == b'(' {
                        depth += 1;
                    } else if bytes[i] == b')' {
                        depth -= 1;
                    }
                    i += 1;
                }
            } else {
                while i < len
                    && (bytes[i].is_ascii_alphanumeric()
                        || matches!(bytes[i], b'_' | b'?' | b'$' | b'!' | b'@')
                        // `$env:PATH`
                        || (is_powershell && bytes[i] == b':'))
                {
                    i += 1;
                }
            }
            spans.push(SyntaxSpan {
                range: start..i,
                kind: TokenKind::Variable,
            });
            expect_command = false;
            continue;
        }

        // General word token
        let start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && !matches!(
                bytes[i],
                b'|' | b'&' | b';' | b'>' | b'<' | b'\'' | b'"' | b'$'
            )
        {
            if is_escape(bytes[i]) && i + 1 < len {
                i += 2;
                continue;
            }
            i += 1;
        }
        let word = &input[start..i];

        // Leading ENV=val assignment keeps `expect_command = true`.
        if expect_command && word.contains('=') && !word.starts_with('=') && !word.starts_with('-')
        {
            spans.push(SyntaxSpan {
                range: start..i,
                kind: TokenKind::Variable,
            });
            continue;
        }

        let kind = if expect_command {
            expect_command = false;
            command_word_seen = true;
            TokenKind::Command
        } else if word.starts_with('-') {
            TokenKind::Flag
        } else if word.contains(slashes) {
            TokenKind::Path
        } else if command_word_seen && !subcommand_checked {
            subcommand_checked = true;
            TokenKind::Subcommand
        } else {
            TokenKind::Plain
        };

        spans.push(SyntaxSpan {
            range: start..i,
            kind,
        });
    }

    spans
}
