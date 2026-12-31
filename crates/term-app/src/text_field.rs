//! Every input besides the command line: search boxes, forms, dialogs.
//!
//! What they hold are plain strings that live where they are used. What editing takes beyond that (a
//! cursor, a selection, what can be undone) is here, once, for the input that has the focus.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, ContentMask, Context, Div, Element, ElementId, ElementInputHandler, Entity,
    FocusHandle, GlobalElementId, InspectorElementId, KeyDownEvent, LayoutId, LineLayout,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ShapedLine, SharedString, Style,
    TextAlign, TextRun, UnderlineStyle, Window, div, fill, point, prelude::*, px, size,
};
use term_completer::Dialect;
use term_editor::{EditorAction, EditorKeyEvent, InputEditor, Pointed};

use crate::completion_menu::half_width;
use crate::gpu_grid::ImeAnchorElement;
use crate::modals::{
    ActiveModal, HostFormField, HostPane, KeyModalMode, SettingsCategory, WorkspacePage,
};
use crate::pty_keys::to_editor_key_event;
use crate::selection::Held;
use crate::tab::SftpDrawerTab;
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

/// An input that can have the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    // In dialogs
    SshPassword,
    LoginAnswer(usize),
    VaultPassword(u8),
    ThemeQuery,
    KeyName,
    KeyComment,
    KeyPem,
    NewKeyPassphrase,
    AgentPassphrase,
    HistoryQuery,
    PaletteQuery,
    FileName,
    FileMode,
    ContainerQuery,
    SpaceName,
    SnippetDraft(u8),
    SnippetQuery,
    SnippetParam(usize),
    // On pages
    McpPort,
    AgentSocket,
    AuditQuery,
    FleetCommand,
    GroupName,
    HostGroupFilter,
    HostQuery,
    HostForm(HostFormField),
    TunnelCenter(u8),
    // Around the command line
    TabTitle,
    Tunnel(u8),
    FolderName,
    FileQuery,
    FolderPath,
    OutputQuery,
}

impl Field {
    fn is_multiline(self) -> bool {
        matches!(self, Self::KeyPem)
    }

    /// What typing `text` puts into the input.
    fn admit(self, text: &str, editor: &InputEditor) -> String {
        let (accepts, room): (fn(&char) -> bool, usize) = match self {
            Self::McpPort | Self::Tunnel(1 | 3) | Self::TunnelCenter(1 | 3) => {
                (char::is_ascii_digit, 5)
            }
            Self::FileMode => (|c| ('0'..='7').contains(c), 4),
            // Commands, and paths that can start with `~`.
            Self::FleetCommand
            | Self::SnippetDraft(2)
            | Self::FolderPath
            | Self::AgentSocket
            | Self::HostForm(HostFormField::IdentityFile) => {
                return half_width(text, editor, Dialect::Posix).to_string();
            }
            _ => return text.to_string(),
        };
        let replaced = editor.selected_text().map_or(0, |s| s.chars().count());
        let kept = editor.text().chars().count() - replaced;
        let left = room.saturating_sub(kept);
        text.chars().filter(accepts).take(left).collect()
    }

    /// Whether a key edits the text, and is not one for the dialog or the list around it.
    fn takes(self, key: &EditorKeyEvent, editor: &InputEditor) -> bool {
        let walks_folders = self == Self::FolderPath;
        match (key.cmd, key.ctrl, key.alt, key.key.as_str()) {
            // With nothing selected here, it can be what is selected in the output.
            (true, false, false, "c") => !key.shift && editor.selection_range().is_some(),
            (true, false, false, "a" | "x" | "v" | "backspace") => !key.shift,
            (true, false, false, "z" | "left" | "right") => true,
            (false, true, false, "a" | "e" | "k" | "u" | "w") => !key.shift,
            (false, false, true, "left" | "right" | "backspace") => true,
            (false, false, false, "left" | "right") => key.shift || !walks_folders,
            (false, false, false, "backspace") => !(walks_folders && editor.is_empty()),
            (false, false, false, "delete" | "home" | "end") => true,
            (false, false, false, "up" | "down" | "enter") => self.is_multiline(),
            _ => false,
        }
    }
}

/// How the input that has the focus is being edited.
#[derive(Default)]
pub struct TextField {
    field: Option<Field>,
    editor: InputEditor,
    /// The input that was clicked, which gets the focus from that, and where.
    clicked: Option<(Field, Pixels)>,
    pub held: Held,
    /// How much of the text is out of sight on the left.
    scroll: Rc<Cell<Pixels>>,
    layout: Rc<RefCell<Option<FieldLayout>>>,
}

