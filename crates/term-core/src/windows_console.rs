//! The console of Windows as a terminal gets to know it, up to version 1.21 of Windows Terminal.
//!
//! It does not pass on what a program prints. It has a screen of its own and tells, frame by frame,
//! what has changed there; the title comes last. This is how `XtermEngine` and `VtEngine` of
//! microsoft/terminal do that in version 1.6.

use crate::engine::TerminalEngine;

const COLS: i32 = 40;
const ROWS: i32 = 12;

#[derive(Clone)]
struct Row {
    cells: Vec<char>,
    /// Its text did not fit, and goes on in the next row.
    goes_on: bool,
}

impl Row {
    fn blank(cols: i32) -> Self {
        Self {
            cells: vec![' '; cols as usize],
            goes_on: false,
        }
    }

    fn text(&self) -> String {
        let text: String = self.cells.iter().collect();
        text.trim_end().to_string()
    }
}

struct Console {
    cols: i32,
    screen: Vec<Row>,
    /// The first and the last column that has changed in each row.
    changed: Vec<Option<(i32, i32)>>,
    /// Whether everything between two changes is sent as well, which is what Windows 10 does.
    sends_what_is_between: bool,
    cursor: (i32, i32),
    scrolled: i32,
    title: Option<String>,
    messages: usize,
    /// Where the terminal has its cursor, as far as the console knows.
    last: (i32, i32),
    is_new_bottom_line: bool,
    engine: TerminalEngine,
    /// The user has cleared the window, which the console does not get to know.
    is_cleared: bool,
}

impl Console {
    fn new(sends_what_is_between: bool) -> Self {
        let mut engine = TerminalEngine::new(COLS as usize, ROWS as usize, "PC");
        engine.set_in_windows_console();
        let mut console = Self {
            cols: COLS,
            screen: vec![Row::blank(COLS); ROWS as usize],
            changed: vec![None; ROWS as usize],
            sends_what_is_between,
            cursor: (0, 0),
            scrolled: 0,
            title: None,
            messages: 0,
            last: (0, 0),
            is_new_bottom_line: false,
            engine,
            is_cleared: false,
        };
        console.tell("init;pwsh;C:\\;me;PC;;local");
        console.print("PS C:\\> ");
        console.frame();
        console
    }

    /// What our hook does: it waits until the title is out, which takes one frame.
    fn tell(&mut self, message: &str) {
        self.messages += 1;
        self.title = Some(format!("__TACT_OSC__;{};{message}", self.messages));
        self.frame();
        assert!(self.engine.take_title_read());
    }

    fn change(&mut self, row: i32, from: i32, to: i32) {
        let changed = &mut self.changed[row as usize];
        let (first, last) = changed.unwrap_or((from, to));
        *changed = Some((first.min(from), last.max(to)));
    }

    fn change_all(&mut self) {
        (0..ROWS).for_each(|row| self.change(row, 0, self.cols - 1));
    }

    fn print(&mut self, text: &str) {
        for ch in text.chars() {
            if self.cursor.0 == self.cols {
                self.screen[self.cursor.1 as usize].goes_on = true;
                self.line_feed();
            }
            let (col, row) = self.cursor;
            match ch {
                '\r' => self.cursor.0 = 0,
                '\n' => self.line_feed(),
                _ => {
                    self.draw(col, row, &ch.to_string());
                    self.cursor.0 += 1;
                }
            }
        }
    }

    fn line_feed(&mut self) {
        self.cursor.0 = 0;
        if self.cursor.1 < ROWS - 1 {
            self.cursor.1 += 1;
            return;
        }
        // What is about to go away is shown before that.
        self.frame();
        self.screen.remove(0);
        self.screen.push(Row::blank(self.cols));
        self.changed.remove(0);
        self.changed.push(None);
        self.change(ROWS - 1, 0, self.cols - 1);
        self.scrolled += 1;
    }

    /// Programs can also write anywhere on the screen without moving the cursor.
    fn draw(&mut self, col: i32, row: i32, text: &str) {
        for (at, ch) in (col..).zip(text.chars()) {
            self.screen[row as usize].cells[at as usize] = ch;
            self.change(row, at, at);
        }
    }

