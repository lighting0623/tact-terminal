//! What a right click opens: what can be done with the command under the pointer, with the output
//! around it, with the input line, or with a host or a group in the list. There are buttons that do
//! the same things.

use gpui::{
    AnyElement, Bounds, Context, MouseButton, MouseDownEvent, Pixels, Point, Window, anchored, div,
    point, prelude::*, px,
};
use term_core::{Block, BlockId, ViewportMode};
use term_ssh::{HostProtocol, SSH_CONFIG_GROUP, SshHostGroup, SshHostProfile};
use uuid::Uuid;

use crate::host_picks::{can_be_deleted, can_be_picked};
use crate::modals::{ActiveModal, ConfirmState, WorkspacePage};
use crate::selection::whole_text;
use crate::shortcuts::{KeyCombo, ShortcutAction};
use crate::tab::SplitLayout;
use crate::ui;
use crate::workspace::WorkspaceView;

const ROW_H: f32 = 26.0;
const MIN_W: f32 = 196.0;

/// What was clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Block(BlockId),
    /// Beside the blocks, or a program that has the whole screen.
    Output,
    Input,
    /// By its id.
    Host(String),
    /// By its name.
    Group(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    CopySelection,
    CopyCommand,
    CopyOutput,
    CopyBoth,
    CopyFolder,
    Cut,
    CopyTyped,
    SelectAll,
    Paste,
    RunAgain,
    SwitchToBlocks,
    Find,
    Fold,
    Bookmark,
    /// To this position of the list of blocks.
    ScrollTo(Pixels),
    Clear,
    Split(SplitLayout),
    /// To a host.
    Connect,
    Files,
    ToggleFavorite,
    Edit,
    CopyAddress,
    NewHost,
    NewGroup,
    Tick,
    Delete,
}

impl Action {
    fn keys(self) -> Keys {
        match self {
            Self::CopySelection | Self::CopyTyped => Keys::Of(ShortcutAction::Copy),
            Self::Paste => Keys::Of(ShortcutAction::Paste),
            Self::Find => Keys::Of(ShortcutAction::FilterBlocks),
            Self::Clear => Keys::Of(ShortcutAction::ClearBlocks),
            Self::Split(SplitLayout::Vertical) => Keys::Of(ShortcutAction::SplitVertical),
            Self::Split(_) => Keys::Of(ShortcutAction::SplitHorizontal),
            Self::Cut => Keys::Editing("x"),
            Self::SelectAll => Keys::Editing("a"),
            _ => Keys::None,
        }
    }
}