impl TextField {
    pub fn is_focused(&self) -> bool {
        self.field.is_some()
    }

    /// The cursor is behind the text, and nothing is selected.
    pub fn is_at_end(&self) -> bool {
        self.editor.cursor() == self.editor.text().len() && self.editor.selection_range().is_none()
    }

    /// Everything in `field` is selected, and there is something.
    pub fn is_all_selected(&self, field: Field) -> bool {
        let all = 0..self.editor.text().len();
        self.field == Some(field) && self.editor.selection_range() == Some(all)
    }
}

/// The text as it is shown. Each character stands for one of the text, see [`same_place`].
fn shown(text: &str, is_masked: bool, is_multiline: bool) -> String {
    let show = |c: char| match c {
        _ if is_masked => '•',
        '\n' if is_multiline => c,
        '\n' => '↵',
        c if c.is_control() => ' ',
        c => c,
    };
    text.chars().map(show).collect()
}

/// The place in `to` with as many characters before it as there are before `at` in `from`.
fn same_place(from: &str, at: usize, to: &str) -> usize {
    let before = from.char_indices().take_while(|(i, _)| *i < at).count();
    to.char_indices().nth(before).map_or(to.len(), |(i, _)| i)
}

impl WorkspaceView {
    /// The input that has the focus, `None` for the command line and the output.
    pub fn focused_field(&self) -> Option<Field> {
        Some(match &self.modal {
            ActiveModal::None => return self.focused_field_of_page(),
            ActiveModal::PasswordPrompt(_) => Field::SshPassword,
            ActiveModal::LoginQuestion(st) => Field::LoginAnswer(st.typed_prompt()?),
            ActiveModal::VaultPrompt(vp) => Field::VaultPassword(vp.focused),
            ActiveModal::ThemeImport(_) => Field::ThemeQuery,
            ActiveModal::KeyCreate(kc) => match (kc.focused, kc.mode) {
                (0, _) => Field::KeyName,
                (1, KeyModalMode::Generate) => Field::KeyComment,
                (1, KeyModalMode::ImportPem) => Field::KeyPem,
                _ => Field::NewKeyPassphrase,
            },
            ActiveModal::KeyAgentUnlock(_) => Field::AgentPassphrase,
            ActiveModal::HistorySearch(_) => Field::HistoryQuery,
            ActiveModal::QuickConnect(_) => Field::PaletteQuery,
            ActiveModal::SftpRename(_) => Field::FileName,
            ActiveModal::SftpChmod(_) => Field::FileMode,
            ActiveModal::Containers(_) => Field::ContainerQuery,
            ActiveModal::NewSpace(_) => Field::SpaceName,
            ActiveModal::Snippets(sn) if sn.creating => Field::SnippetDraft(sn.create_field),
            ActiveModal::Snippets(sn) => sn
                .focused_param
                .map_or(Field::SnippetQuery, Field::SnippetParam),
            // A file has an editor of its own.
            ActiveModal::RemoteFileEditor(_)
            | ActiveModal::McpApproval(_)
            | ActiveModal::DangerConfirm(_)
            | ActiveModal::UploadConfirm(_)
            | ActiveModal::QuitConfirm(_)
            | ActiveModal::Confirm(_)
            | ActiveModal::KeyDeploy(_)
            | ActiveModal::UpdatePrompt => return None,
        })
    }