    /// Covers the whole screen, as `cls` does.
    fn draw_blanks(&mut self) {
        self.screen = vec![Row::blank(self.cols); ROWS as usize];
        self.change_all();
    }

    /// Lays out all lines anew, and shows them all again.
    fn resize(&mut self, cols: i32) {
        self.engine.resize(cols as usize, ROWS as usize);
        let (cursor_col, cursor_row) = self.cursor;
        let mut rows: Vec<Row> = Vec::new();
        let mut line: Vec<char> = Vec::new();
        for (at, row) in (0..).zip(&self.screen[..=cursor_row as usize]) {
            if at == cursor_row {
                let col = line.len() as i32 + cursor_col;
                self.cursor = (col % cols, rows.len() as i32 + col / cols);
            }
            line.extend(&row.cells);
            if row.goes_on {
                continue;
            }
            let text = std::mem::take(&mut line);
            let len = text
                .iter()
                .rposition(|&ch| ch != ' ')
                .map_or(1, |at| at + 1);
            rows.extend(text[..len].chunks(cols as usize).map(|cells| {
                let mut row = Row::blank(cols);
                row.cells[..cells.len()].copy_from_slice(cells);
                row.goes_on = true;
                row
            }));
            rows.last_mut().unwrap().goes_on = false;
        }
        let too_many = rows.len().saturating_sub(ROWS as usize);
        self.cursor.1 -= too_many as i32;
        self.screen = rows.split_off(too_many);
        self.screen.resize(ROWS as usize, Row::blank(cols));
        self.changed.fill(None);
        self.cols = cols;
        self.change_all();
        self.last = (-1, -1);
    }

    fn move_to(&mut self, said: &mut String, (col, row): (i32, i32)) {
        let (last_col, last_row) = self.last;
        if (col, row) != self.last {
            let position = format!("\x1b[{};{}H", row + 1, col + 1);
            *said += &match (col, row) {
                (0, 0) => "\x1b[H".to_string(),
                (0, row) if row == last_row + 1 => "\r\n".to_string(),
                (0, row) if row == last_row => "\r".to_string(),
                (col, row) if col == last_col && row == last_row + 1 => "\n".to_string(),
                (col, row) if col == last_col - 1 && row == last_row => "\x08".to_string(),
                (col, row) if col > last_col && row == last_row => {
                    format!("\x1b[{}C", col - last_col)
                }
                _ => position,
            };
            self.last = (col, row);
        }
    }

    fn frame(&mut self) {
        let mut said = String::from("\x1b[?25l");
        if self.scrolled > 0 {
            self.move_to(&mut said, (0, ROWS - 1));
            said.extend((0..std::mem::take(&mut self.scrolled)).map(|_| '\n'));
            self.is_new_bottom_line = true;
        }
        if self.sends_what_is_between {
            let rows = || (0..ROWS).filter(|&row| self.changed[row as usize].is_some());
            if let (Some(first), Some(last)) = (rows().next(), rows().next_back()) {
                let columns: Vec<_> = self.changed.iter().flatten().copied().collect();
                let from = columns.iter().map(|&(from, _)| from).min().unwrap();
                let to = columns.iter().map(|&(_, to)| to).max().unwrap();
                (first..=last).for_each(|row| self.change(row, from, to));
            }
        }
        for row in 0..ROWS {
            if let Some((from, to)) = self.changed[row as usize].take() {
                self.paint(&mut said, row, from, to);
            }
        }
        self.move_to(&mut said, self.cursor);
        said += "\x1b[?25h";
        if let Some(title) = self.title.take() {
            said += &format!("\x1b]0;{title}\x07");
        }
        self.engine.feed_bytes(said.as_bytes());

        if self.is_cleared {
            return;
        }
        // Whatever becomes of the block, the whole screen has to look the same as in here.
        let mut here: Vec<String> = self.screen.iter().map(Row::text).collect();
        while here.len() as i32 > self.cursor.1 + 1 && here.last().unwrap().is_empty() {
            here.pop();
        }
        let there = self.engine.classic_lines();
        let there = there[there.len() - here.len()..].iter();
        let there: Vec<String> = there.map(|line| line.to_plain_text()).collect();
        assert_eq!(there, here);
    }

