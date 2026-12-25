//! The folder switcher that opens from the path above the input line, for local and remote sessions.
//! It is worked like the completion list: Tab goes through the rows and Space takes the selected one.

use std::sync::Arc;

use gpui::{
    Animation, AnimationExt, Context, IntoElement, Keystroke, MouseButton, div, prelude::*, px,
};
use term_completer::paths::{
    is_windows_path, join_path, parent_path, path_below, separator_of, short_path, split_root,
};
use term_completer::{Dialect, entries_of, leads_to_dir};
use term_core::ViewportMode;
use term_editor::InputEditor;
use term_ssh::expand_tilde_path;

use crate::icons::{Icons, icon, make_tooltip};
use crate::popover::{self, ListWindow};
use crate::text_field::Field;
use crate::ui;
use crate::workspace::{UiEvent, WorkspaceView};

/// Folders visited lately that are offered before anything has been typed.
const MAX_RECENT: usize = 3;

#[derive(Clone, Debug, Default)]
pub struct DirPopover {
    pub open: bool,
    /// The folder being looked at.
    pub path: String,
    /// The folders in it.
    entries: Vec<String>,
    loading: bool,
    error: Option<String>,
    /// What has been typed to find a folder.
    pub typed: String,
    selected: Option<usize>,
    window: ListWindow,
    /// Where the session was when this was opened, its home, and where it has been lately.
    cwd: String,
    home: String,
    recent: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    name: String,
    target: String,
    recent: bool,
}

/// What a key leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Act {
    /// Nothing but a new look.
    Redraw,
    /// Look into this folder.
    Browse(String),
    /// Take the session there.
    Switch(String),
    Close,
}

impl DirPopover {
    fn rows(&self) -> Vec<Row> {
        let typed = self.typed.trim().to_lowercase();
        // Recent folders belong to the place one starts from, not to every folder one looks into.
        let recent = self
            .recent
            .iter()
            .filter(|dir| self.path == self.cwd && **dir != self.cwd)
            .map(|dir| Row {
                name: self.short(dir),
                target: dir.clone(),
                recent: true,
            });
        let here = self.entries.iter().map(|name| Row {
            name: name.clone(),
            target: join_path(&self.path, name),
            recent: false,
        });
        if typed.is_empty() {
            return recent
                .take(MAX_RECENT)
                .chain(here.filter(|row| !row.name.starts_with('.')))
                .collect();
        }
        let mut rows: Vec<Row> = here
            .chain(recent)
            .filter(|row| row.name.to_lowercase().contains(&typed))
            .collect();
        // Names that start with what has been typed come first.
        rows.sort_by_key(|row| {
            let last = row.name.rsplit(self.slash()).next().unwrap_or(&row.name);
            !last.to_lowercase().starts_with(&typed)
        });
        rows
    }

    fn short(&self, path: &str) -> String {
        short_path(path, &self.home)
    }

    /// What stands between the folders here.
    fn slash(&self) -> char {
        separator_of(&self.path)
    }

    /// Where every way here begins. On Windows that is the drive.
    fn root(&self) -> String {
        let (root, _) = split_root(&self.path);
        if root.is_empty() { "/".into() } else { root }
    }

    fn step(&mut self, back: bool) -> Act {
        let count = self.rows().len();
        if count > 0 {
            let idx = match (self.selected, back) {
                (None, false) => 0,
                (None, true) => count - 1,
                (Some(idx), false) => (idx + 1) % count,
                (Some(idx), true) => (idx + count - 1) % count,
            };
            self.selected = Some(idx);
            self.window.reveal(idx);
        }
        Act::Redraw
    }

    fn selected_target(&self) -> Option<String> {
        self.rows()
            .into_iter()
            .nth(self.selected?)
            .map(|r| r.target)
    }

    fn parent(&self) -> Act {
        parent_path(&self.path).map_or(Act::Redraw, Act::Browse)
    }