    fn focused_field_of_page(&self) -> Option<Field> {
        if self.page == WorkspacePage::Terminal && self.renaming_tab.is_some() {
            return Some(Field::TabTitle);
        }
        let manager = &self.ssh_manager;
        if self.hosts_sidebar_shown() && manager.new_group_open {
            return Some(Field::GroupName);
        }
        if self.page == WorkspacePage::SshManager && manager.group_filter_focused {
            return Some(Field::HostGroupFilter);
        }
        if self.is_searching_hosts() {
            return Some(Field::HostQuery);
        }
        // An input that is out of sight must not take what is typed.
        match self.page {
            WorkspacePage::Settings => match self.settings_category {
                SettingsCategory::Mcp if self.mcp_port_focused => Some(Field::McpPort),
                SettingsCategory::Keys if self.ssh_agent_socket_focused => Some(Field::AgentSocket),
                SettingsCategory::Audit if self.audit_search_focused => Some(Field::AuditQuery),
                _ => None,
            },
            WorkspacePage::SpacesOverview | WorkspacePage::Welcome => None,
            WorkspacePage::FleetRun => Some(Field::FleetCommand),
            WorkspacePage::Tunnels => self
                .tunnel_center
                .creating
                .then_some(Field::TunnelCenter(self.tunnel_center.focused)),
            WorkspacePage::SshManager => {
                (manager.pane == HostPane::Form).then_some(Field::HostForm(manager.form.focused))
            }
            WorkspacePage::Terminal => {
                let tab = self.active_tab()?;
                let drawer = self.panel_layout().sftp.then_some(tab.sftp_tab);
                let shows_files = drawer == Some(SftpDrawerTab::Files);
                if tab.tunnel_draft.open && drawer == Some(SftpDrawerTab::Tunnels) {
                    Some(Field::Tunnel(tab.tunnel_draft.focused))
                } else if tab.sftp_new_folder_name.is_some() && shows_files {
                    Some(Field::FolderName)
                } else if tab.sftp_search_focused && shows_files {
                    Some(Field::FileQuery)
                } else if tab.dir_popover.open {
                    Some(Field::FolderPath)
                } else {
                    tab.filter_active.then_some(Field::OutputQuery)
                }
            }
        }
    }

    /// What typing goes to is the session in front, not an input or a dialog.
    pub fn types_into_session(&self) -> bool {
        matches!(self.modal, ActiveModal::None) && !self.text_field.is_focused()
    }

    /// The text of the input that has the focus.
    fn text_of(&mut self, field: Field) -> Option<&mut String> {
        if let Field::SnippetParam(idx) = field {
            let ActiveModal::Snippets(sn) = &mut self.modal else {
                return None;
            };
            let matches = self.snippet_store.read().search(&sn.query);
            let param = matches
                .get(sn.selected)?
                .placeholders()
                .into_iter()
                .nth(idx)?;
            return Some(sn.param_values.entry(param.name).or_default());
        }
        if !matches!(self.modal, ActiveModal::None) {
            return Some(match &mut self.modal {
                ActiveModal::PasswordPrompt(prompt) => &mut prompt.password,
                ActiveModal::LoginQuestion(st) => return st.answer_mut(),
                ActiveModal::VaultPrompt(vp) => vp.active_field_mut(),
                ActiveModal::ThemeImport(ti) => &mut ti.query,
                ActiveModal::KeyCreate(kc) => kc.active_field_mut(),
                ActiveModal::KeyAgentUnlock(ku) => &mut ku.passphrase,
                ActiveModal::HistorySearch(hist) => &mut hist.query,
                ActiveModal::QuickConnect(qc) => &mut qc.query,
                ActiveModal::SftpRename(st) => &mut st.new_name,
                ActiveModal::SftpChmod(st) => &mut st.mode_octal,
                ActiveModal::Containers(st) => &mut st.query,
                ActiveModal::NewSpace(ns) => &mut ns.name,
                ActiveModal::Snippets(sn) => match sn.creating {
                    true => sn.active_create_mut(),
                    false => &mut sn.query,
                },
                _ => return None,
            });
        }
        match field {
            Field::TabTitle => self.renaming_tab.as_mut().map(|(_, title)| title),
            Field::McpPort => Some(&mut self.mcp_port_draft),
            Field::AgentSocket => Some(&mut self.ssh_agent_socket_draft),
            Field::AuditQuery => Some(&mut self.audit_search),
            Field::FleetCommand => Some(&mut self.fleet.command),
            Field::GroupName => Some(&mut self.ssh_manager.new_group_name),
            Field::HostGroupFilter => Some(&mut self.ssh_manager.group_filter),
            Field::HostQuery => Some(&mut self.ssh_manager.search),
            Field::HostForm(_) => Some(self.ssh_manager.form.active_field_mut()),
            Field::TunnelCenter(_) => Some(self.tunnel_center.active_field_mut()),
            Field::Tunnel(_) => Some(self.active_tab_mut()?.tunnel_draft.active_mut()),
            Field::FolderName => self.active_tab_mut()?.sftp_new_folder_name.as_mut(),
            Field::FileQuery => Some(&mut self.active_tab_mut()?.sftp_search),
            Field::FolderPath => Some(&mut self.active_tab_mut()?.dir_popover.typed),
            Field::OutputQuery => Some(&mut self.active_tab_mut()?.block_filter),
            _ => None,
        }
    }