/// What does the same on the keyboard.
enum Keys {
    None,
    Of(ShortcutAction),
    /// As in every text field.
    Editing(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Line {
    action: Action,
    label: &'static str,
    is_enabled: bool,
}

fn line(action: Action, label: &'static str) -> Line {
    Line {
        action,
        label,
        is_enabled: true,
    }
}

impl Line {
    fn only_if(self, is_enabled: bool) -> Self {
        Self { is_enabled, ..self }
    }
}

type Groups = Vec<Vec<Line>>;

/// `ends` are the positions of the list at which one sees the beginning and the end of the block, if
/// it is too long to see both.
fn block_lines(block: &Block, has_selection: bool, ends: Option<(Pixels, Pixels)>) -> Groups {
    let is_running = block.status.is_running();
    let has_command = !block.command.is_empty();
    let has_output = !block.output_lines_arc().is_empty();
    let mut copy = Vec::new();
    if has_selection {
        copy.push(line(Action::CopySelection, "复制选中内容"));
    }
    copy.extend([
        line(Action::CopyCommand, "复制命令").only_if(has_command),
        line(Action::CopyOutput, "复制输出").only_if(has_output),
        line(Action::CopyBoth, "复制命令和输出").only_if(has_command && has_output),
        line(Action::CopyFolder, "复制目录路径").only_if(!block.cwd.is_empty()),
        line(Action::Paste, "粘贴"),
    ]);

    let find = line(Action::Find, "查找");
    let bookmark = line(
        Action::Bookmark,
        match block.bookmarked {
            true => "取消收藏",
            false => "收藏此块",
        },
    );
    let block_itself = match is_running {
        true => vec![line(Action::SwitchToBlocks, "切换成命令块"), find, bookmark],
        false => vec![
            line(Action::RunAgain, "重新运行").only_if(has_command),
            find,
            line(
                Action::Fold,
                match block.collapsed {
                    true => "展开输出",
                    false => "折叠输出",
                },
            )
            .only_if(has_output),
            bookmark,
        ],
    };

    let mut groups = vec![copy, block_itself];
    if let Some((start, end)) = ends {
        groups.push(vec![
            line(Action::ScrollTo(start), "滚到开头"),
            line(Action::ScrollTo(end), "滚到末尾"),
        ]);
    }
    groups.push(vec![line(Action::Clear, "清空输出")]);
    groups.push(split_lines());
    groups
}

fn output_lines(mode: ViewportMode, has_selection: bool, has_blocks: bool) -> Groups {
    let mut text = Vec::new();
    if has_selection {
        text.push(line(Action::CopySelection, "复制选中内容"));
    }
    text.push(line(Action::Paste, "粘贴"));
    if mode != ViewportMode::AltScreen {
        text.push(line(Action::Find, "查找"));
    }
    let mut groups = vec![text];
    if mode == ViewportMode::Blocks {
        groups.push(vec![line(Action::Clear, "清空输出").only_if(has_blocks)]);
    }
    groups.push(split_lines());
    groups
}

fn input_lines(has_selection: bool, has_text: bool) -> Groups {
    vec![vec![
        line(Action::Cut, "剪切").only_if(has_selection),
        line(Action::CopyTyped, "复制").only_if(has_selection),
        line(Action::Paste, "粘贴"),
        line(Action::SelectAll, "全选").only_if(has_text),
    ]]
}

/// How a host is seen in the list.
#[derive(Clone, Copy, Debug, Default)]
struct HostInList {
    is_rdp: bool,
    /// Not one from `~/.ssh/config`.
    is_own: bool,
    /// Where hosts can be ticked.
    is_on_page: bool,
    is_ticked: bool,
    is_favorite: bool,
}

fn host_lines(host: HostInList) -> Groups {
    if host.is_ticked {
        // It is about all that are ticked.
        return vec![
            vec![line(Action::Tick, "取消选中")],
            vec![line(Action::Delete, "删除选中的")],
        ];
    }
    let fav_label = match host.is_favorite {
        true => "取消收藏",
        false => "加入收藏",
    };
    let mut groups = vec![vec![
        line(Action::Connect, "连接"),
        line(Action::Files, "SFTP 文件").only_if(!host.is_rdp),
        line(Action::ToggleFavorite, fav_label),
        line(Action::Edit, "编辑"),
        line(Action::CopyAddress, "复制地址"),
    ]];
    if host.is_on_page {
        groups.push(vec![line(Action::Tick, "选中").only_if(host.is_own)]);
    }
    groups.push(vec![line(Action::Delete, "删除主机").only_if(host.is_own)]);
    groups
}

fn group_lines(name: &str, is_on_page: bool) -> Groups {
    let mut groups = vec![vec![
        line(Action::NewHost, "新建主机"),
        line(Action::NewGroup, "新建子分组"),
    ]];
    if is_on_page {
        groups.push(vec![line(Action::Tick, "选中")]);
    }
    let delete = line(Action::Delete, "删除分组");
    groups.push(vec![delete.only_if(can_be_deleted(name))]);
    groups
}

fn split_lines() -> Vec<Line> {
    vec![
        line(Action::Split(SplitLayout::Horizontal), "左右分屏"),
        line(Action::Split(SplitLayout::Vertical), "上下分屏"),
    ]
}

pub struct ContextMenu {
    /// Where the pointer was.
    at: Point<Pixels>,
    page: WorkspacePage,
    /// The one that it belongs to, if it is about something in the terminal.
    pane: Option<Uuid>,
    target: Target,
    /// As they were when it was opened: nothing may change places under the pointer.
    groups: Groups,
    /// Counted through all groups.
    chosen: Option<usize>,
}

impl ContextMenu {
    fn lines(&self) -> impl Iterator<Item = &Line> {
        self.groups.iter().flatten()
    }

    /// To the next one that can be chosen, and from the last one back to the first.
    fn step(&mut self, forward: bool) {
        let count = self.lines().count();
        let way = if forward { 1 } else { count - 1 };
        let before = match forward {
            true => count - 1,
            false => 0,
        };
        let from = self.chosen.unwrap_or(before);
        let on_the_way = (1..=count).map(|n| (from + n * way) % count);
        let enabled: Vec<bool> = self.lines().map(|line| line.is_enabled).collect();
        self.chosen = on_the_way.into_iter().find(|&i| enabled[i]);
    }
}

impl WorkspaceView {
    /// A right click on a block, which is at `bounds` in the window.
    pub(crate) fn open_block_menu(
        &mut self,
        id: BlockId,
        bounds: Bounds<Pixels>,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.active_tab() else {
            return;
        };
        let Some(block) = pane.session.block(id) else {
            return;
        };
        let view = pane.scroll_handle.bounds();
        let now = pane.scroll_handle.offset().y;
        let ends = (bounds.size.height > view.size.height).then(|| {
            (
                now + view.top() - bounds.top(),
                now + view.bottom() - bounds.bottom(),
            )
        });
        let has_selection = self.selected_output().is_some();
        let groups = block_lines(&block, has_selection, ends);
        self.open_context_menu(Target::Block(id), groups, ev, cx);
    }

    /// A right click on output that belongs to no block.
    pub(crate) fn open_output_menu(
        &mut self,
        ev: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.active_tab() else {
            return;
        };
        let groups = output_lines(
            pane.session.viewport_mode(),
            self.selected_output().is_some(),
            pane.session.last_command().is_some(),
        );
        self.open_context_menu(Target::Output, groups, ev, cx);
    }

    pub(crate) fn open_input_menu(
        &mut self,
        ev: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.type_into_terminal(cx);
        let Some(pane) = self.active_tab() else {
            return;
        };
        let groups = input_lines(
            pane.editor.selected_text().is_some(),
            !pane.editor.is_empty(),
        );
        self.open_context_menu(Target::Input, groups, ev, cx);
    }

    /// A right click on a host in the list.
    pub(crate) fn open_host_menu(
        &mut self,
        host: &SshHostProfile,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let is_on_page = self.page == WorkspacePage::SshManager;
        let groups = host_lines(HostInList {
            is_rdp: host.protocol == HostProtocol::Rdp,
            is_own: can_be_picked(host),
            is_on_page,
            is_ticked: self.is_picking() && self.ssh_manager.picks.has(&host.id),
            is_favorite: host.favorite,
        });
        self.open_context_menu(Target::Host(host.id.clone()), groups, ev, cx);
    }

    /// A right click on a group in the list of hosts.
    pub(crate) fn open_group_menu(
        &mut self,
        group: &SshHostGroup,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        // Nothing of that can be done with what stands in a file of somebody else.
        if group.name == SSH_CONFIG_GROUP {
            return;
        }
        let is_on_page = self.page == WorkspacePage::SshManager;
        let groups = group_lines(&group.name, is_on_page);
        self.open_context_menu(Target::Group(group.name.clone()), groups, ev, cx);
    }

    fn open_context_menu(
        &mut self,
        target: Target,
        groups: Groups,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let pane = match target {
            Target::Host(_) | Target::Group(_) => None,
            Target::Block(_) | Target::Output | Target::Input => {
                self.active_tab().map(|pane| pane.id)
            }
        };
        self.context_menu = Some(ContextMenu {
            at: ev.position,
            page: self.page,
            pane,
            target,
            groups,
            chosen: None,
        });
        cx.stop_propagation();
        cx.notify();
    }

    /// To be called before each frame. The menu does not outlive what it is about.
    pub(crate) fn tidy_context_menu(&mut self) {
        let is_in_place = |menu: &ContextMenu| {
            let in_front = || self.active_tab().map(|pane| pane.id);
            self.page == menu.page
                && matches!(self.modal, ActiveModal::None)
                && (menu.pane.is_none() || menu.pane == in_front())
        };
        if !self.context_menu.as_ref().is_some_and(is_in_place) {
            self.context_menu = None;
        }
    }

    pub(crate) fn has_context_menu(&self, pane: Uuid, block: BlockId) -> bool {
        let menu = self.context_menu.as_ref();
        menu.is_some_and(|menu| menu.pane == Some(pane) && menu.target == Target::Block(block))
    }

    /// Whether the menu is open for this host.
    pub(crate) fn has_host_menu(&self, id: &str) -> bool {
        let target = self.context_menu.as_ref().map(|menu| &menu.target);
        matches!(target, Some(Target::Host(host)) if host == id)
    }

    /// Whether a key was meant for the menu. Any other one closes it, and does what it always does.
    pub(crate) fn key_in_context_menu(
        &mut self,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = &mut self.context_menu else {
            return false;
        };
        cx.notify();
        match keystroke.key.as_str() {
            _ if keystroke.modifiers.modified() => {}
            "escape" => {
                self.context_menu = None;
                return true;
            }
            "enter" => {
                let chosen = menu.chosen.and_then(|i| menu.lines().nth(i));
                match chosen.map(|line| line.action) {
                    Some(action) => self.choose_in_context_menu(action, cx),
                    None => self.context_menu = None,
                }
                return true;
            }
            "up" | "down" => {
                menu.step(keystroke.key == "down");
                return true;
            }
            _ => {}
        }
        self.context_menu = None;
        false
    }

    fn choose_in_context_menu(&mut self, action: Action, cx: &mut Context<Self>) {
        if let Some(menu) = self.context_menu.take() {
            self.act(action, menu.target, cx);
            cx.notify();
        }
    }

    /// For the menu as well as for the buttons of a block.
    pub(crate) fn act(&mut self, action: Action, target: Target, cx: &mut Context<Self>) {
        let block = match target {
            Target::Host(id) => return self.act_on_host(action, &id, cx),
            Target::Group(name) => return self.act_on_group(action, &name, cx),
            Target::Block(id) => Some(id),
            Target::Output | Target::Input => None,
        };
        let Some(pane) = self.active_tab_mut() else {
            return;
        };
        let block = block.and_then(|id| pane.session.block(id));
        match (action, block) {
            (Action::CopyCommand, Some(block)) => {
                self.copy_text(block.command, "已复制命令", cx);
            }
            (Action::CopyOutput, Some(block)) => match whole_text(&block.output_lines_arc()) {
                text if text.is_empty() => self.show_toast("这条命令没有输出", cx),
                text => self.copy_text(text, "已复制输出", cx),
            },
            (Action::CopyBoth, Some(block)) => {
                let output = whole_text(&block.output_lines_arc());
                let text = format!("{}\n{output}", block.command);
                self.copy_text(text, "已复制命令和输出", cx);
            }
            (Action::CopyFolder, Some(block)) => {
                self.copy_text(block.cwd, "已复制目录路径", cx);
            }
            (Action::RunAgain, Some(block)) => self.rerun_command(block.command, cx),
            (Action::Fold, Some(block)) => self.toggle_block_collapsed(block.id, cx),
            (Action::Bookmark, Some(block)) => self.toggle_block_bookmark(block.id, cx),
            // A prompt would take it for a command.
            (Action::SwitchToBlocks, Some(block)) if !block.status.is_running() => {}
            (Action::SwitchToBlocks, _) => self.request_blocks(cx),
            (Action::CopySelection, _) => {
                self.copy_output_selection(cx);
            }
            (Action::CopyTyped, _) => {
                if let Some(text) = pane.editor.selected_text().map(str::to_string) {
                    self.copy_text(text, "已复制选中文本", cx);
                }
            }
            (Action::Cut, _) => {
                if let Some(text) = pane.editor.selected_text().map(str::to_string) {
                    // It takes away what is selected.
                    pane.editor.backspace();
                    self.copy_text(text, "已剪切选中文本", cx);
                    self.update_autosuggestion_and_completions(cx);
                }
            }
            (Action::SelectAll, _) => pane.editor.select_all(),
            (Action::Paste, _) => {
                self.type_into_terminal(cx);
                self.paste(cx);
            }
            (Action::Find, _) => self.open_find(cx),
            (Action::ScrollTo(y), _) => {
                let x = pane.scroll_handle.offset().x;
                pane.scroll_handle.set_offset(point(x, y));
            }
            (Action::Clear, _) => pane.session.clear_blocks(),
            (Action::Split(layout), _) => self.split_active_tab(layout, cx),
            // These are about hosts and groups.
            (
                Action::Connect
                | Action::Files
                | Action::ToggleFavorite
                | Action::Edit
                | Action::CopyAddress
                | Action::NewHost
                | Action::NewGroup
                | Action::Tick
                | Action::Delete,
                _,
            ) => {}
            // The block is gone.
            (_, None) => {}
        }
        cx.notify();
    }

    fn act_on_host(&mut self, action: Action, id: &str, cx: &mut Context<Self>) {
        let hosts = self.host_store.read().all_hosts();
        let Some(host) = hosts.into_iter().find(|host| host.id == id) else {
            return;
        };
        match action {
            Action::Connect => self.connect_from_page(host, cx),
            Action::Files => self.open_files_of(host, cx),
            Action::ToggleFavorite => self.toggle_host_favorite(&host.id, cx),
            Action::Edit => self.open_ssh_manager_page(Some(host), cx),
            Action::CopyAddress => self.copy_text(host.host, "已复制地址", cx),
            Action::Tick => self.toggle_pick(&host, cx),
            Action::Delete if self.is_picking() && self.ssh_manager.picks.has(id) => {
                self.ask_to_delete_picked(cx);
            }
            Action::Delete => self.ask_first(ConfirmState::hosts(&[host], &[]), cx),
            _ => {}
        }
    }

    fn act_on_group(&mut self, action: Action, name: &str, cx: &mut Context<Self>) {
        match action {
            Action::NewHost => self.new_host_in_group(name, cx),
            Action::NewGroup => {
                // The form for it is in the list of hosts.
                if !self.hosts_sidebar_shown() {
                    self.open_ssh_manager_page(None, cx);
                }
                self.new_group_below(name, cx);
            }
            Action::Tick => self.toggle_picked_group(name, cx),
            Action::Delete => self.ask_to_delete_group(name, cx),
            _ => {}
        }
    }

    /// The keys go to the terminal again, and not to the search or to an input beside it.
    fn type_into_terminal(&mut self, cx: &mut Context<Self>) {
        self.leave_side_inputs(cx);
        if let Some(pane) = self.active_tab_mut() {
            pane.filter_active = false;
        }
    }

    pub(crate) fn render_context_menu(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let menu = self.context_menu.as_ref()?;
        let mut rows = Vec::new();
        let mut index = 0;
        for group in &menu.groups {
            if index > 0 {
                rows.push(ui::menu_divider(self.theme).into_any_element());
            }
            for line in group {
                rows.push(self.render_context_line(index, *line, menu.chosen, cx));
                index += 1;
            }
        }
        let card = ui::menu(self.theme)
            .id("context-menu")
            .occlude()
            .min_w(px(MIN_W))
            .max_h(px(self.window_h))
            .overflow_y_scroll()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            // In a low window the lines must not get lower, but be scrolled.
            .child(div().flex_shrink_0().children(rows));
        Some(
            div()
                .id("context-menu-ground")
                .absolute()
                .inset_0()
                .cursor_default()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_any_mouse_down(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.context_menu = None;
                    cx.notify();
                    // A right click opens the menu of what is there. Any other only closes this one.
                    if ev.button != MouseButton::Right {
                        cx.stop_propagation();
                    }
                }))
                .child(anchored().position(menu.at).child(card)),
        )
    }