    /// The folder that has been typed out rather than picked. It may be anywhere.
    fn typed_target(&self) -> String {
        let typed = self.typed.trim();
        match typed {
            ".." => return parent_path(&self.path).unwrap_or_else(|| self.root()),
            "." => return self.path.clone(),
            "~" => return typed.to_string(),
            _ => {}
        }
        if self.slash() == '\\' {
            let slashes = ['/', '\\'];
            if is_windows_path(typed) {
                let (drive, rest) = split_root(typed);
                return join_path(&drive, rest);
            }
            if let Some(rest) = typed.strip_prefix(slashes) {
                return join_path(&self.root(), rest);
            }
            if let Some(rest) = typed
                .strip_prefix('~')
                .and_then(|t| t.strip_prefix(slashes))
            {
                return join_path(&self.home, rest);
            }
        } else if typed.starts_with(['/', '~']) {
            return typed.to_string();
        }
        join_path(&self.path, typed)
    }

    fn enter(&self) -> Act {
        if let Some(target) = self.selected_target() {
            return Act::Switch(target);
        }
        if self.typed.trim().is_empty() {
            return if self.path == self.cwd {
                Act::Close
            } else {
                Act::Switch(self.path.clone())
            };
        }
        if !self.typed.trim().starts_with(['/', '~', '.'])
            && let Some(first) = self.rows().into_iter().next()
        {
            return Act::Switch(first.target);
        }
        Act::Switch(self.typed_target())
    }

    fn key(&mut self, key: &str, shift: bool) -> Option<Act> {
        Some(match key {
            "tab" => self.step(shift),
            "down" => self.step(false),
            "up" => self.step(true),
            "right" => self.selected_target().map_or(Act::Redraw, Act::Browse),
            "left" => self.parent(),
            "backspace" if self.typed.is_empty() => self.parent(),
            "enter" => self.enter(),
            "escape" => Act::Close,
            _ => return None,
        })
    }

    /// What typing `text` does instead of adding it to the input, if anything.
    fn typed_key(&mut self, text: &str) -> Option<Act> {
        let is_slash = text == "/" || text == self.slash().to_string();
        Some(match text {
            " " if self.selected.is_some() => self.enter(),
            _ if !is_slash => return None,
            _ if self.selected.is_some() => self.selected_target().map_or(Act::Redraw, Act::Browse),
            // A path is followed while it is being typed.
            _ if self.typed.is_empty() => Act::Browse(self.root()),
            _ if self.typed.trim() == "~" => Act::Browse(self.home.clone()),
            _ => Act::Browse(self.typed_target()),
        })
    }

    fn typed_on(&mut self) -> Act {
        self.selected = None;
        self.window = ListWindow::default();
        Act::Redraw
    }

    /// The way to the folder being looked at as (name, full path). When it gets longer than about
    /// `max_chars`, the first of the names are left out, which the flag tells.
    fn crumbs(&self, max_chars: usize) -> (Vec<(String, String)>, bool) {
        let slash = self.slash();
        let short = self.short(&self.path);
        let (root, rest) = match short.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with(slash) => {
                (("~".to_string(), self.home.clone()), rest)
            }
            _ => ((self.root(), self.root()), split_root(&short).1),
        };
        let mut full = root.1.clone();
        let mut names: Vec<(String, String)> = rest
            .split(slash)
            .filter(|name| !name.is_empty())
            .map(|name| {
                full = join_path(&full, name);
                (name.to_string(), full.clone())
            })
            .collect();
        let mut room = max_chars;
        let kept = names
            .iter()
            .rev()
            .take_while(|(name, _)| {
                let needed = name
                    .chars()
                    .map(|c| 1 + usize::from(!c.is_ascii()))
                    .sum::<usize>()
                    + 2;
                let fits = needed <= room;
                room = room.saturating_sub(needed);
                fits
            })
            .count()
            .max(1);
        let cut = names.len().saturating_sub(kept);
        names.drain(..cut);
        names.insert(0, root);
        (names, cut > 0)
    }
}