    /// The text is shown as dots, and stays out of the clipboard.
    fn is_masked(&self, field: Field) -> bool {
        match (field, &self.modal) {
            (Field::SshPassword | Field::NewKeyPassphrase | Field::AgentPassphrase, _) => true,
            (Field::LoginAnswer(idx), ActiveModal::LoginQuestion(st)) => st.is_masked(idx),
            (_, ActiveModal::VaultPrompt(vp)) => !vp.show_password,
            (Field::HostForm(HostFormField::Password), _) => !self.ssh_manager.form.show_password,
            _ => false,
        }
    }

    /// Catch up with the input that has the focus: it can be another one by now, or have got another
    /// text than the one that was typed.
    pub fn sync_text_field(&mut self) -> Option<Field> {
        let on_overview = self.page == WorkspacePage::SpacesOverview;
        if on_overview && matches!(self.modal, ActiveModal::None) {
            // It goes on as it was when the page is back.
            return None;
        }
        let clicked = self.text_field.clicked.take();
        let field = self.focused_field();
        let text = field.and_then(|field| self.text_of(field).cloned());
        let (Some(field), Some(text)) = (field, text) else {
            self.text_field = TextField::default();
            return None;
        };
        let is_same = self.text_field.field == Some(field);
        if is_same && self.text_field.editor.text() == text {
            return Some(field);
        }
        if is_same && !self.is_masked(field) {
            // Picked from a list or emptied with a button, which can be undone just the same.
            self.text_field.editor.set_text(text);
            return Some(field);
        }
        let mut editor = InputEditor::new();
        let end = text.len();
        editor.try_out(text, end);
        self.text_field = TextField {
            field: Some(field),
            editor,
            clicked: clicked.filter(|(clicked, _)| *clicked == field),
            ..Default::default()
        };
        Some(field)
    }