    fn render_context_line(
        &self,
        index: usize,
        line: Line,
        chosen: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let combo = match line.action.keys() {
            Keys::None => None,
            Keys::Of(action) => self.settings.shortcuts.get(action),
            Keys::Editing(key) if cfg!(target_os = "macos") => Some(KeyCombo::cmd(key)),
            Keys::Editing(key) => Some(KeyCombo::ctrl(key)),
        };
        div()
            .id(("context-line", index))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(28.0))
            .h(px(ROW_H))
            .px(px(10.0))
            .rounded(ui::CONTROL_RADIUS)
            .text_size(px(12.0))
            .child(line.label)
            .children(combo.map(|combo| {
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(combo.compact_label())
            }))
            .map(|el| match line.is_enabled {
                false => el.text_color(theme.text_muted).into_any_element(),
                true => el
                    .text_color(theme.text_primary)
                    .cursor_pointer()
                    .when(chosen == Some(index), |el| el.bg(theme.hover_bg))
                    .on_hover(cx.listener(move |this, is_here: &bool, _, cx| {
                        if let Some(menu) = &mut this.context_menu {
                            match is_here {
                                true => menu.chosen = Some(index),
                                false if menu.chosen == Some(index) => menu.chosen = None,
                                false => {}
                            }
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.choose_in_context_menu(line.action, cx);
                        }),
                    )
                    .into_any_element(),
            })
    }
}

