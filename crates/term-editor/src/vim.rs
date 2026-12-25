use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VimMode {
    #[default]
    Insert,
    Normal,
    Visual,
    VisualLine,
}

impl VimMode {
    pub fn badge(self) -> &'static str {
        match self {
            VimMode::Insert => "INSERT",
            VimMode::Normal => "NORMAL",
            VimMode::Visual => "VISUAL",
            VimMode::VisualLine => "V-LINE",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VimPending {
    #[default]
    None,
    Delete,
    Change,
    Yank,
    Goto,
    Replace,
    TextObject {
        op: char,
        modifier: char,
    }, // e.g. ('c', 'i') -> waiting for 'w', '"', etc.
}

/// Platform-agnostic key input passed to `InputEditor::handle_key`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorKeyEvent {
    pub key: String,
    pub key_char: Option<String>,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub cmd: bool,
}

/// High-level intent returned by `InputEditor::handle_key`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorAction {
    Handled,
    Submit,
    HistoryPrev,
    HistoryNext,
    HistorySearch,
    TriggerCompletion,
    AcceptAutosuggestion,
    Interrupt,
    ClearScreen,
    Copy(String),
    Cut(String),
    RequestPaste,
    Ignored,
}