    /// Keys that edit the input that has the focus. Returns whether this was one of them.
    pub fn handle_field_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(field) = self.sync_text_field() else {
            return false;
        };
        let mut key = to_editor_key_event(ev, &self.text_field.editor);
        if !field.takes(&key, &self.text_field.editor) {
            return false;
        }
        cx.stop_propagation();
        let is_masked = self.is_masked(field);
        match key.key.as_str() {
            "v" if key.cmd => {
                let text = cx.read_from_clipboard().and_then(|item| item.text());
                match text {
                    Some(text) if field == Field::KeyPem => self.type_into_field(&text, cx),
                    Some(text) => self.type_into_field(text.trim(), cx),
                    None => false,
                };
            }
            "enter" => {
                self.type_into_field("\n", cx);
            }
            "c" | "x" if key.cmd && is_masked => {
                self.show_toast("密码不会复制到剪贴板", cx);
            }
            _ => {
                if is_masked && key.alt {
                    // Where the words are does not show, so there is no going from one to the next.
                    (key.cmd, key.alt) = (true, false);
                }
                let mut action = EditorAction::Ignored;
                self.edit_field(field, |editor| action = editor.handle_key(&key), cx);
                match action {
                    EditorAction::Copy(text) => self.copy_text(text, "已复制选中文本", cx),
                    EditorAction::Cut(text) => self.copy_text(text, "已剪切选中文本", cx),
                    _ => {}
                }
            }
        }
        true
    }

    /// Put text in the place of the cursor. Returns whether there is an input that has the focus.
    pub fn type_into_field(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let Some(field) = self.sync_text_field() else {
            return false;
        };
        let text = field.admit(text, &self.text_field.editor);
        self.edit_field(field, |editor| editor.insert_str(&text), cx);
        true
    }

    pub fn edit_field(
        &mut self,
        field: Field,
        edit: impl FnOnce(&mut InputEditor),
        cx: &mut Context<Self>,
    ) {
        edit(&mut self.text_field.editor);
        let text = self.text_field.editor.text().to_string();
        if let Some(current) = self.text_of(field).filter(|current| **current != text) {
            *current = text;
            self.field_changed(field, cx);
        }
        cx.notify();
    }

    /// Bring what depends on the text of an input up to date.
    fn field_changed(&mut self, field: Field, cx: &mut Context<Self>) {
        let host = self
            .active_tab()
            .map_or_else(|| "local".into(), |tab| tab.session.host_key());
        match &mut self.modal {
            ActiveModal::VaultPrompt(vp) => vp.error = None,
            ActiveModal::ThemeImport(ti) => ti.error = None,
            ActiveModal::KeyCreate(kc) => kc.error = None,
            ActiveModal::KeyAgentUnlock(ku) => ku.error = None,
            ActiveModal::SftpRename(st) => st.error = None,
            ActiveModal::SftpChmod(st) => st.sync_bits_from_octal(),
            ActiveModal::HistorySearch(hist) => {
                hist.results = self.history.fuzzy_search(&hist.query, &host, 20);
                hist.selected = 0;
            }
            ActiveModal::QuickConnect(qc) => {
                qc.selected = 0;
                self.palette_scroll_handle
                    .set_offset(point(px(0.0), px(0.0)));
            }
            ActiveModal::Snippets(sn) if field == Field::SnippetQuery => {
                sn.selected = 0;
                sn.param_values.clear();
            }
            _ => {}
        }
        match field {
            Field::AuditQuery => {
                self.audit_entries = term_core::search_audit_entries(&self.audit_search, 120);
            }
            Field::FleetCommand => self.fleet.pending_prod_warning = None,
            Field::FolderPath => self.dir_popover_typed(cx),
            Field::OutputQuery => {
                let line_h = self.settings.line_height_px();
                if let Some(tab) = self.active_tab_mut() {
                    tab.recompute_search_matches(true);
                    tab.scroll_to_active_search_match(line_h);
                }
            }
            _ => {}
        }
    }

    /// The place in the text of the input that has the focus for one in what it shows.
    fn place_in_field(&self, at: usize) -> usize {
        let text = self.text_field.editor.text();
        let field = self.text_field.field;
        let is_masked = field.is_some_and(|field| self.is_masked(field));
        let shown = shown(text, is_masked, field.is_some_and(Field::is_multiline));
        same_place(&shown, at, text)
    }

    fn place_under_mouse(&self, at: Point<Pixels>) -> Option<Pointed> {
        let at = self.text_field.layout.borrow().as_ref()?.pointed_at(at);
        Some(Pointed {
            gap: self.place_in_field(at.gap),
            on: self.place_in_field(at.on),
        })
    }

    fn click_field(&mut self, field: Field, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        if self.text_field.field != Some(field) {
            self.text_field.clicked = Some((field, ev.position.x));
            return;
        }
        let Some(at) = self.place_under_mouse(ev.position) else {
            return;
        };
        // Where the words of a password are does not show.
        let selects_all = ev.click_count > 1 && self.is_masked(field);
        let editor = &mut self.text_field.editor;
        match selects_all {
            true => editor.select_all(),
            false => editor.press(at, ev.click_count, ev.modifiers.shift),
        }
        self.text_field.held = match selects_all {
            true => Held::No,
            false => Held::Down(ev.position),
        };
        cx.notify();
    }

    fn drag_in_field(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.text_field.held.moved(ev)
            && let Some(at) = self.place_under_mouse(ev.position)
        {
            self.text_field.editor.drag(at);
            cx.notify();
        }
    }

    /// The text of an input: with the cursor and the selection while it has the focus, otherwise as
    /// much of the end as there is room for.
    pub(crate) fn render_field(
        &self,
        field: Field,
        text: &str,
        hint: impl Into<SharedString>,
        caret_h: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme;
        let editor = &self.text_field.editor;
        // Another space can show the same input with a text of its own while they change places.
        if self.text_field.field != Some(field) || editor.text() != text {
            return self.render_idle_field(field, text, hint, cx);
        }
        let composing = self.ime_marked_text.as_deref();
        let el = field_area(field, cx);
        if text.is_empty() && composing.is_none() {
            return el
                .child(ui::caret(theme, caret_h))
                .child(ImeAnchorElement::new(
                    self.focus_handle.clone(),
                    cx.entity(),
                    Rc::clone(&self.ime_anchor_bounds),
                    px(caret_h + 2.0),
                ))
                .child(ui::placeholder(theme, hint));
        }
        let mut shown = shown(text, self.is_masked(field), field.is_multiline());
        let at = |place| same_place(text, place, &shown);
        let mut caret = at(editor.cursor());
        let mut selection = editor
            .selection_range()
            .map(|range| at(range.start)..at(range.end));
        let composing = composing.map(|composing| {
            // It takes the place of the selection, as it will when it is finished.
            let gap = selection.take().unwrap_or(caret..caret);
            shown.replace_range(gap.clone(), composing);
            caret = gap.start + composing.len();
            gap.start..caret
        });
        el.child(FieldElement {
            view: cx.entity(),
            focus_handle: self.focus_handle.clone(),
            ime_anchor: Rc::clone(&self.ime_anchor_bounds),
            layout: Rc::clone(&self.text_field.layout),
            scroll: Rc::clone(&self.text_field.scroll),
            clicked: self.text_field.clicked.map(|(_, x)| x),
            text: shown,
            caret,
            caret_h: px(caret_h),
            selection,
            composing,
            theme,
        })
    }

    /// The same without the focus, for an input that is there twice: in both halves of a window.
    pub(crate) fn render_idle_field(
        &self,
        field: Field,
        text: &str,
        hint: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Div {
        let el = field_area(field, cx);
        if text.is_empty() {
            return el.child(ui::placeholder(self.theme, hint).ml_0());
        }
        let shown = shown(text, self.is_masked(field), field.is_multiline());
        el.child(match field.is_multiline() {
            true => div().min_w_0().child(shown),
            false => ui::tail_text(shown),
        })
    }
}

