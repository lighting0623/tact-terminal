pub mod buffer;
pub mod clicks;
pub mod syntax;
pub mod vim;

pub use buffer::InputEditor;
pub use clicks::{Pointed, Reach, run_at};
pub use syntax::{SyntaxSpan, TokenKind, highlight_shell};
pub use vim::{EditorAction, EditorKeyEvent, VimMode};

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: &str) -> EditorKeyEvent {
        EditorKeyEvent {
            key: k.to_string(),
            key_char: if k.len() == 1 {
                Some(k.to_string())
            } else {
                None
            },
            shift: false,
            ctrl: false,
            alt: false,
            cmd: false,
        }
    }

    #[test]
    fn undo_goes_back_word_by_word() {
        let mut ed = InputEditor::new();
        let type_keys = |ed: &mut InputEditor, text: &str| {
            for ch in text.chars() {
                ed.insert_str(&ch.to_string());
            }
        };
        let undo_all = |ed: &mut InputEditor| {
            let mut seen = Vec::new();
            while ed.undo() {
                seen.push(ed.text().to_string());
            }
            seen
        };

        type_keys(&mut ed, "tail -f  a.log");
        assert_eq!(undo_all(&mut ed), ["tail -f  ", "tail ", ""]);
        for word in ["tail ", "tail -f  ", "tail -f  a.log"] {
            assert!(ed.redo());
            assert_eq!(ed.text(), word);
        }

        // Every other edit is a step of its own, and ends the word.
        ed.backspace();
        type_keys(&mut ed, "gz");
        ed.insert_str("粘贴");
        ed.move_left(false);
        type_keys(&mut ed, "x");
        ed.select_all();
        type_keys(&mut ed, "ls");
        assert_eq!(
            undo_all(&mut ed)[..5],
            [
                "tail -f  a.logz粘x贴",
                "tail -f  a.logz粘贴",
                "tail -f  a.logz",
                "tail -f  a.lo",
                "tail -f  a.log",
            ]
        );
    }

    #[test]
    fn ide_multiline_editing_selection_and_undo() {
        let mut ed = InputEditor::new();
        ed.insert_str("echo hello");
        ed.insert_newline();
        ed.insert_str("echo world");
        assert_eq!(ed.line_count(), 2);
        assert_eq!(ed.cursor_line_col(), (1, 10));

        // Mouse click on line 0 col 5 (before "hello") and drag-select to col 10.
        ed.set_cursor_line_col(0, 5, false);
        ed.set_cursor_line_col(0, 10, true);
        assert_eq!(ed.selected_text(), Some("hello"));

        ed.insert_str("warp");
        assert_eq!(ed.text(), "echo warp\necho world");

        assert!(ed.undo());
        assert_eq!(ed.text(), "echo hello\necho world");
        assert!(ed.redo());
        assert_eq!(ed.text(), "echo warp\necho world");
    }

    #[test]
    fn vim_normal_motions_and_ciw_operator() {
        let mut ed = InputEditor::new();
        ed.set_vim_enabled(true);
        ed.insert_str("git checkout old-branch");

        // Escape enters Normal mode
        ed.handle_key(&key("escape"));
        assert_eq!(ed.vim_mode, VimMode::Normal);

        // Move to start of last word via 'b', then 'ciw' to change inner word
        ed.handle_key(&key("b"));
        ed.handle_key(&key("c"));
        ed.handle_key(&key("i"));
        ed.handle_key(&key("w"));
        assert_eq!(ed.vim_mode, VimMode::Insert);
        assert_eq!(ed.text(), "git checkout ");

        ed.insert_str("main");
        assert_eq!(ed.text(), "git checkout main");

        // Undo reverts back
        ed.handle_key(&key("escape"));
        ed.handle_key(&key("u")); // undo insert "main"
        ed.handle_key(&key("u")); // undo ciw delete
        assert_eq!(ed.text(), "git checkout old-branch");
    }

    #[test]
    fn autosuggestion_ghost_text_accept() {
        let mut ed = InputEditor::new();
        ed.insert_str("git com");
        ed.autosuggestion = Some("git commit -m 'fix'".into());
        assert_eq!(ed.ghost_suffix(), Some("mit -m 'fix'"));
        assert!(ed.accept_autosuggestion_word());
        assert_eq!(ed.text(), "git commit");
        assert!(ed.accept_autosuggestion());
        assert_eq!(ed.text(), "git commit -m 'fix'");
    }

    #[test]
    fn shell_syntax_highlighting_covers_full_input() {
        let src = r#"RUST_LOG=debug git commit -m "hello $USER" | grep ./src"#;
        let spans = highlight_shell(src, '\\');
        let reconstructed: String = spans.iter().map(|s| &src[s.range.clone()]).collect();
        assert_eq!(reconstructed, src);
        assert!(
            spans
                .iter()
                .any(|s| s.kind == TokenKind::Command && &src[s.range.clone()] == "git")
        );
        assert!(
            spans
                .iter()
                .any(|s| s.kind == TokenKind::Flag && &src[s.range.clone()] == "-m")
        );
        assert!(
            spans
                .iter()
                .any(|s| s.kind == TokenKind::Operator && &src[s.range.clone()] == "|")
        );
    }

    #[test]
    fn a_backslash_is_no_escape_on_windows() {
        let kinds = |src: &str, escape| -> Vec<(String, TokenKind)> {
            let spans = highlight_shell(src, escape).into_iter();
            spans
                .map(|span| (src[span.range].to_string(), span.kind))
                .filter(|(text, _)| !text.trim().is_empty())
                .collect()
        };
        let src = r#"copy "C:\my docs\" $env:TEMP\a D:\备份` 1 -Force"#;
        let is = |parts: &[(&str, TokenKind)]| -> Vec<(String, TokenKind)> {
            parts
                .iter()
                .map(|(text, kind)| (text.to_string(), *kind))
                .collect()
        };
        assert_eq!(
            kinds(src, '`'),
            is(&[
                ("copy", TokenKind::Command),
                (r#""C:\my docs\""#, TokenKind::StringLit),
                ("$env:TEMP", TokenKind::Variable),
                (r"\a", TokenKind::Path),
                (r"D:\备份` 1", TokenKind::Path),
                ("-Force", TokenKind::Flag),
            ])
        );
        // Anywhere else the quote would go on.
        assert_eq!(kinds(src, '\\')[1].1, TokenKind::StringLit);
        assert_eq!(kinds(src, '\\').len(), 2);
    }

    /// The text after a click that wobbles by a pixel, so that it counts as an empty drag, and then
    /// some keys. Anything that is not the name of a key is typed.
    fn after_wobbly_click(text: &str, col: usize, keys: &[&str]) -> String {
        let mut ed = InputEditor::new();
        ed.insert_str(text);
        ed.set_cursor_line_col(0, col, false);
        ed.set_cursor_line_col(0, col, true);
        for k in keys {
            if matches!(*k, "backspace" | "delete" | "left") {
                ed.handle_key(&key(k));
            } else {
                ed.insert_str(k);
            }
            // What the view reads while drawing must be sound after every step.
            let _ = (ed.selected_text(), ed.cursor_line_col(), ed.ghost_suffix());
        }
        ed.text().to_string()
    }

    #[test]
    fn an_empty_drag_selects_nothing() {
        assert_eq!(after_wobbly_click("", 0, &["c", "d"]), "cd");
        assert_eq!(after_wobbly_click("ls", 2, &[" ", "-", "l"]), "ls -l");
        assert_eq!(after_wobbly_click("hello", 5, &["backspace", "x"]), "hellx");
        assert_eq!(
            after_wobbly_click("hello", 5, &["backspace", "backspace"]),
            "hel"
        );
        assert_eq!(after_wobbly_click("hello", 0, &["delete", "x"]), "xello");
        assert_eq!(
            after_wobbly_click("hello", 5, &["left", "x", "y"]),
            "hellxyo"
        );

        // The same after selecting everything on an empty line.
        let mut ed = InputEditor::new();
        ed.select_all();
        ed.insert_str("a");
        ed.insert_str("b");
        assert_eq!(ed.text(), "ab");
    }

    /// The mouse on the `n`th character of the text, left or right of its middle.
    fn on(text: &str, n: usize, is_right: bool) -> Pointed {
        let (on, ch) = text.char_indices().nth(n).expect("so many characters");
        let gap = on + if is_right { ch.len_utf8() } else { 0 };
        Pointed { gap, on }
    }

    #[test]
    fn clicking_on_selects_a_little_more_each_time() {
        let text = "for f in *; do\n    echo $f \n\ndone";
        let mut ed = InputEditor::new();
        ed.set_text(text);
        let echo = text.find("echo").expect("it is there") + 3;
        let mut clicks = |at: Pointed| {
            let selected = (1..=6).map(|clicks| {
                ed.press(at, clicks, false);
                ed.selected_text().map(str::to_string)
            });
            selected.collect::<Vec<_>>()
        };
        // The last letter, on its right half. The gap next to it belongs to the blank, too.
        let levels = [
            None,
            Some("echo"),
            Some("echo $f"),
            Some("    echo $f"),
            Some("    echo $f "),
            Some("    echo $f "),
        ];
        assert_eq!(
            clicks(on(text, echo, true)),
            levels.map(|s| s.map(str::to_string))
        );
        // Behind the end of a line it is about its last word, and on an empty one about nothing.
        let behind = |end| Pointed { gap: end, on: end };
        assert_eq!(clicks(behind(14))[1].as_deref(), Some("do"));
        assert_eq!(clicks(behind(text.len()))[1].as_deref(), Some("done"));
        let empty = text.find("\n\n").expect("it is there") + 1;
        assert_eq!(clicks(behind(empty)), vec![None; 6]);
        // What is there can have become shorter since it was drawn.
        let mut ed = InputEditor::new();
        ed.press(behind(30), 3, false);
        ed.drag(behind(40));
        assert_eq!(ed.selected_text(), None);
    }

    #[test]
    fn dragging_after_a_double_click_goes_from_word_to_word() {
        let text = "tail -f 应用.log\n  | grep 错误";
        let mut ed = InputEditor::new();
        ed.set_text(text);
        let n = |part: &str| {
            text[..text.find(part).expect("it is there")]
                .chars()
                .count()
        };
        ed.press(on(text, n("用"), false), 2, false);
        assert_eq!(ed.selected_text(), Some("应用"));
        ed.drag(on(text, n("og"), false));
        assert_eq!(ed.selected_text(), Some("应用.log"));
        ed.drag(on(text, n("ail"), true));
        assert_eq!(ed.selected_text(), Some("tail -f 应用"));
        // Typing on with the keyboard goes from the end that was dragged.
        ed.move_right(true);
        assert_eq!(ed.selected_text(), Some("ail -f 应用"));

        ed.press(on(text, n("用"), false), 3, false);
        ed.drag(on(text, n("grep"), false));
        assert_eq!(ed.selected_text(), Some("tail -f 应用.log\n  | grep 错误"));
        // One click, and it goes from character to character.
        ed.press(on(text, n("用"), false), 1, false);
        ed.drag(on(text, n("log"), false));
        assert_eq!(ed.selected_text(), Some("用."));
        // The text was changed while the button was held.
        ed.press(on(text, n("错误"), false), 2, false);
        ed.set_text("ls");
        ed.drag(on("ls", 1, false));
        assert_eq!(ed.selected_text(), Some("s"));
    }
}