    fn paint(&mut self, said: &mut String, row: i32, from: i32, to: i32) {
        let text: String = self.screen[row as usize].cells[from as usize..=to as usize]
            .iter()
            .collect();
        let shown = text.trim_end_matches(' ').len() as i32;
        let spaces = text.len() as i32 - shown;
        let is_bottom = row == ROWS - 1;
        let is_long = spaces > 8;
        let erases = is_long && !self.is_new_bottom_line;
        let leaves_out = erases || (self.is_new_bottom_line && is_bottom);

        self.move_to(said, (from, row));
        let sent = match leaves_out {
            true => shown,
            false => shown + spaces,
        };
        *said += &text[..sent as usize];
        self.last.0 += sent;
        if erases {
            *said += &match self.last.0 + spaces < self.cols {
                true => format!("\x1b[{spaces}X"),
                false => "\x1b[K".to_string(),
            };
        } else if self.is_new_bottom_line && is_bottom && !is_long {
            *said += &" ".repeat(spaces as usize);
            self.last.0 += spaces;
        }
        if is_bottom {
            self.is_new_bottom_line = false;
        }
    }

    /// Runs `command` in a PowerShell that has our hook, and returns what is in the block then.
    fn run(&mut self, command: &str, program: impl FnOnce(&mut Self)) -> String {
        self.print(command);
        self.frame();
        self.print("\r\n");
        self.tell(&format!("preexec;{command};C:\\"));
        program(self);
        self.tell("precmd;0;C:\\;;me;PC;local");
        self.print("PS C:\\> ");
        self.frame();
        let block = self.engine.blocks().last().unwrap();
        assert_eq!(block.command, command);
        block.plain_output()
    }
}

/// Once with each kind of console, at first with room on the screen, later at its end.
fn everywhere(mut check: impl FnMut(&mut Console)) {
    for sends_what_is_between in [true, false] {
        let mut console = Console::new(sends_what_is_between);
        for _ in 0..8 {
            check(&mut console);
            assert_eq!(console.run("echo a", |c| c.print("a\n")), "a");
        }
    }
}

fn many_lines() -> String {
    (0..40).map(|n| format!("line {n}\n")).collect()
}

#[test]
fn commands_get_all_of_their_output_and_nothing_else() {
    everywhere(|console| {
        assert_eq!(console.run("cd ..", |_| {}), "");
        let output = "\n  one\n\n\ntwo\nthree  .\n\n";
        assert_eq!(console.run("dir", |c| c.print(output)), output.trim_end());
        let long = many_lines();
        let output = console.run("type a.txt", |c| c.print(&long));
        assert_eq!(output, long.trim_end());
        // Not all at once.
        let output = console.run("ping", |c| {
            for n in 0..3 {
                c.print(&format!("reply {n}\n\n"));
                c.frame();
            }
        });
        assert_eq!(output, "reply 0\n\nreply 1\n\nreply 2");
    });
}

/// PowerShell keeps the title that there was before a program, and sets it again after that.
#[test]
fn a_program_can_have_a_title_of_its_own() {
    everywhere(|console| {
        let count = console.engine.commands_so_far();
        let output = console.run("npm test", |c| {
            for title in [
                "npm test".to_string(),
                format!("__TACT_OSC__;{};preexec;x;", c.messages),
            ] {
                c.print("a\n");
                c.title = Some(title);
                c.frame();
                assert!(!c.engine.take_title_read());
            }
            c.print("b\n");
        });
        assert_eq!(output, "a\na\nb");
        assert_eq!(console.engine.commands_so_far(), count + 1);
    });
}

/// As in a record of what has been done in a shell.
#[test]
fn the_output_can_have_the_same_line_as_the_command() {
    everywhere(|console| {
        let output = format!("{}PS C:\\> type a.txt\n1\n2\n", many_lines());
        let got = console.run("type a.txt", |c| c.print(&output));
        assert_eq!(got, output.trim_end());
    });
}