/// The command that takes a shell from `cwd` to `target`, as short as one would type it. Without a
/// `cwd` it does not rely on where the shell is.
fn cd_command(target: &str, cwd: Option<&str>, home: &str, dialect: Dialect) -> String {
    let slash = dialect.slash_in(target);
    let below = |base: &str| -> Option<String> {
        let rest = path_below(target, base).filter(|rest| !rest.is_empty())?;
        let rest = match is_windows_path(target) {
            true => rest.replace(['/', '\\'], &slash.to_string()),
            false => rest.to_string(),
        };
        // From the root, the whole path is as short.
        let is_root = split_root(base).1.is_empty();
        (!is_root).then(|| dialect.escape(&rest))
    };
    let is_home = target == home || target == "~";
    let whole = dialect.escape_path(target);
    match dialect {
        // It has no `~`, and stays on the drive it is on unless it is told otherwise.
        Dialect::Cmd if target == "~" => format!("cd /d {}", dialect.escape(home)),
        Dialect::Cmd => format!("cd /d {whole}"),
        // What is home for Windows is not where a Linux in it has its own.
        Dialect::Wsl if target != "~" => format!("cd {whole}"),
        // It looks for one of the characters in brackets otherwise.
        Dialect::PowerShell if target.contains(['[', ']']) => format!("cd -LiteralPath {whole}"),
        _ if is_home => "cd ~".to_string(),
        _ => {
            if let Some(rest) = cwd.and_then(below) {
                // The `./` keeps `CDPATH` and names that start with a dash from getting in the way.
                format!("cd .{slash}{rest}")
            } else if let Some(rest) = below(home) {
                format!("cd ~{slash}{rest}")
            } else {
                format!("cd {whole}")
            }
        }
    }
}

impl WorkspaceView {
    pub fn toggle_dir_switcher_popover(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.dir_popover.open {
            tab.dir_popover = DirPopover::default();
            cx.notify();
            return;
        }
        let cwd = tab.session.cwd();
        tab.git_popover_open = false;
        tab.completion.hide();
        tab.dir_popover = DirPopover {
            open: true,
            cwd: cwd.clone(),
            home: tab.session.completion_env().home_dir(),
            recent: tab.recent_dirs.clone(),
            ..DirPopover::default()
        };
        self.browse_dir_popover_path(cwd, cx);
    }

    fn browse_dir_popover_path(&mut self, path: String, cx: &mut Context<Self>) {
        let ui_tx = self.ui_tx.clone();
        let rt = self.rt.clone();
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let path = if path.trim().is_empty() {
            "/".to_string()
        } else {
            path
        };
        let pop = &mut tab.dir_popover;
        pop.path = path.clone();
        pop.typed.clear();
        pop.typed_on();
        pop.entries.clear();
        pop.error = None;

        if tab.session.is_ssh() || tab.session.dialect() == Dialect::Wsl {
            tab.dir_popover.loading = true;
            let session = Arc::clone(&tab.session);
            rt.spawn(async move {
                let entries = session
                    .completion_env()
                    .list_dir(&path)
                    .await
                    .map(|list| {
                        list.into_iter()
                            .filter(|e| e.is_dir && e.name != "." && e.name != "..")
                            .map(|e| e.name)
                            .collect()
                    })
                    .map_err(|e| e.to_string());
                let _ = ui_tx.send(UiEvent::DirPopoverListed {
                    session_id: session.id,
                    path,
                    entries,
                });
            });
        } else {
            let entries = entries_of(&expand_tilde_path(&path))
                .map(|entries| {
                    entries
                        .filter(leads_to_dir)
                        .filter_map(|e| e.file_name().into_string().ok())
                        .collect()
                })
                .map_err(|e| e.to_string());
            tab.dir_popover.listed(&path, entries);
        }
        cx.notify();
    }