#[cfg(test)]
mod tests {
    use term_core::TerminalEngine;

    use super::*;

    fn finished(output: &str) -> Block {
        let mut engine = TerminalEngine::new(80, 24, "local");
        engine.push_synthetic_block("ls".into(), "/etc".into(), output, 0, 5);
        engine.blocks()[0].snapshot()
    }

    fn running(command: &str) -> Block {
        let (id, folder) = (BlockId(1), "/etc".to_string());
        let (user, host) = (String::new(), String::new());
        Block::new(id, command.into(), folder, user, host, None, false, 80, 24)
    }

    fn enabled(lines: &[Line]) -> Vec<&'static str> {
        let enabled = lines.iter().filter(|line| line.is_enabled);
        enabled.map(|line| line.label).collect()
    }

    #[test]
    fn only_what_there_is_can_be_copied() {
        let copy = |block: &Block, has_selection| {
            let groups = block_lines(block, has_selection, None);
            enabled(&groups[0])
        };
        let whole = [
            "复制命令",
            "复制输出",
            "复制命令和输出",
            "复制目录路径",
            "粘贴",
        ];
        assert_eq!(copy(&finished("hosts\npasswd"), false), whole);
        let with_selection = copy(&finished("hosts\npasswd"), true);
        assert_eq!(with_selection[0], "复制选中内容");
        assert_eq!(with_selection[1..], whole);

        let no_output = ["复制命令", "复制目录路径", "粘贴"];
        assert_eq!(copy(&finished(""), false), no_output);
        assert_eq!(copy(&running("cat"), false), no_output);
        assert_eq!(copy(&running(""), false), ["复制目录路径", "粘贴"]);
    }

    #[test]
    fn what_is_done_with_a_block_depends_on_its_state() {
        let own = |block: &Block| enabled(&block_lines(block, false, None)[1]);
        let mut block = finished("hosts");
        assert_eq!(own(&block), ["重新运行", "查找", "折叠输出", "收藏此块"]);
        (block.collapsed, block.bookmarked) = (true, true);
        assert_eq!(own(&block), ["重新运行", "查找", "展开输出", "取消收藏"]);
        assert_eq!(own(&finished("")), ["重新运行", "查找", "收藏此块"]);
        assert_eq!(own(&running("ssh a")), ["切换成命令块", "查找", "收藏此块"]);
    }

    #[test]
    fn a_program_with_the_whole_screen_has_nothing_to_search_or_clear() {
        let labels = |mode| enabled(&output_lines(mode, false, true).concat());
        let split = ["左右分屏", "上下分屏"];
        assert_eq!(labels(ViewportMode::AltScreen)[..1], ["粘贴"]);
        assert_eq!(labels(ViewportMode::AltScreen)[1..], split);
        assert_eq!(labels(ViewportMode::Classic)[..2], ["粘贴", "查找"]);
        assert_eq!(labels(ViewportMode::Classic)[2..], split);
        assert_eq!(labels(ViewportMode::Blocks)[2], "清空输出");
    }

    #[test]
    fn only_own_hosts_and_groups_can_be_deleted() {
        let labels = |groups: Groups| enabled(&groups.concat());
        let host = HostInList {
            is_own: true,
            is_on_page: true,
            ..HostInList::default()
        };
        let all = [
            "连接",
            "SFTP 文件",
            "加入收藏",
            "编辑",
            "复制地址",
            "选中",
            "删除主机",
        ];
        assert_eq!(labels(host_lines(host)), all);
        let from_config = HostInList {
            is_own: false,
            ..host
        };
        assert_eq!(labels(host_lines(from_config)), all[..5]);
        // Beside the terminal nothing can be ticked.
        let beside = HostInList {
            is_rdp: true,
            is_on_page: false,
            is_favorite: true,
            ..host
        };
        let expected = ["连接", "取消收藏", "编辑", "复制地址", "删除主机"];
        assert_eq!(labels(host_lines(beside)), expected);
        let ticked = HostInList {
            is_ticked: true,
            ..host
        };
        assert_eq!(labels(host_lines(ticked)), ["取消选中", "删除选中的"]);

        let all = ["新建主机", "新建子分组", "选中", "删除分组"];
        assert_eq!(labels(group_lines("机房", true)), all);
        assert_eq!(labels(group_lines("默认分组", true)), all[..3]);
        let beside = ["新建主机", "新建子分组", "删除分组"];
        assert_eq!(labels(group_lines("机房", false)), beside);
    }

    #[test]
    fn the_arrows_pass_over_what_cannot_be_chosen() {
        let mut menu = ContextMenu {
            at: Point::default(),
            page: WorkspacePage::Terminal,
            pane: None,
            target: Target::Input,
            // Nothing is selected: there is nothing to cut or to copy.
            groups: input_lines(false, true),
            chosen: None,
        };
        let mut step = |forward| {
            menu.step(forward);
            menu.chosen
        };
        assert_eq!(step(false), Some(3));
        assert_eq!(step(true), Some(2));
        assert_eq!(step(true), Some(3));
        assert_eq!(step(false), Some(2));
        assert_eq!(step(false), Some(3));
    }

    #[test]
    fn the_first_arrow_down_goes_to_the_first_line() {
        let mut menu = ContextMenu {
            at: Point::default(),
            page: WorkspacePage::Terminal,
            pane: None,
            target: Target::Input,
            groups: input_lines(true, true),
            chosen: None,
        };
        menu.step(true);
        assert_eq!(menu.chosen, Some(0));
    }
}