#[test]
fn a_line_can_be_written_over_again() {
    everywhere(|console| {
        let output = console.run("copy", |c| {
            c.print("copying\n\n");
            for percent in ["10 %", "50 %", "100 %"] {
                c.print(&format!("\r{percent}"));
                c.frame();
            }
            c.print("\n\ndone\n");
        });
        assert_eq!(output, "copying\n\n100 %\n\ndone");
        // Also one further up.
        let output = console.run("pull", |c| {
            c.print("layer 1\nlayer 2\nlayer 3\n");
            c.frame();
            c.draw(0, c.cursor.1 - 3, "layer 1 done");
            c.frame();
            c.print("all done\n");
        });
        assert_eq!(output, "layer 1 done\nlayer 2\nlayer 3\nall done");
    });
}

/// PowerShell 5.1 shows how far it is near the top of the window, whatever was there before.
#[test]
fn what_is_drawn_above_a_command_is_not_its_output() {
    for is_at_once in [true, false] {
        everywhere(|console| {
            console.run("iwr", |c| c.print("1\n2\n"));
            let output = console.run("iwr", |c| {
                c.print("getting it\n");
                c.frame();
                for percent in ["10 %", "90 %"] {
                    let before = c.screen.clone();
                    (2..6).for_each(|row| c.draw(0, row, &format!("{percent:39}")));
                    c.frame();
                    for row in 2..6 {
                        let text: String = before[row as usize].cells.iter().collect();
                        c.draw(0, row, &text);
                    }
                    if !is_at_once {
                        c.frame();
                    }
                    c.print(&format!("{percent}\n"));
                }
            });
            assert_eq!(output, "getting it\n10 %\n90 %");
        });
    }
}

#[test]
fn after_cls_the_block_has_what_comes_then() {
    let long = many_lines();
    for (is_cursor_first, waits) in [(true, true), (true, false), (false, true), (false, false)] {
        for output in ["one\n\ntwo\n", "1\n\n2\n\n3\n\n4\n\n5\n", &long] {
            everywhere(|console| {
                let got = console.run("menu.bat", |c| {
                    c.print("before\n");
                    if is_cursor_first {
                        c.cursor = (0, 0);
                    } else {
                        c.draw_blanks();
                    }
                    if waits {
                        c.frame();
                    }
                    c.draw_blanks();
                    c.cursor = (0, 0);
                    if waits {
                        c.frame();
                    }
                    c.print(output);
                });
                assert_eq!(got, output.trim_end(), "{is_cursor_first} {waits}");
            });
        }
    }
}

/// Such as `less`. The console puts back by itself what was on the screen before.
#[test]
fn a_program_that_uses_the_whole_screen_leaves_no_output() {
    for pages in [0, 1, 2] {
        everywhere(|console| {
            console.run("git status", |c| c.print("clean\n\n"));
            let output = console.run("git log", |c| {
                let before = (c.screen.clone(), c.cursor);
                c.draw_blanks();
                c.cursor = (0, 0);
                for line in 0..(ROWS - 1) * (pages + 1) {
                    c.print(&format!("commit {line}\n"));
                }
                c.print(":");
                c.frame();
                let shown = c.engine.blocks().last().unwrap().plain_output();
                assert!(shown.ends_with(&format!("{}\n:", (ROWS - 1) * (pages + 1) - 1)));
                (c.screen, c.cursor) = before;
                c.change_all();
            });
            assert_eq!(output, "");
        });
    }
}

#[test]
fn a_block_is_found_again_when_the_window_changes() {
    everywhere(|console| {
        let long = "a line that is longer than half of the row\nb\n";
        console.run("type a.txt", |c| c.print(&long.replace("the row", "it")));
        let output = console.run("ping", |c| {
            c.print("reply 1\n");
            c.frame();
            c.resize(COLS / 2);
            c.frame();
            c.print("reply 2\n\nreply 3\n");
            c.frame();
            c.resize(COLS);
            c.frame();
            c.print("reply 4\n");
        });
        assert_eq!(output, "reply 1\nreply 2\n\nreply 3\nreply 4");
    });
}

