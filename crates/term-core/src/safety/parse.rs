//! Takes a command line apart the way a shell does.
//!
//! The result only has to be right about what it claims to understand. Whatever goes beyond that
//! sets [`Script::unclear`], and such a line is never taken for a read-only one.

/// Nesting beyond this is not looked into. It also keeps odd input from exhausting the stack.
const MAX_DEPTH: usize = 24;

#[derive(Clone, Debug, Default)]
pub(super) struct Word {
    /// What is left once quotes and backslashes are gone.
    pub text: String,
    /// The shell puts something else in here, so what the command gets to see is not known:
    /// `$x`, `$(date)`, `{a,b}`.
    pub dynamic: bool,
    /// Has an unquoted `*`, `?` or `[` in it, so it can turn into any number of words.
    pub glob: bool,
    /// Starts with one, so the words it turns into can look like options.
    pub leading_glob: bool,
    quoted: bool,
    /// Where the `=` is, if this can be an assignment.
    assigns_at: Option<usize>,
    open_braces: usize,
    stray_brace: bool,
}

impl Word {
    /// Written plainly, the way a keyword has to be.
    fn is_bare(&self) -> bool {
        !self.quoted && !self.dynamic
    }

    fn push(&mut self, c: char, next: Option<char>) {
        match c {
            '=' if self.assigns_at.is_none() && self.is_bare() && is_name(&self.text) => {
                self.assigns_at = Some(self.text.len());
            }
            '*' | '?' | '[' => {
                self.glob = true;
                self.leading_glob |= self.text.is_empty();
            }
            '{' => self.open_braces += 1,
            '}' if self.open_braces == 0 => self.stray_brace = true,
            '}' => self.open_braces -= 1,
            // `{a,b}` and `{1..9}` become several words, `{}` and `{print}` stay as they are.
            ',' if self.open_braces > 0 => self.dynamic = true,
            '.' if self.open_braces > 0 && next == Some('.') => self.dynamic = true,
            _ => {}
        }
        self.text.push(c);
    }
}