/// Where an input is clicked to type into it.
fn field_area(field: Field, cx: &mut Context<WorkspaceView>) -> Div {
    div()
        .flex()
        .items_center()
        .flex_1()
        .min_w_0()
        .h_full()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.click_field(field, ev, cx);
                if field == Field::TabTitle {
                    // The tab under it would be dragged, or take it for the end of the renaming.
                    cx.stop_propagation();
                }
            }),
        )
}

/// The place in a line of text that is at `x`, counted from its left end.
pub fn pointed_at(line: &LineLayout, text: &str, x: Pixels) -> Pointed {
    let gap = line.closest_index_for_x(x);
    let last = text.char_indices().next_back().map_or(0, |(last, _)| last);
    // All of the last character counts as its right half there.
    let is_left_of_last = x < (line.x_for_index(last) + line.width) / 2.0;
    Pointed {
        gap: match gap == line.len && is_left_of_last {
            true => last,
            false => gap,
        },
        on: line.index_for_x(x).unwrap_or(last),
    }
}

/// Where the text of an input is in the window.
struct FieldLayout {
    /// Each row, and where it starts in the text.
    rows: Vec<(usize, ShapedLine)>,
    row_h: Pixels,
    origin: Point<Pixels>,
}

impl FieldLayout {
    fn width(&self) -> Pixels {
        let widths = self.rows.iter().map(|(_, row)| row.width());
        widths.fold(px(0.0), Pixels::max)
    }

    /// The place in the text that is at a point in the window.
    fn pointed_at(&self, at: Point<Pixels>) -> Pointed {
        let row = ((at.y - self.origin.y) / self.row_h).max(0.0) as usize;
        let Some((start, row)) = self.rows.get(row).or(self.rows.last()) else {
            return Pointed { gap: 0, on: 0 };
        };
        let at = pointed_at(row, &row.text, at.x - self.origin.x);
        Pointed {
            gap: start + at.gap,
            on: start + at.on,
        }
    }

    /// The row a place in the text is in, and how far it is from the start of the row.
    fn position_of(&self, at: usize) -> (usize, Pixels) {
        let idx = self.rows.iter().rposition(|(start, _)| *start <= at);
        let idx = idx.unwrap_or_default();
        let x = self
            .rows
            .get(idx)
            .map_or(px(0.0), |(start, row)| row.x_for_index(at - start));
        (idx, x)
    }

    fn row_top(&self, idx: usize) -> Pixels {
        self.origin.y + self.row_h * idx as f32
    }
}

/// How far to scroll for the caret to be in sight, without leaving room unused at the end.
fn scroll_to_caret(scroll: Pixels, caret: Pixels, text_w: Pixels, room: Pixels) -> Pixels {
    let furthest = (text_w + CARET_W - room).max(px(0.0));
    scroll
        .max(caret + CARET_W - room)
        .min(caret)
        .clamp(px(0.0), furthest)
}

const CARET_W: Pixels = px(1.5);

/// The text of the input that has the focus, with the cursor and the selection.
struct FieldElement {
    view: Entity<WorkspaceView>,
    focus_handle: FocusHandle,
    ime_anchor: Rc<Cell<Bounds<Pixels>>>,
    layout: Rc<RefCell<Option<FieldLayout>>>,
    scroll: Rc<Cell<Pixels>>,
    clicked: Option<Pixels>,
    text: String,
    caret: usize,
    caret_h: Pixels,
    selection: Option<Range<usize>>,
    composing: Option<Range<usize>>,
    theme: Theme,
}

