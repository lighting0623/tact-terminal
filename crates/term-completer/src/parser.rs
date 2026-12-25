use std::ops::Range;

use crate::dialect::Dialect;

/// Parsed shell command context at the cursor position for completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContext {
    /// Active command name (e.g., "git"), or `None` if completing the command itself.
    pub command: Option<String>,
    /// Resolved tokens between command name and the current token being typed.
    pub args_before: Vec<String>,
    /// The token currently under/immediately before the cursor (may be empty after a space).
    pub current_token: String,
    /// Byte range in the original input string that should be replaced on completion accept.
    pub replace_range: Range<usize>,
    /// True when the user is typing the first command token in a pipeline/clause.
    pub is_command_position: bool,
}

#[derive(Clone, Debug)]
struct RawToken {
    text: String,
    range: Range<usize>,
}

const WRAPPER_COMMANDS: &[&str] = &["sudo", "time", "env", "command", "nohup", "exec"];

/// Extract the completion context for `input` at byte index `cursor`.
pub fn parse_completion_context(input: &str, cursor: usize, dialect: Dialect) -> CommandContext {
    let cursor = cursor.min(input.len());
    let prefix = &input[..cursor];

    // Find start of the active clause (after last unquoted |, &&, ||, ;, \n).
    let clause_start = find_active_clause_start(prefix, dialect);
    let clause = &prefix[clause_start..];
    let tokens = tokenize_clause(clause, clause_start, dialect);

    // The word being typed is the one that reaches the cursor. (An escaped or quoted space belongs
    // to the word, so looking at the last character would not do.)
    let (mut prior_tokens, current_token, replace_range) = {
        let mut all = tokens;
        match all.pop_if(|last| last.range.end == cursor) {
            Some(last) => (all, last.text, last.range),
            None => (all, String::new(), cursor..cursor),
        }
    };

    // Strip leading ENV=val assignments and transparent wrappers (sudo, env, etc.).
    let mut skip = 0;
    while skip < prior_tokens.len() {
        let t = &prior_tokens[skip].text;
        let is_env_assign = t.contains('=') && !t.starts_with('=') && !t.starts_with('-');
        if is_env_assign || WRAPPER_COMMANDS.contains(&t.as_str()) {
            skip += 1;
        } else {
            break;
        }
    }
    if skip > 0 {
        prior_tokens.drain(..skip);
    }

    if prior_tokens.is_empty() {
        CommandContext {
            command: None,
            args_before: Vec::new(),
            current_token,
            replace_range,
            is_command_position: true,
        }
    } else {
        let cmd = prior_tokens.remove(0).text;
        let args_before = prior_tokens.into_iter().map(|t| t.text).collect();
        CommandContext {
            command: Some(cmd),
            args_before,
            current_token,
            replace_range,
            is_command_position: false,
        }
    }
}

/// The command that a new word belongs to right behind `line`, `None` inside of a word or of quotes. What
/// follows one of `=:<>(` counts as new, since a shell looks for `~` there too: `DIR=~/a`, `host:~/a`.
pub fn clause_of_new_word(line: &str, dialect: Dialect) -> Option<&str> {
    let clause = &line[find_active_clause_start(line, dialect)..];
    let word = tokenize_clause(clause, 0, dialect)
        .pop()
        .filter(|word| word.range.end == clause.len())
        .map_or("", |word| &clause[word.range]);
    let is_new = word.is_empty()
        || (word.ends_with(['=', ':', '<', '>', '('])
            && !word.contains(['"', '\'', dialect.escape_sign()]));
    is_new.then_some(clause)
}

fn find_active_clause_start(prefix: &str, dialect: Dialect) -> usize {
    let sign = dialect.escape_sign() as u8;
    let bytes = prefix.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;
    let mut last_sep = 0;

    for (i, &b) in bytes.iter().enumerate() {
        if escape {
            escape = false;
            continue;
        }
        if b == sign && !in_single {
            escape = true;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && matches!(b, b'|' | b';' | b'&' | b'\n') {
            last_sep = i + 1;
        }
    }
    last_sep
}

fn tokenize_clause(clause: &str, base_offset: usize, dialect: Dialect) -> Vec<RawToken> {
    let sign = dialect.escape_sign() as u8;
    let mut tokens = Vec::new();
    let bytes = clause.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        let mut text = String::new();
        let mut in_single = false;
        let mut in_double = false;

        while i < len {
            let b = bytes[i];
            if !in_single && !in_double && b.is_ascii_whitespace() {
                break;
            }
            // Inside of quotes, PowerShell takes one of them for a part of the text if it stands there twice.
            let is_doubled = dialect == Dialect::PowerShell
                && ((b == b'\'' && in_single) || (b == b'"' && in_double))
                && bytes.get(i + 1) == Some(&b);
            if (b == sign && !in_single && i + 1 < len) || is_doubled {
                let ch = clause[i + 1..].chars().next().unwrap();
                text.push(ch);
                i += 1 + ch.len_utf8();
                continue;
            }
            if b == b'\'' && !in_double {
                in_single = !in_single;
                i += 1;
                continue;
            }
            if b == b'"' && !in_single {
                in_double = !in_double;
                i += 1;
                continue;
            }
            let ch = clause[i..].chars().next().unwrap();
            text.push(ch);
            i += ch.len_utf8();
        }

        tokens.push(RawToken {
            text,
            range: (base_offset + start)..(base_offset + i),
        });
    }

    tokens
}