#[derive(Clone, Debug)]
pub(super) struct Output {
    pub file: Word,
    /// Written after what is already in the file: `>>`.
    pub append: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Command {
    /// `NAME=value` in front of the command.
    pub env: Vec<(String, Word)>,
    pub words: Vec<Word>,
    /// The files that redirects write to.
    pub outputs: Vec<Output>,
    /// What stands inside its `$( … )`, backticks and `<( … )`.
    pub inner: Vec<Script>,
    /// The same number for all commands of one `a | b | c`.
    pub pipeline: usize,
}

impl Command {
    fn is_blank(&self) -> bool {
        self.env.is_empty()
            && self.words.is_empty()
            && self.outputs.is_empty()
            && self.inner.is_empty()
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Script {
    /// In the order they are written. Those in a group `( … )` are listed like any other.
    pub commands: Vec<Command>,
    /// The texts of its here-documents.
    pub bodies: Vec<String>,
    /// What stands behind a `#`.
    pub comments: Vec<String>,
    /// There is something in here that this parser does not follow.
    pub unclear: bool,
}

pub(super) fn parse(line: &str) -> Script {
    let mut script = Parser::new(line, 0).script(None);
    // Shells do not agree on what counts as a space, and some leave out what they cannot print.
    script.unclear |= line
        .chars()
        .any(|c| (c.is_whitespace() || c.is_control()) && !matches!(c, ' ' | '\t' | '\n'));
    script
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Where the next finished word belongs.
#[derive(Clone, Copy, Default, PartialEq)]
enum Place {
    #[default]
    Argument,
    Output {
        append: bool,
    },
    Input,
    /// Ends a here-document. With `true` its lines may be indented by tabs.
    Delimiter(bool),
}

#[derive(Default)]
struct Builder {
    script: Script,
    command: Command,
    word: Option<Word>,
    place: Place,
    /// Here-documents that start on the next line.
    waiting: Vec<(String, bool)>,
}

impl Builder {
    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_default()
    }

    fn redirect(&mut self, place: Place) {
        self.script.unclear |= self.place != Place::Argument;
        self.place = place;
    }

    fn end_word(&mut self) {
        let Some(word) = self.word.take() else {
            return;
        };
        // Between commands these are keywords. Anywhere else PowerShell runs what they enclose.
        let keyword = matches!(word.text.as_str(), "{" | "}") && self.command.words.is_empty();
        self.script.unclear |= (word.open_braces > 0 || word.stray_brace) && !keyword;
        match std::mem::take(&mut self.place) {
            Place::Output { append } => self.command.outputs.push(Output { file: word, append }),
            Place::Input => {}
            Place::Delimiter(indented) => self.waiting.push((word.text, indented)),
            Place::Argument => match word.assigns_at {
                Some(at) if self.command.words.is_empty() => {
                    let mut value = word;
                    let name = value.text[..at].to_string();
                    value.text.drain(..=at);
                    self.command.env.push((name, value));
                }
                _ => self.command.words.push(word),
            },
        }
    }

    /// Ends the word in front of a redirect. In `2>` it is the number of what gets redirected.
    fn end_word_before_redirect(&mut self) {
        let is_number = self
            .word
            .as_ref()
            .is_some_and(|w| w.is_bare() && w.text.bytes().all(|b| b.is_ascii_digit()));
        if is_number && self.place == Place::Argument {
            self.word = None;
        } else {
            self.end_word();
        }
    }

    fn end_command(&mut self, next_pipeline: usize) {
        self.end_word();
        self.script.unclear |= std::mem::take(&mut self.place) != Place::Argument;
        let mut command = std::mem::take(&mut self.command);
        self.command.pipeline = next_pipeline;
        // Keywords are not commands, but there can be one right behind them.
        while let Some(first) = command.words.first().filter(|w| w.is_bare()) {
            match first.text.as_str() {
                "{" | "}" | "!" | "time" => {}
                "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "coproc" | "fi"
                | "done" | "esac" => self.script.unclear = true,
                _ => break,
            }
            command.words.remove(0);
        }
        if !command.is_blank() {
            self.script.commands.push(command);
        }
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
    pipelines: usize,
}

impl Parser {
    fn new(text: &str, depth: usize) -> Self {
        Self {
            chars: text.chars().collect(),
            pos: 0,
            depth,
            pipelines: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn eat(&mut self, wanted: char) -> bool {
        let found = self.peek() == Some(wanted);
        self.pos += usize::from(found);
        found
    }

    fn next_pipeline(&mut self) -> usize {
        self.pipelines += 1;
        self.pipelines
    }

    /// Reads up to the end, or up to the parenthesis that closes what the caller has opened.
    fn script(&mut self, closing: Option<char>) -> Script {
        let mut b = Builder::default();
        b.command.pipeline = self.next_pipeline();
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.pos = self.chars.len();
        }
        let mut closed = false;
        while let Some(c) = self.bump() {
            match c {
                ' ' | '\t' => b.end_word(),
                '\n' => {
                    // A line that ends in `|` goes on in the next one.
                    let next = if b.word.is_none() && b.command.is_blank() {
                        b.command.pipeline
                    } else {
                        self.next_pipeline()
                    };
                    b.end_command(next);
                    self.here_documents(&mut b);
                }
                ';' => {
                    // `;;` and `;&` only exist inside `case`.
                    b.script.unclear |= self.eat(';') | self.eat('&');
                    let next = self.next_pipeline();
                    b.end_command(next);
                }
                '&' if self.peek() == Some('>') => {
                    self.bump();
                    let append = self.eat('>');
                    b.end_word();
                    b.redirect(Place::Output { append });
                }
                '&' => {
                    self.eat('&');
                    let next = self.next_pipeline();
                    b.end_command(next);
                }
                '|' if self.eat('|') => {
                    let next = self.next_pipeline();
                    b.end_command(next);
                }
                '|' => {
                    self.eat('&');
                    let same = b.command.pipeline;
                    b.end_command(same);
                }
                '>' => self.output_redirect(&mut b),
                '<' => self.input_redirect(&mut b),
                '(' => {
                    // On its own this is a group. Behind a word it belongs to a function, an array
                    // or a pattern.
                    if b.word.is_some() || !b.command.is_blank() {
                        b.script.unclear = true;
                        let next = self.next_pipeline();
                        b.end_command(next);
                    }
                    let group = self.script(Some(')'));
                    b.script.unclear |= group.unclear;
                    b.script.commands.extend(group.commands);
                    b.script.bodies.extend(group.bodies);
                    b.script.comments.extend(group.comments);
                }
                ')' if closing == Some(')') => {
                    closed = true;
                    break;
                }
                ')' => {
                    b.script.unclear = true;
                    let next = self.next_pipeline();
                    b.end_command(next);
                }
                '\'' => self.single_quoted(&mut b),
                '"' => self.double_quoted(&mut b),
                '$' => self.dollar(&mut b, false),
                '`' => self.backticks(&mut b),
                '\\' => match self.bump() {
                    Some('\n') => {}
                    escaped => {
                        let word = b.word();
                        word.quoted = true;
                        word.text.push(escaped.unwrap_or('\\'));
                    }
                },
                '#' if b.word.is_none() => {
                    // A comment, though zsh does not know any at its prompt. Going on behind it
                    // keeps a quote in there from hiding the lines that follow.
                    b.script.unclear = true;
                    let rest = &self.chars[self.pos..];
                    let len = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
                    b.script.comments.push(rest[..len].iter().collect());
                    self.pos += len;
                }
                c => {
                    let next = self.peek();
                    b.word().push(c, next);
                }
            }
        }
        let next = self.next_pipeline();
        b.end_command(next);
        b.script.unclear |=
            closed != closing.is_some() || !b.waiting.is_empty() || self.depth > MAX_DEPTH;
        self.depth -= 1;
        b.script
    }

    fn output_redirect(&mut self, b: &mut Builder) {
        b.end_word_before_redirect();
        if self.eat('(') {
            return self.substitution(b);
        }
        let append = self.eat('>');
        if !append {
            self.eat('|');
        }
        if !(self.eat('&') && self.descriptor()) {
            b.redirect(Place::Output { append });
        }
    }

    fn input_redirect(&mut self, b: &mut Builder) {
        b.end_word_before_redirect();
        if self.eat('(') {
            self.substitution(b);
        } else if self.eat('<') {
            if self.eat('<') {
                b.redirect(Place::Input);
            } else {
                b.script.unclear = true;
                let indented = self.eat('-');
                b.redirect(Place::Delimiter(indented));
            }
        } else if self.eat('>') {
            // Opens the file for writing as well, and creates it.
            b.redirect(Place::Output { append: true });
        } else if !(self.eat('&') && self.descriptor()) {
            b.redirect(Place::Input);
        }
    }

    /// Reads the `1` of `>&1` or the `-` of `>&-`. In `>&log` there is a file name instead.
    fn descriptor(&mut self) -> bool {
        let rest = &self.chars[self.pos..];
        // zsh takes anything longer, like `-1` or `2-`, for the name of a file.
        let len = if rest.first() == Some(&'-') {
            1
        } else {
            rest.iter().take_while(|c| c.is_ascii_digit()).count()
        };
        let ends = rest
            .get(len)
            .is_none_or(|c| matches!(c, ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' | ')'));
        let found = len > 0 && ends;
        self.pos += if found { len } else { 0 };
        found
    }

    /// Skips the lines of the here-documents that were announced on the line before.
    fn here_documents(&mut self, b: &mut Builder) {
        for (delimiter, indented) in std::mem::take(&mut b.waiting) {
            let mut body = String::new();
            let mut ended = false;
            while self.pos < self.chars.len() && !ended {
                let rest = &self.chars[self.pos..];
                let len = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
                let line: String = rest[..len].iter().collect();
                self.pos = (self.pos + len + 1).min(self.chars.len());
                let compared = if indented {
                    line.trim_start_matches('\t')
                } else {
                    &line
                };
                ended = compared == delimiter;
                if !ended {
                    body.push_str(&line);
                    body.push('\n');
                }
            }
            b.script.bodies.push(body);
        }
    }

    /// Reads `$( … )` and its kin from behind the opening parenthesis.
    fn substitution(&mut self, b: &mut Builder) {
        let inner = self.script(Some(')'));
        b.script.unclear |= inner.unclear;
        b.command.inner.push(inner);
        let word = b.word();
        word.dynamic = true;
        word.text.push_str("$()");
    }

    fn backticks(&mut self, b: &mut Builder) {
        let mut text = String::new();
        loop {
            match self.bump() {
                Some('`') => break,
                Some('\\') => {
                    // How many of them it takes depends on whether there are quotes around this.
                    b.script.unclear = true;
                    match self.bump() {
                        Some(c @ ('`' | '\\' | '$')) => text.push(c),
                        Some(c) => text.extend(['\\', c]),
                        None => {}
                    }
                }
                Some(c) => text.push(c),
                None => {
                    b.script.unclear = true;
                    break;
                }
            }
        }
        let inner = Parser::new(&text, self.depth).script(None);
        b.script.unclear |= inner.unclear;
        b.command.inner.push(inner);
        let word = b.word();
        word.dynamic = true;
        word.text.push_str("$()");
    }

    fn single_quoted(&mut self, b: &mut Builder) {
        b.word().quoted = true;
        let mut before = ' ';
        loop {
            match self.bump() {
                Some('\'') => {
                    // The text goes on behind this quote if the shell is fish.
                    b.script.unclear |= before == '\\';
                    return;
                }
                Some(c) => {
                    b.word().text.push(c);
                    before = c;
                }
                None => {
                    b.script.unclear = true;
                    return;
                }
            }
        }
    }

    fn double_quoted(&mut self, b: &mut Builder) {
        b.word().quoted = true;
        loop {
            match self.bump() {
                Some('"') => return,
                Some('$') => self.dollar(b, true),
                Some('`') => self.backticks(b),
                Some('\\') => match self.bump() {
                    Some(c @ ('$' | '`' | '"' | '\\')) => b.word().text.push(c),
                    Some('\n') => {}
                    Some(c) => b.word().text.extend(['\\', c]),
                    None => {}
                },
                Some(c) => b.word().text.push(c),
                None => {
                    b.script.unclear = true;
                    return;
                }
            }
        }
    }

    /// Reads what a `$` stands for, from behind it.
    fn dollar(&mut self, b: &mut Builder, in_quotes: bool) {
        match self.peek() {
            Some('(') => {
                self.bump();
                self.substitution(b);
            }
            Some('{') => {
                self.bump();
                self.parameter(b);
            }
            Some('\'') if !in_quotes => {
                self.bump();
                // To dash this is a `$` and a string that ends at the next quote.
                b.script.unclear = true;
                self.escaped_string(b);
            }
            Some('"') if !in_quotes => {
                self.bump();
                b.word().dynamic = true;
                self.double_quoted(b);
            }
            Some(c) if c.is_ascii_alphanumeric() || "_@*#?-$!".contains(c) => {
                let word = b.word();
                word.dynamic = true;
                word.text.extend(['$', c]);
                self.bump();
                if c.is_ascii_alphabetic() || c == '_' {
                    while let Some(c) = self.peek() {
                        if !c.is_ascii_alphanumeric() && c != '_' {
                            break;
                        }
                        b.word().text.push(c);
                        self.bump();
                    }
                }
            }
            next => {
                let word = b.word();
                // `$=x` and the like mean something to zsh.
                word.dynamic |= next.is_some_and(|c| "=~^+".contains(c));
                word.text.push('$');
            }
        }
    }

    /// Reads `${ … }` from behind the brace.
    fn parameter(&mut self, b: &mut Builder) {
        let word = b.word();
        word.dynamic = true;
        word.text.push_str("${");
        loop {
            match self.bump() {
                Some('}') => {
                    b.word().text.push('}');
                    return;
                }
                Some('$') => self.dollar(b, true),
                Some('`') => self.backticks(b),
                Some(c) => {
                    // `${ cmd; }` runs something in ksh, `${(e)…}` does in zsh and `${x:=…}` sets
                    // x. What quotes and backslashes mean in here depends on the shell.
                    b.script.unclear |= c.is_whitespace() || "=(){|&;<>'\"\\".contains(c);
                    b.word().text.push(c);
                }
                None => {
                    b.script.unclear = true;
                    return;
                }
            }
        }
    }

    /// Reads `$'…'` from behind the quote. The text is only good for telling a user what it is.
    fn escaped_string(&mut self, b: &mut Builder) {
        let word = b.word();
        word.dynamic = true;
        word.quoted = true;
        loop {
            match self.bump() {
                Some('\'') => return,
                Some('\\') => {
                    let c = self.bump().unwrap_or('\\');
                    b.word().text.push(c);
                }
                Some(c) => b.word().text.push(c),
                None => {
                    b.script.unclear = true;
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words of every command, with `…` behind those that the shell still changes.
    fn commands(line: &str) -> Vec<Vec<String>> {
        let show = |w: &Word| format!("{}{}", w.text, if w.dynamic { "…" } else { "" });
        parse(line)
            .commands
            .iter()
            .map(|c| c.words.iter().map(show).collect())
            .collect()
    }

    #[test]
    fn splits_at_every_operator() {
        for op in [";", "&", "&&", "||", "|", "|&", "\n", " & ", "\n\n"] {
            let line = format!("ls -l{op}rm x");
            assert_eq!(
                commands(&line),
                [vec!["ls", "-l"], vec!["rm", "x"]],
                "{line:?}"
            );
            assert!(!parse(&line).unclear, "{line:?}");
        }
        for line in ["a | b; c", "a |\nb\nc", "a |& b & c"] {
            let commands = parse(line).commands;
            assert_eq!(commands[0].pipeline, commands[1].pipeline, "{line:?}");
            assert_ne!(commands[1].pipeline, commands[2].pipeline, "{line:?}");
        }
    }

    #[test]
    fn quotes_keep_operators_inside_a_word() {
        assert_eq!(
            commands(r#"awk '{print $1 > "f"}' "a;b" c\ d ''"#),
            [vec!["awk", r#"{print $1 > "f"}"#, "a;b", "c d", ""]]
        );
        assert_eq!(commands("'r'm \"-r\"f"), [vec!["rm", "-rf"]]);
        assert_eq!(commands("ls \\\n-l"), [vec!["ls", "-l"]]);
        assert_eq!(commands(r#"echo "\$x \a""#), [vec!["echo", r"$x \a"]]);
    }

    #[test]
    fn finds_the_commands_inside_other_commands() {
        for line in [
            "echo $(rm x)",
            "echo \"$(rm x)\"",
            "echo `rm x`",
            "cat <(rm x)",
            "ls > >(rm x)",
            "echo ${a:-$(rm x)}",
            "echo \"${a:-`rm x`}\"",
        ] {
            let script = parse(line);
            let inner = &script.commands[0].inner[0].commands[0];
            assert_eq!(inner.words[0].text, "rm", "{line:?}");
        }
        for line in ["(rm x)", "{ rm x; }", "! rm x", "ls && (cd / && rm x)"] {
            assert!(
                commands(line).contains(&vec!["rm".into(), "x".into()]),
                "{line:?}"
            );
            assert!(!parse(line).unclear, "{line:?}");
        }
        for line in [
            "if true; then rm x; fi",
            "for f in a b; do rm x; done",
            "f() { rm x; }; f",
        ] {
            assert!(
                commands(line).contains(&vec!["rm".into(), "x".into()]),
                "{line:?}"
            );
            assert!(parse(line).unclear, "{line:?}");
        }
    }

    #[test]
    fn tells_files_from_descriptors() {
        let outputs = |line: &str| -> Vec<(String, bool)> {
            let script = parse(line);
            script
                .commands
                .iter()
                .flat_map(|c| &c.outputs)
                .map(|o| (o.file.text.clone(), o.append))
                .collect()
        };
        let file = |name: &str, append| vec![(name.to_string(), append)];
        for line in ["ls >f", "ls 2>f", "ls >| f", "ls &>f", "ls >&f", ">f ls"] {
            assert_eq!(outputs(line), file("f", false), "{line:?}");
        }
        assert_eq!(outputs("ls 2>&-1"), file("-1", false));
        assert_eq!(outputs("ls >&2-"), file("2-", false));
        for line in ["ls >>f", "ls 2>> f", "ls &>>f", "ls <>f"] {
            assert_eq!(outputs(line), file("f", true), "{line:?}");
        }
        for line in [
            "ls 2>&1",
            "ls >&2 -l",
            "ls >&-",
            "ls <f",
            "ls <<<f",
            "ls 0<&1",
        ] {
            assert!(outputs(line).is_empty(), "{line:?}");
            assert!(!parse(line).unclear, "{line:?}");
        }
        // Only a plain number belongs to the redirect.
        assert_eq!(commands("echo a2>f '2'>f"), [vec!["echo", "a2", "2"]]);
    }

    #[test]
    fn knows_what_the_shell_will_still_change() {
        assert_eq!(
            commands("a $x ${y} $1 $'-o' {b,c} {1..3} {} {print} '$x' $"),
            [vec![
                "a",
                "$x…",
                "${y}…",
                "$1…",
                "-o…",
                "{b,c}…",
                "{1..3}…",
                "{}",
                "{print}",
                "$x",
                "$"
            ]]
        );
        let words = &parse("ls *.log a* '*' \\?").commands[0].words;
        let globs: Vec<_> = words.iter().map(|w| (w.glob, w.leading_glob)).collect();
        assert_eq!(
            globs,
            [
                (false, false),
                (true, true),
                (true, false),
                (false, false),
                (false, false)
            ]
        );
    }

    #[test]
    fn assignments_are_not_commands() {
        let script = parse("A=1 B='x y' cmd C=3");
        let command = &script.commands[0];
        let env: Vec<_> = command
            .env
            .iter()
            .map(|(name, value)| (name.as_str(), value.text.as_str()))
            .collect();
        assert_eq!(env, [("A", "1"), ("B", "x y")]);
        assert_eq!(commands("A=1 cmd C=3"), [vec!["cmd", "C=3"]]);
        // The shell does not take these for assignments.
        assert_eq!(commands("'A'=1 x"), [vec!["A=1", "x"]]);
        assert_eq!(commands("1A=1 x"), [vec!["1A=1", "x"]]);
    }

    #[test]
    fn here_documents_are_text() {
        let script = parse("cat > f <<EOF; ls\nit's $(x)\nEOF\nrm y");
        assert!(script.unclear);
        assert_eq!(script.bodies, ["it's $(x)\n"]);
        let names: Vec<_> = script
            .commands
            .iter()
            .map(|c| c.words[0].text.as_str())
            .collect();
        assert_eq!(names, ["cat", "ls", "rm"]);
        assert_eq!(parse("cat <<-E\n\ta\n\tE\nls").bodies, ["\ta\n"]);
    }

    #[test]
    fn admits_what_it_does_not_follow() {
        for line in [
            "echo 'a",
            "echo \"a",
            "echo `a",
            "echo $(a",
            "echo ${a",
            "a)",
            "f() { ls; }",
            "a=(1 2)",
            "ls *(e:x:)",
            "case x in x) ls;; esac",
            "echo ${PATH:=/tmp}",
            "echo >",
            "echo > > f",
            "cat <<EOF",
            "echo 'a\\'",
            "sort { rm x }",
            "sort {rm x}",
        ] {
            assert!(parse(line).unclear, "{line:?}");
        }
        let deep = format!("{}rm x{}", "$(".repeat(5000), ")".repeat(5000));
        assert!(parse(&deep).unclear);
    }

    #[test]
    fn takes_any_input() {
        let pieces: Vec<char> = " \t\n;&|<>()'\"$`\\{}=*?[]#!~-0a,.é中".chars().collect();
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..60_000 {
            let mut line = String::new();
            for _ in 0..(seed % 24) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                line.push(pieces[(seed >> 8) as usize % pieces.len()]);
            }
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            parse(&line);
        }
    }
}