impl FieldElement {
    /// The rows of the text, with a line under what is still being composed.
    fn shape(&self, window: &Window) -> Vec<(usize, ShapedLine)> {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let composing = self.composing.clone().unwrap_or(0..0);
        let mut start = 0;
        self.text
            .split('\n')
            .map(|row| {
                let from = composing.start.clamp(start, start + row.len()) - start;
                let to = composing.end.clamp(start, start + row.len()) - start;
                let underlined = TextRun {
                    underline: Some(UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(self.theme.accent_warp),
                        wavy: false,
                    }),
                    ..style.to_run(to - from)
                };
                let runs = [style.to_run(from), underlined, style.to_run(row.len() - to)];
                let runs: Vec<_> = runs.into_iter().filter(|run| run.len > 0).collect();
                let text = SharedString::from(row.to_string());
                let line = window
                    .text_system()
                    .shape_line(text, font_size, &runs, None);
                let row_start = start;
                start += row.len() + 1;
                (row_start, line)
            })
            .collect()
    }
}

impl Element for FieldElement {
    type RequestLayoutState = Option<FieldLayout>;
    /// The caret.
    type PrepaintState = Bounds<Pixels>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout = FieldLayout {
            rows: self.shape(window),
            row_h: window.line_height(),
            origin: Point::default(),
        };
        let mut style = Style::default();
        style.size.width = (layout.width() + CARET_W * 2.0).ceil().into();
        style.size.height = (layout.row_h * layout.rows.len() as f32).into();
        // A text that is too long is scrolled.
        style.min_size.width = px(0.0).into();
        (window.request_layout(style, [], cx), Some(layout))
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let Some(mut layout) = layout.take() else {
            return Bounds::default();
        };
        layout.origin = bounds.origin;
        let (text_w, room) = (layout.width(), bounds.size.width);
        if let Some(x) = self.clicked {
            // Without the focus, a text that is too long showed its end.
            let hidden = scroll_to_caret(px(0.0), text_w, text_w, room);
            let at = layout.pointed_at(point(x + hidden, bounds.origin.y)).gap;
            self.caret = at;
            self.view.update(cx, |view, _| {
                let at = view.place_in_field(at);
                view.text_field.editor.set_cursor(at, false);
            });
            self.scroll.set(hidden);
        }
        let (row, x) = layout.position_of(self.caret);
        let scroll = scroll_to_caret(self.scroll.get(), x, text_w, room);
        self.scroll.set(scroll);
        layout.origin.x -= scroll;
        let caret = Bounds::new(
            point(
                layout.origin.x + x,
                layout.row_top(row) + (layout.row_h - self.caret_h) / 2.0,
            ),
            size(CARET_W, self.caret_h),
        );
        self.ime_anchor.set(caret);
        *self.layout.borrow_mut() = Some(layout);
        caret
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        caret: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.layout.borrow();
        let Some(layout) = layout.as_ref() else {
            return;
        };
        let theme = self.theme;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (idx, (start, row)) in layout.rows.iter().enumerate() {
                let origin = point(layout.origin.x, layout.row_top(idx));
                let end = start + row.len();
                if let Some(selected) = &self.selection
                    && selected.start <= end
                    && selected.end >= *start
                {
                    let from = row.x_for_index(selected.start.max(*start) - start);
                    let to = row.x_for_index(selected.end.min(end) - start);
                    // The line break belongs to it too.
                    let line_break = if selected.end > end { px(4.0) } else { px(0.0) };
                    let area = Bounds::new(
                        point(origin.x + from, origin.y),
                        size(to - from + line_break, layout.row_h),
                    );
                    window.paint_quad(fill(area, theme.selection_bg));
                }
                let _ = row.paint(origin, layout.row_h, TextAlign::Left, None, window, cx);
            }
            if self.selection.is_none() {
                window.paint_quad(fill(*caret, theme.accent_warp));
            }
        });

        self.ime_anchor.set(*caret);
        window.handle_input(
            &self.focus_handle,
            ElementInputHandler::new(*caret, self.view.clone()),
            cx,
        );
        let view = self.view.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
            if phase.bubble() {
                view.update(cx, |view, cx| view.drag_in_field(ev, cx));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> InputEditor {
        let mut editor = InputEditor::new();
        editor.try_out(text, text.len());
        editor
    }

    /// `cmd-shift-z` as the event of that key.
    fn key(keys: &str) -> EditorKeyEvent {
        let mut names: Vec<&str> = keys.split('-').collect();
        let key = names.pop().unwrap_or_default().to_string();
        EditorKeyEvent {
            key,
            key_char: None,
            shift: names.contains(&"shift"),
            ctrl: names.contains(&"ctrl"),
            alt: names.contains(&"alt"),
            cmd: names.contains(&"cmd"),
        }
    }

    #[test]
    fn the_usual_shortcuts_edit_every_input() {
        let mut text = editor("uptime");
        text.select_all();
        let all = "cmd-a cmd-c cmd-x cmd-v cmd-z cmd-shift-z cmd-left cmd-shift-right alt-left \
                   alt-backspace ctrl-a ctrl-k left shift-left backspace delete home end";
        for keys in all.split_whitespace() {
            assert!(Field::FleetCommand.takes(&key(keys), &text), "{keys}");
            assert!(Field::SshPassword.takes(&key(keys), &text), "{keys}");
        }
        // Those that are for the dialog, the list or the app around it.
        for keys in "up down enter tab escape cmd-w cmd-shift-v cmd-alt-left ctrl-r a".split(' ') {
            assert!(!Field::FleetCommand.takes(&key(keys), &text), "{keys}");
        }
        for keys in ["up", "down", "enter"] {
            assert!(Field::KeyPem.takes(&key(keys), &text), "{keys}");
        }
    }

    #[test]
    fn copying_is_left_to_the_output_when_nothing_is_selected() {
        assert!(!Field::OutputQuery.takes(&key("cmd-c"), &editor("error")));
        assert!(!Field::OutputQuery.takes(&key("cmd-c"), &editor("")));
    }

    #[test]
    fn the_folder_list_keeps_its_arrows() {
        for (keys, text, takes) in [
            ("left", "src", false),
            ("right", "src", false),
            ("shift-left", "src", true),
            ("cmd-left", "src", true),
            ("backspace", "src", true),
            ("backspace", "", false),
        ] {
            let taken = Field::FolderPath.takes(&key(keys), &editor(text));
            assert_eq!(taken, takes, "{keys} in {text:?}");
        }
    }

    #[test]
    fn only_what_fits_gets_into_a_number() {
        assert_eq!(Field::McpPort.admit("23a847", &editor("")), "23847");
        assert_eq!(Field::McpPort.admit("999", &editor("2384")), "9");
        assert_eq!(Field::McpPort.admit("9", &editor("23847")), "");
        assert_eq!(Field::FileMode.admit("0-789 55", &editor("0")), "075");
        assert_eq!(Field::FleetCommand.admit("a 1\nb", &editor("")), "a 1\nb");
        // What is selected makes room.
        let mut port = editor("23847");
        port.select_all();
        assert_eq!(Field::McpPort.admit("22", &port), "22");
    }

    #[test]
    fn home_is_known_where_there_are_paths_and_commands() {
        let key = Field::HostForm(HostFormField::IdentityFile);
        for field in [Field::FolderPath, Field::FleetCommand, key] {
            assert_eq!(field.admit("～", &editor("")), "~", "{field:?}");
            assert_eq!(field.admit("～", &editor("a")), "～", "{field:?}");
        }
        for field in [Field::FileName, Field::FolderName, Field::OutputQuery] {
            assert_eq!(field.admit("～", &editor("")), "～", "{field:?}");
        }
    }

    #[test]
    fn places_survive_dots_and_marks() {
        let text = "密码a\nb";
        assert_eq!(shown(text, false, false), "密码a↵b");
        assert_eq!(shown(text, false, true), text);
        for is_masked in [false, true] {
            let shown = shown(text, is_masked, false);
            let places: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
            for at in places.into_iter().chain([text.len()]) {
                let there = same_place(text, at, &shown);
                assert_eq!(text[..at].chars().count(), shown[..there].chars().count());
                assert_eq!(same_place(&shown, there, text), at);
            }
        }
        // A click can come from a picture of the input that is out of date.
        assert_eq!(same_place("••••", 100, "ab"), 2);
        assert_eq!(same_place("", 3, "ab"), 0);
    }

    #[test]
    fn the_cursor_stays_in_sight() {
        let scroll = |scroll: f32, caret: f32, text_w: f32| {
            let room = px(100.0);
            f32::from(scroll_to_caret(px(scroll), px(caret), px(text_w), room))
        };
        // All of it fits.
        assert_eq!(scroll(0.0, 60.0, 60.0), 0.0);
        // At the end of a long text, and from there back to its start.
        assert_eq!(scroll(0.0, 300.0, 300.0), 201.5);
        assert_eq!(scroll(201.5, 250.0, 300.0), 201.5);
        assert_eq!(scroll(201.5, 150.0, 300.0), 150.0);
        assert_eq!(scroll(150.0, 0.0, 300.0), 0.0);
        // Deleting at the end leaves no gap behind.
        assert_eq!(scroll(201.5, 220.0, 220.0), 121.5);
        assert_eq!(scroll(201.5, 40.0, 40.0), 0.0);
    }
}