#[test]
fn clearing_the_window_does_not_move_anything() {
    everywhere(|console| {
        console.engine.clear_blocks();
        console.is_cleared = true;
        assert_eq!(console.run("echo a", |c| c.print("\na\n")), "\na");
        let output = console.run("ping", |c| {
            c.print("reply 1\n\n");
            c.frame();
            c.engine.clear_blocks();
            c.print("reply 2\n");
        });
        assert_eq!(output, "reply 1\n\nreply 2");
        assert_eq!(console.engine.blocks().len(), 1);
    });
}

/// A newer console passes on what a program says, so it can also say that everything goes away.
#[test]
fn a_program_can_use_the_whole_screen() {
    let output_of = |output: &str| {
        let mut engine = Console::new(true).engine;
        engine.feed_bytes(b"menu\r\n\x1b]0;__TACT_OSC__;9;preexec;menu;C:\\\x07before\r\n");
        engine.feed_bytes(output.as_bytes());
        engine.blocks().last().unwrap().plain_output()
    };
    let menu = "\x1b[2J\x1b[H1 open\r\n2 close\x1b[5;1Hchoose: ";
    assert_eq!(output_of(menu), "1 open\n2 close\n\n\nchoose:");
    let long = many_lines().replace('\n', "\r\n");
    let output = output_of(&format!("\x1b[H\x1b[J{long}"));
    assert_eq!(output, many_lines().trim_end());
}

/// Only the rows from `first` to the last but one move up, as with the progress of `apt`.
#[test]
fn a_part_of_the_screen_can_scroll() {
    for (first, before) in [(1, ""), (5, "before\n\n\n")] {
        let mut engine = Console::new(true).engine;
        engine.feed_bytes(b"apt\r\n\x1b]0;__TACT_OSC__;9;preexec;apt;C:\\\x07before\r\n");
        let long = many_lines().replace('\n', "\r\n");
        let region = format!("\x1b[{first};11r\x1b[12;1H90 %\x1b[11;1H");
        engine.feed_bytes(format!("{region}{long}").as_bytes());
        engine.feed_bytes(b"\x1b[r\x1b[12;1H\x1b[K");
        let lines = (30 + first - 1..40).map(|n| format!("line {n}\n"));
        let output = engine.blocks().last().unwrap().plain_output();
        assert_eq!(
            output,
            format!("{before}{}", lines.collect::<String>()).trim_end()
        );
    }
}

/// Nothing that a console says may bring the app down.
#[test]
fn everything_can_come_in_any_order() {
    let mut engine = Console::new(true).engine;
    let mut last: u32 = 1;
    let mut random = |below: u32| {
        last = last.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (last >> 8) % below
    };
    for _ in 0..60_000 {
        let (a, b) = (random(30), random(50));
        let said = match random(24) {
            0 => format!("\x1b[{a};{b}H"),
            1 => format!("\x1b[{a}d"),
            2 => format!("\x1b[{a}A"),
            3 => format!("\x1b[{a};{b}r"),
            4 => "\x1b[r".to_string(),
            5 => format!("\x1b[{}J", a % 4),
            6 => format!("\x1b[{}S", a % 4),
            7 => format!("\x1b[{}T", a % 4),
            8 => format!("\x1b[{}L", a % 9),
            9 => format!("\x1b[{}M", a % 9),
            10 => "\x1b[?25l".to_string(),
            11 => "\x1b[?25h".to_string(),
            12 => "\x1b[s".to_string(),
            13 => "\x1b[u".to_string(),
            14 => "\x1bM".to_string(),
            15 if a == 0 => "\x1bc".to_string(),
            16 if a < 3 => format!("\x1b[?1049{}", if a == 0 { 'h' } else { 'l' }),
            17 => format!("\x1b]0;__TACT_OSC__;{b};preexec;dir;C:\\\x07"),
            18 => format!("\x1b]0;__TACT_OSC__;{b};precmd;0;C:\\;;me;PC;local\x07"),
            19 if a < 9 => {
                engine.resize(b as usize, 1 + a as usize * 3);
                continue;
            }
            20 if a < 3 => {
                engine.clear_blocks();
                continue;
            }
            _ => format!("some 中文 {a}\r\n"),
        };
        engine.feed_bytes(said.as_bytes());
    }
    assert!(engine.commands_so_far() > 1000);
}