    pub fn switch_active_tab_dir(&mut self, target: String, cx: &mut Context<Self>) {
        let target = target.trim();
        if target.is_empty() {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        tab.dir_popover = DirPopover::default();
        tab.record_recent_dir(target);
        // Without block mode nobody tells where the shell is.
        let raw = tab.session.viewport_mode() == ViewportMode::Classic;
        let cwd = tab.session.cwd();
        let home = tab.session.completion_env().home_dir();
        let dialect = tab.session.dialect();
        let cmd = cd_command(target, (!raw).then_some(cwd.as_str()), &home, dialect);
        if raw {
            let _ = tab.session.write_raw(format!("{cmd}\r").as_bytes());
            cx.notify();
        } else {
            self.rerun_command(cmd, cx);
        }
    }

    fn act_on_dir_popover(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::Redraw => {}
            Act::Browse(path) => self.browse_dir_popover_path(path, cx),
            Act::Switch(path) => self.switch_active_tab_dir(path, cx),
            Act::Close => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.dir_popover = DirPopover::default();
                }
            }
        }
        cx.notify();
    }

    /// Keys while the folder switcher is open. Returns whether the key was meant for it.
    pub fn handle_dir_popover_key(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.active_tab_mut().filter(|t| t.dir_popover.open) else {
            return false;
        };
        if ks.modifiers.platform {
            return false;
        }
        let act = tab.dir_popover.key(&ks.key, ks.modifiers.shift);
        let Some(act) = act else {
            return false;
        };
        self.ime_marked_text = None;
        self.act_on_dir_popover(act, cx);
        true
    }

    /// Typing that goes to a folder instead of into the input. Returns whether `text` was that.
    pub fn type_way_in_dir_popover(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.sync_text_field() != Some(Field::FolderPath) {
            return false;
        }
        if self.text_field.is_all_selected(Field::FolderPath) {
            self.edit_field(Field::FolderPath, InputEditor::backspace, cx);
        }
        if !self.text_field.is_at_end() {
            return false;
        }
        let act = self
            .active_tab_mut()
            .and_then(|tab| tab.dir_popover.typed_key(text));
        let Some(act) = act else {
            return false;
        };
        self.act_on_dir_popover(act, cx);
        true
    }

    /// The text in the input is another one now.
    pub fn dir_popover_typed(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut() {
            let act = tab.dir_popover.typed_on();
            self.act_on_dir_popover(act, cx);
        }
    }

    pub fn render_dir_popover(
        &self,
        bottom: f32,
        width: f32,
        max_h: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        const INPUT_H: f32 = 32.0;
        let theme = self.theme;
        let mono = self.settings.font_family.clone();
        let (pop, is_ssh) = self.active_tab().map_or_else(Default::default, |tab| {
            (tab.dir_popover.clone(), tab.session.is_ssh())
        });
        let rows = pop.rows();
        let count = rows.len();
        let list_h = max_h - popover::HEADER_H - INPUT_H - popover::FOOTER_H;
        let shown = popover::fit_rows(pop.window.rows(count), pop.selected, list_h);
        let elsewhere = pop.path != pop.cwd;

        // Where one is looking, each part of the way being a link.
        let (crumbs, cut) = pop.crumbs(((width - 170.0) / 7.2) as usize);
        let from_home = crumbs[0].0 == "~";
        let slash = pop.slash();
        let crumbs = crumbs.into_iter().enumerate().map(|(idx, (name, full))| {
            // The root is a slash of its own.
            let between = match (idx, from_home, cut) {
                (0, ..) | (1, false, false) => String::new(),
                (1, false, true) => format!("…{slash}"),
                (1, true, true) => format!("{slash}…{slash}"),
                _ => slash.to_string(),
            };
            div()
                .flex()
                .items_center()
                .min_w_0()
                .child(div().flex_shrink_0().child(between))
                .child(
                    div()
                        .id(("dir-crumb", idx))
                        .min_w_0()
                        .truncate()
                        .px(px(3.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_color(theme.text_command)
                        .hover(move |s| s.bg(theme.hover_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.browse_dir_popover_path(full.clone(), cx);
                            }),
                        )
                        .child(name),
                )
        });
        let parent = parent_path(&pop.path);
        let (home, here, refresh) = (pop.home.clone(), pop.path.clone(), pop.path.clone());
        let header = popover::header(theme, Icons::FOLDER, theme.accent_warp)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .min_w_0()
                    .overflow_hidden()
                    .font_family(mono.clone())
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .children(crumbs),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(2.0))
                    .when(elsewhere, |el| {
                        el.child(
                            ui::row_action(
                                theme,
                                "dir-pop-here",
                                "切换到这里",
                                cx.listener(move |this, _, _, cx| {
                                    this.switch_active_tab_dir(here.clone(), cx);
                                }),
                            )
                            .mr_1(),
                        )
                    })
                    .when_some(parent, |el, parent| {
                        el.child(ui::icon_btn(
                            theme,
                            "dir-pop-up",
                            Icons::FOLDER_UP,
                            "上级目录 (←)",
                            false,
                            cx.listener(move |this, _, _, cx| {
                                this.browse_dir_popover_path(parent.clone(), cx);
                            }),
                        ))
                    })
                    .child(ui::icon_btn(
                        theme,
                        "dir-pop-home",
                        Icons::HOME,
                        "主目录",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.browse_dir_popover_path(home.clone(), cx);
                        }),
                    ))
                    .child(ui::icon_btn(
                        theme,
                        "dir-pop-refresh",
                        Icons::REFRESH,
                        "重新读取",
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.browse_dir_popover_path(refresh.clone(), cx);
                        }),
                    ))
                    .when(!is_ssh, |el| {
                        let label = match cfg!(target_os = "macos") {
                            true => "在访达中选择…",
                            false => "在文件夹窗口中选择…",
                        };
                        el.child(ui::icon_btn(
                            theme,
                            "dir-pop-pick",
                            Icons::FOLDER_SEARCH,
                            label,
                            false,
                            cx.listener(|this, _, _, cx| this.prompt_pick_local_folder(cx)),
                        ))
                    }),
            );

        let list = popover::list(
            theme,
            count,
            shown.clone(),
            rows[shown.clone()].iter().enumerate().map(|(row, entry)| {
                let idx = shown.start + row;
                let (target, into) = (entry.target.clone(), entry.target.clone());
                popover::row(theme, ("dir-row", idx), pop.selected == Some(idx))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.switch_active_tab_dir(target.clone(), cx);
                        }),
                    )
                    .child(match entry.recent {
                        true => icon(Icons::CLOCK, px(13.0), theme.text_muted),
                        false => icon(Icons::FOLDER, px(13.0), theme.accent_blue),
                    })
                    .child(popover::row_name(theme, mono.clone()).child(entry.name.clone()))
                    .when(entry.recent, |el| {
                        el.child(popover::row_note(theme).child("最近访问"))
                    })
                    .when(!entry.recent, |el| {
                        el.child(
                            div()
                                .id(("dir-into", idx))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(20.0))
                                .mr(px(-5.0))
                                .rounded(px(4.0))
                                .hover(move |s| s.bg(theme.surface_elevated))
                                .tooltip(make_tooltip("查看里面的目录 (→)", theme))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.browse_dir_popover_path(into.clone(), cx);
                                    }),
                                )
                                .child(icon(Icons::CHEVRON_RIGHT, px(12.0), theme.text_muted)),
                        )
                    })
            }),
        );
        let message = if let Some(err) = &pop.error {
            Some((format!("读不了这个目录：{err}"), theme.accent_red))
        } else if pop.loading {
            Some(("正在读取…".to_string(), theme.text_muted))
        } else if count > 0 {
            None
        } else if pop.typed.is_empty() {
            Some(("里面没有目录".to_string(), theme.text_muted))
        } else {
            Some((
                "没有匹配的目录，按回车直接切换过去".to_string(),
                theme.text_muted,
            ))
        };
        let message = message.map(|(text, color)| {
            let line = div()
                .px(px(15.0))
                .py(px(8.0))
                .text_size(px(12.0))
                .text_color(color)
                .child(text);
            // A quick answer should not flash "loading" first.
            if pop.loading {
                line.with_animation(
                    "dir-pop-loading",
                    Animation::new(std::time::Duration::from_millis(400)),
                    |el, t| el.opacity(((t - 0.5) * 2.0).max(0.0)),
                )
                .into_any_element()
            } else {
                line.into_any_element()
            }
        });

        let input = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .h(px(INPUT_H))
            .px(px(15.0))
            .border_t_1()
            .border_color(theme.border_subtle)
            .font_family(mono.clone())
            .text_size(px(12.0))
            .text_color(theme.text_command)
            .child(icon(Icons::SEARCH, px(12.0), theme.text_muted))
            .child(self.render_field(
                Field::FolderPath,
                &pop.typed,
                "筛选子目录，或输入路径后回车…",
                14.0,
                cx,
            ));

        let keys: &[_] = match (pop.selected.is_some(), elsewhere) {
            (true, _) => &[
                ("Tab", "切换"),
                ("空格", "选中"),
                ("→", "进入"),
                ("←", "上级"),
            ],
            (false, true) => &[("Tab", "选择"), ("回车", "切换到这里"), ("←", "上级")],
            (false, false) => &[("Tab", "选择"), ("←", "上级"), ("Esc", "关闭")],
        };
        popover::frame(theme, "dir-popover", 16.0, bottom, width)
            .on_mouse_down_out(cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                this.dismissed_by_click = Some(ev.position);
                this.act_on_dir_popover(Act::Close, cx);
            }))
            .on_scroll(cx.listener(move |this, ev, _, cx| {
                cx.stop_propagation();
                if let Some(tab) = this.active_tab_mut()
                    && tab
                        .dir_popover
                        .window
                        .scroll(popover::wheel_rows(ev), count)
                {
                    cx.notify();
                }
            }))
            .child(header)
            .when(count > 0, |el| el.child(list))
            .children(message)
            .child(input)
            .child(popover::footer(
                theme,
                popover::position(pop.selected, count),
                keys,
            ))
    }
}

