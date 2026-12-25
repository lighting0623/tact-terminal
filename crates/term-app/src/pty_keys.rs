use gpui::{App, KeyDownEvent, Keystroke};
use term_editor::{EditorKeyEvent, InputEditor};

/// Convert a GPUI `KeyDownEvent` into platform-agnostic `term_editor::EditorKeyEvent` for `editor`.
pub fn to_editor_key_event(ev: &KeyDownEvent, editor: &InputEditor) -> EditorKeyEvent {
    let ks = &ev.keystroke;
    let mut key = EditorKeyEvent {
        key: ks.key.to_lowercase(),
        key_char: ks.key_char.clone(),
        shift: ks.modifiers.shift,
        ctrl: ks.modifiers.control,
        alt: ks.modifiers.alt,
        cmd: ks.modifiers.platform,
    };
    if !cfg!(target_os = "macos") {
        put_in_mac_keys(&mut key, editor.selection_range().is_some());
    }
    key
}

/// The editors go by the keys of a Mac. In other places Ctrl does what ⌘ does there, and goes from word
/// to word like ⌥. Without a selection Ctrl+C is left alone, since that is how a command gets stopped.
fn put_in_mac_keys(key: &mut EditorKeyEvent, has_selection: bool) {
    if !key.ctrl || key.alt || key.cmd {
        return;
    }
    match key.key.as_str() {
        "left" | "right" | "backspace" => (key.ctrl, key.alt) = (false, true),
        "a" | "v" | "x" | "z" => (key.ctrl, key.cmd) = (false, true),
        "c" if has_selection => (key.ctrl, key.cmd) = (false, true),
        "y" => {
            key.key = "z".into();
            (key.ctrl, key.cmd, key.shift) = (false, true, true);
        }
        _ => {}
    }
}

/// The number of the window to go to: ⌘1 to ⌘9, or Ctrl+1 to Ctrl+9 where there is no ⌘.
pub fn window_number(ks: &Keystroke, cx: &App) -> Option<usize> {
    let number = ks.key.parse().ok().filter(|n| (1..=9).contains(n))?;
    let is_alone = ks.modifiers.number_of_modifiers() == 1;
    (is_alone && ks.modifiers.secondary(cx)).then_some(number)
}

/// Encode a GPUI `KeyDownEvent` into VT100/xterm PTY input bytes (for AltScreen,
/// Classic mode, or interactive prompts inside a running command).
pub fn encode_pty_key(ev: &KeyDownEvent, app_cursor: bool) -> Option<Vec<u8>> {
    let ks = &ev.keystroke;
    let key = ks.key.as_str();

    // Let macOS Cmd shortcuts bubble to the app rather than sending raw bytes.
    if ks.modifiers.platform {
        return None;
    }

    if ks.modifiers.control && key.len() == 1 {
        let b = key.as_bytes()[0].to_ascii_lowercase();
        if b.is_ascii_lowercase() {
            return Some(vec![b - b'a' + 1]);
        }
        match b {
            b'[' => return Some(vec![0x1b]),
            b'\\' => return Some(vec![0x1c]),
            b']' => return Some(vec![0x1d]),
            b' ' => return Some(vec![0x00]),
            _ => {}
        }
    }

    let seq: Option<&[u8]> = match key {
        "enter" => Some(b"\r"),
        "backspace" => Some(&[0x7f]),
        "tab" if ks.modifiers.shift => Some(b"\x1b[Z"),
        "tab" => Some(b"\t"),
        "escape" => Some(&[0x1b]),
        "up" => Some(if app_cursor { b"\x1bOA" } else { b"\x1b[A" }),
        "down" => Some(if app_cursor { b"\x1bOB" } else { b"\x1b[B" }),
        "right" => Some(if app_cursor { b"\x1bOC" } else { b"\x1b[C" }),
        "left" => Some(if app_cursor { b"\x1bOD" } else { b"\x1b[D" }),
        "home" => Some(if app_cursor { b"\x1bOH" } else { b"\x1b[H" }),
        "end" => Some(if app_cursor { b"\x1bOF" } else { b"\x1b[F" }),
        "delete" => Some(b"\x1b[3~"),
        "pageup" => Some(b"\x1b[5~"),
        "pagedown" => Some(b"\x1b[6~"),
        _ => None,
    };

    if let Some(bytes) = seq {
        return Some(bytes.to_vec());
    }

    if let Some(ch) = &ks.key_char
        && !ch.is_empty()
    {
        if ks.modifiers.alt {
            let mut out = vec![0x1b];
            out.extend_from_slice(ch.as_bytes());
            return Some(out);
        }
        return Some(ch.as_bytes().to_vec());
    }

    if ks.modifiers.alt && key.len() == 1 {
        let mut out = vec![0x1b];
        out.extend_from_slice(key.as_bytes());
        return Some(out);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use term_editor::EditorAction;

    #[test]
    fn ctrl_edits_the_way_it_does_everywhere_on_windows() {
        let press = |editor: &mut InputEditor, keys: &str| {
            let mut key = EditorKeyEvent {
                key: keys.rsplit('+').next().unwrap().to_string(),
                key_char: None,
                shift: keys.contains("shift+"),
                ctrl: keys.contains("ctrl+"),
                alt: keys.contains("alt+"),
                cmd: false,
            };
            put_in_mac_keys(&mut key, editor.selection_range().is_some());
            editor.handle_key(&key)
        };
        let mut editor = InputEditor::new();
        editor.insert_str("copy one two");
        assert_eq!(press(&mut editor, "ctrl+c"), EditorAction::Interrupt);
        assert_eq!(press(&mut editor, "ctrl+v"), EditorAction::RequestPaste);

        press(&mut editor, "ctrl+shift+left");
        assert_eq!(editor.selected_text(), Some("two"));
        let copied = press(&mut editor, "ctrl+c");
        assert_eq!(copied, EditorAction::Copy("two".into()));
        let cut = press(&mut editor, "ctrl+x");
        assert_eq!(cut, EditorAction::Cut("two".into()));
        press(&mut editor, "ctrl+backspace");
        assert_eq!(editor.text(), "copy ");
        press(&mut editor, "ctrl+z");
        assert_eq!(editor.text(), "copy one ");
        press(&mut editor, "ctrl+y");
        assert_eq!(editor.text(), "copy ");
        press(&mut editor, "ctrl+a");
        assert_eq!(editor.selected_text(), Some("copy "));
        // The rest is what it is in a shell.
        press(&mut editor, "end");
        assert_eq!(press(&mut editor, "ctrl+r"), EditorAction::HistorySearch);
        press(&mut editor, "ctrl+u");
        assert_eq!(editor.text(), "");
    }
}