impl DirPopover {
    /// The folders in `path` have been read.
    pub fn listed(&mut self, path: &str, entries: Result<Vec<String>, String>) -> bool {
        if !self.open || self.path != path {
            return false;
        }
        self.loading = false;
        match entries {
            Ok(mut list) => {
                list.sort_by_key(|name| name.to_lowercase());
                self.entries = list;
            }
            Err(err) => self.error = Some(err),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popover() -> DirPopover {
        let mut pop = DirPopover {
            open: true,
            path: "/home/me/work".into(),
            cwd: "/home/me/work".into(),
            home: "/home/me".into(),
            recent: [
                "/home/me/work",
                "/srv/api",
                "/home/me/api-docs",
                "/tmp",
                "/var",
            ]
            .map(String::from)
            .to_vec(),
            ..DirPopover::default()
        };
        let here = ["src", ".git", "Assets", "api", "docs"].map(String::from);
        assert!(pop.listed("/home/me/work", Ok(here.to_vec())));
        pop
    }

    fn names(pop: &DirPopover) -> Vec<String> {
        pop.rows().into_iter().map(|row| row.name).collect()
    }

    fn type_text(pop: &mut DirPopover, text: &str) -> Act {
        pop.typed_key(text).unwrap_or_else(|| {
            pop.typed.push_str(text);
            pop.typed_on()
        })
    }

    #[test]
    fn offers_recent_folders_and_the_ones_in_place() {
        let mut pop = popover();
        assert_eq!(
            names(&pop),
            [
                "/srv/api",
                "~/api-docs",
                "/tmp",
                "api",
                "Assets",
                "docs",
                "src"
            ]
        );
        // What has been typed finds both, the best match first, and hidden ones too.
        assert_eq!(type_text(&mut pop, "a"), Act::Redraw);
        assert_eq!(
            names(&pop),
            ["api", "Assets", "/srv/api", "~/api-docs", "/var"]
        );
        // Deleting that is up to the input. In an empty one, the same key leaves the folder.
        assert_eq!(pop.key("backspace", false), None);
        pop.typed.clear();
        assert_eq!(
            pop.key("backspace", false),
            Some(Act::Browse("/home/me".into()))
        );
        type_text(&mut pop, "git");
        assert_eq!(names(&pop), [".git"]);
        // Elsewhere only what is there.
        pop.path = "/etc".into();
        pop.typed.clear();
        assert!(pop.listed("/etc", Ok(vec!["nginx".into()])));
        assert_eq!(names(&pop), ["nginx"]);
        assert!(!pop.listed("/home/me/work", Ok(vec![])), "a late answer");
        assert_eq!(names(&pop), ["nginx"]);
    }

    #[test]
    fn works_with_the_keys_of_the_completion_list() {
        let mut pop = popover();
        let path = |p: &str| p.to_string();
        // Space is ordinary text until something is selected.
        assert_eq!(type_text(&mut pop, " "), Act::Redraw);
        assert_eq!(pop.typed, " ");
        pop.key("backspace", false);
        pop.key("tab", false);
        assert_eq!(type_text(&mut pop, " "), Act::Switch(path("/srv/api")));
        pop.key("tab", false);
        assert_eq!(
            pop.key("enter", false),
            Some(Act::Switch(path("/home/me/api-docs")))
        );
        pop.key("tab", true);
        pop.key("tab", true);
        assert_eq!(
            pop.selected,
            Some(6),
            "backwards from the first is the last"
        );
        assert_eq!(
            pop.key("right", false),
            Some(Act::Browse(path("/home/me/work/src")))
        );
        assert_eq!(
            type_text(&mut pop, "/"),
            Act::Browse(path("/home/me/work/src"))
        );
        assert_eq!(pop.key("left", false), Some(Act::Browse(path("/home/me"))));
        assert_eq!(pop.key("escape", false), Some(Act::Close));
        // Typing drops the selection, and Enter takes the best match.
        type_text(&mut pop, "d");
        assert_eq!(pop.selected, None);
        assert_eq!(pop.enter(), Act::Switch(path("/home/me/work/docs")));
    }

    #[test]
    fn paths_can_be_typed() {
        let typed = |text: &str| {
            let mut pop = popover();
            let mut last = Act::Redraw;
            for ch in text.chars() {
                last = type_text(&mut pop, &ch.to_string());
                if let Act::Browse(path) = &last {
                    pop.path = path.clone();
                    pop.typed.clear();
                }
            }
            (last, pop.enter())
        };
        let path = |p: &str| p.to_string();
        assert_eq!(typed("/").0, Act::Browse(path("/")));
        assert_eq!(typed("/etc/").0, Act::Browse(path("/etc")));
        assert_eq!(typed("~/").0, Act::Browse(path("/home/me")));
        assert_eq!(typed("../").0, Act::Browse(path("/home/me")));
        assert_eq!(typed("src/x/").0, Act::Browse(path("/home/me/work/src/x")));
        assert_eq!(typed("..").1, Act::Switch(path("/home/me")));
        assert_eq!(typed("~").1, Act::Switch(path("~")));
        assert_eq!(typed("new").1, Act::Switch(path("/home/me/work/new")));
        assert_eq!(typed("").1, Act::Close);
        let mut pop = popover();
        pop.path = "/".into();
        assert_eq!(pop.parent(), Act::Redraw);
        assert_eq!(pop.enter(), Act::Switch(path("/")));
    }

    #[test]
    fn the_way_is_shortened_from_the_left() {
        let crumbs = |path: &str, room: usize| {
            let mut pop = popover();
            pop.path = path.into();
            let (crumbs, cut) = pop.crumbs(room);
            let names: Vec<_> = crumbs.iter().map(|(name, _)| name.clone()).collect();
            (names.join(" "), crumbs.last().unwrap().1.clone(), cut)
        };
        let is = |names: &str, last: &str, cut: bool| (names.to_string(), last.to_string(), cut);
        assert_eq!(crumbs("/", 40), is("/", "/", false));
        assert_eq!(crumbs("/home/me", 40), is("~", "/home/me", false));
        assert_eq!(
            crumbs("/home/me/a/b", 40),
            is("~ a b", "/home/me/a/b", false)
        );
        assert_eq!(
            crumbs("/home/meme", 40),
            is("/ home meme", "/home/meme", false)
        );
        assert_eq!(
            crumbs("/usr/local/share/doc", 14),
            is("/ share doc", "/usr/local/share/doc", true)
        );
        assert_eq!(
            crumbs("/a-very-long-name-indeed", 5).0,
            "/ a-very-long-name-indeed"
        );
    }

    #[test]
    fn the_command_is_what_one_would_type() {
        let cd_command = |target: &str, cwd: Option<&str>, home: &str| {
            cd_command(target, cwd, home, Dialect::Posix)
        };
        let cd = |target: &str| cd_command(target, Some("/home/me/work"), "/home/me");
        assert_eq!(cd("/home/me/work/src"), "cd ./src");
        assert_eq!(cd("/home/me/work/My Docs/-x"), r"cd ./My\ Docs/-x");
        assert_eq!(cd("/home/me"), "cd ~");
        assert_eq!(cd("~"), "cd ~");
        assert_eq!(cd("~/it's"), r"cd ~/it\'s");
        assert_eq!(cd("/home/me/worked"), "cd ~/worked");
        assert_eq!(cd("/"), "cd /");
        assert_eq!(cd("/srv/中文 目录"), r"cd /srv/中文\ 目录");
        assert_eq!(
            cd_command("/home/me/work/src", None, "/home/me"),
            "cd ~/work/src"
        );
        assert_eq!(cd_command("/etc/ssl", Some("/"), "/root"), "cd /etc/ssl");
        assert_eq!(cd_command("/etc/ssl", Some(""), ""), "cd /etc/ssl");
    }

    #[test]
    fn every_shell_on_windows_is_told_in_its_own_way() {
        let cd = |target: &str, dialect| {
            let raw = matches!(dialect, Dialect::Cmd | Dialect::Wsl);
            let cwd = (!raw).then_some(r"C:\Users\me\work");
            cd_command(target, cwd, r"C:\Users\me", dialect)
        };
        for (target, powershell, bash, cmd, wsl) in [
            (
                r"C:\Users\me\work\My Docs\a",
                r"cd .\My` Docs\a",
                r"cd ./My\ Docs/a",
                "cd /d \"C:\\Users\\me\\work\\My Docs\\a\"",
                r"cd /mnt/c/Users/me/work/My\ Docs/a",
            ),
            (
                r"c:\users\me\src",
                r"cd ~\src",
                "cd ~/src",
                r"cd /d c:\users\me\src",
                "cd /mnt/c/users/me/src",
            ),
            (
                r"D:\备份",
                r"cd D:\备份",
                "cd D:/备份",
                r"cd /d D:\备份",
                "cd /mnt/d/备份",
            ),
            ("~", "cd ~", "cd ~", r"cd /d C:\Users\me", "cd ~"),
            (
                r"C:\Users\me",
                "cd ~",
                "cd ~",
                r"cd /d C:\Users\me",
                "cd /mnt/c/Users/me",
            ),
            (
                r"C:\a\[b]",
                r"cd -LiteralPath C:\a\[b]",
                r"cd C:/a/\[b\]",
                r"cd /d C:\a\[b]",
                r"cd /mnt/c/a/\[b\]",
            ),
        ] {
            assert_eq!(cd(target, Dialect::PowerShell), powershell);
            assert_eq!(cd(target, Dialect::Posix), bash);
            assert_eq!(cd(target, Dialect::Cmd), cmd);
            assert_eq!(cd(target, Dialect::Wsl), wsl);
        }
    }

    #[test]
    fn folders_of_windows_can_be_walked_through() {
        let at = |path: &str| DirPopover {
            path: path.into(),
            home: r"C:\Users\me".into(),
            ..DirPopover::default()
        };
        // Typed out, with either slash.
        let typed = |text: &str| {
            let mut pop = at(r"C:\Users\me\work");
            let mut last = Act::Redraw;
            for ch in text.chars() {
                last = type_text(&mut pop, &ch.to_string());
                if let Act::Browse(path) = &last {
                    pop.path = path.clone();
                    pop.typed.clear();
                }
            }
            (last, pop.enter())
        };
        let path = |p: &str| p.to_string();
        assert_eq!(typed(r"\").0, Act::Browse(path(r"C:\")));
        assert_eq!(typed(r"D:\").0, Act::Browse(path(r"D:\")));
        assert_eq!(typed("D:/备份/").0, Act::Browse(path(r"D:\备份")));
        assert_eq!(typed(r"~\").0, Act::Browse(path(r"C:\Users\me")));
        assert_eq!(typed(r"..\").0, Act::Browse(path(r"C:\Users\me")));
        assert_eq!(
            typed(r"src\x").1,
            Act::Switch(path(r"C:\Users\me\work\src\x"))
        );
        assert_eq!(typed("D:").1, Act::Switch(path(r"D:\")));
        assert_eq!(typed("~").1, Act::Switch(path("~")));
        // Pasted.
        let mut pop = at(r"C:\Users\me\work");
        for (text, target) in [
            (r"D:\a b\c", r"D:\a b\c"),
            ("D:/a/b", r"D:\a\b"),
            (r"~\Desktop", r"C:\Users\me\Desktop"),
            (r"\Windows", r"C:\Windows"),
            (r"\\nas\share\a", r"\\nas\share\a"),
        ] {
            pop.typed = text.into();
            assert_eq!(pop.enter(), Act::Switch(path(target)), "{text}");
        }
        // And up again, as far as the drive.
        assert_eq!(at(r"C:\Users").parent(), Act::Browse(path(r"C:\")));
        assert_eq!(at(r"C:\").parent(), Act::Redraw);

        let crumbs = |path: &str| at(path).crumbs(40).0;
        let is = |parts: &[(&str, &str)]| -> Vec<(String, String)> {
            let owned = |(name, full): &(&str, &str)| (name.to_string(), full.to_string());
            parts.iter().map(owned).collect()
        };
        assert_eq!(
            crumbs(r"C:\Users\me\a\b"),
            is(&[
                ("~", r"C:\Users\me"),
                ("a", r"C:\Users\me\a"),
                ("b", r"C:\Users\me\a\b"),
            ])
        );
        assert_eq!(
            crumbs(r"D:\备份"),
            is(&[(r"D:\", r"D:\"), ("备份", r"D:\备份")])
        );
        assert_eq!(crumbs(r"C:\"), is(&[(r"C:\", r"C:\")]));
    }
}
