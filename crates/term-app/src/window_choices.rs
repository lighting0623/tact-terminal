//! What there is to choose about windows: where the open ones are listed, and what a new one shows.
//! The settings have a page for that and the guide has a step. Every choice comes with a picture of
//! it, as do the places of the monitor.

use gpui::{
    App, Context, Div, FontWeight, Hsla, IntoElement, MouseButton, MouseDownEvent, Stateful,
    Window, div, prelude::*, px, relative,
};

use crate::settings::{MonitorPlace, StartPart, WindowListPlace, toggle};
use crate::theme::Theme;
use crate::ui;
use crate::workspace::WorkspaceView;

const TILE_GAP: f32 = 10.0;

/// How wide that many tiles next to each other are at most where there is more room than they need.
pub(crate) fn tiles_max_w(count: u16) -> f32 {
    f32::from(count) * (230.0 + TILE_GAP) - TILE_GAP
}

impl WorkspaceView {
    /// The places where the open windows can be listed.
    pub(crate) fn render_window_list_tiles(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let places = WindowListPlace::ALL.map(|place| {
            let label = match place == WindowListPlace::default() {
                true => format!("{}（默认）", place.label()),
                false => place.label().to_string(),
            };
            picture_tile(
                theme,
                ("window-list", place as usize),
                self.settings.window_list == place,
                small_window(theme, place, true),
                label,
                cx.listener(move |this, _, _, cx| {
                    this.update_settings(
                        |st| {
                            st.window_list = place;
                            st.window_list_folded = false;
                        },
                        cx,
                    );
                }),
            )
        });
        div().flex().gap(px(TILE_GAP)).children(places)
    }

    /// The parts of the page that a new window shows, to be ticked, in so many columns.
    pub(crate) fn render_start_part_tiles(&self, columns: u16, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let s = &self.settings;
        let parts = StartPart::ALL.map(|part| {
            let is_shown = s.start_parts.contains(&part);
            let label = div()
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(6.0))
                .child(ui::checkbox(theme, is_shown))
                .child(div().min_w_0().truncate().child(part.label()));
            picture_tile(
                theme,
                ("start-part", part as usize),
                is_shown,
                window_with_part(theme, s.window_list, part, is_shown),
                label,
                cx.listener(move |this, _, _, cx| this.toggle_start_part(part, cx)),
            )
            .child(
                div()
                    .truncate()
                    .text_center()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(theme.text_muted)
                    .child(part.about()),
            )
        });
        div()
            .grid()
            .grid_cols(columns)
            .gap(px(TILE_GAP))
            .when(s.default_classic_mode, |el| el.opacity(0.45))
            .children(parts)
    }

    /// When a new window shows that page.
    pub(crate) fn start_page_note(&self) -> &'static str {
        match self.settings.default_classic_mode {
            true => "新窗口现在默认是经典模式，没有首页",
            false => "运行第一条命令后让开，都不选就是空白的",
        }
    }

    fn toggle_start_part(&mut self, part: StartPart, cx: &mut Context<Self>) {
        self.update_settings(|st| toggle(&mut st.start_parts, part), cx);
        // Nobody has looked yet for what was left out so far.
        self.start_page_for.set(None);
    }
}

/// Something in the window that can be chosen, shown with a picture of the place it has there.
pub(crate) fn picture_tile(
    theme: Theme,
    id: (&'static str, usize),
    is_chosen: bool,
    picture: Div,
    label: impl IntoElement,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    ui::choice(theme, div().id(id), is_chosen)
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(6.0))
        .p(px(9.0))
        .pb(px(7.0))
        .rounded(px(9.0))
        .text_size(px(12.0))
        .when(is_chosen, |el| el.font_weight(FontWeight::SEMIBOLD))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(picture)
        .child(div().flex().justify_center().truncate().child(label))
}

const SMALL_WINDOW_H: f32 = 92.0;
/// Height of the title bar in it.
const SMALL_BAR_H: f32 = 13.0;

/// A part of a small window. What goes from side to side is a share of its width.
fn part_at(left: f32, top: f32, width: f32, height: f32) -> Div {
    div()
        .absolute()
        .left(relative(left))
        .top(px(top))
        .w(relative(width))
        .h(px(height))
}

/// A window in small with a few lines in it.
fn small_window(theme: Theme, list: WindowListPlace, is_about_list: bool) -> Div {
    let lines = [0.4, 0.24, 0.31].into_iter().enumerate();
    let lines = lines.map(|(i, width)| {
        part_at(0.33, 32.0 + 13.0 * i as f32, width, 4.0)
            .rounded(px(2.0))
            .bg(faint(theme))
    });
    empty_small_window(theme, list, is_about_list).children(lines)
}

/// What there is in a small window besides that which it is about.
fn faint(theme: Theme) -> Hsla {
    theme.text_muted.opacity(0.3)
}

/// A window in small, with the open ones listed at the left or in the title bar. They are set off
/// when it is about them.
fn empty_small_window(theme: Theme, list: WindowListPlace, is_about_list: bool) -> Div {
    let color = |i: usize| match (is_about_list, i) {
        (true, 0) => theme.accent_warp,
        (true, _) => theme.accent_warp.opacity(0.35),
        (false, _) => faint(theme),
    };
    let has_column = list == WindowListPlace::Side || !is_about_list;
    let column_top = match list {
        WindowListPlace::Side => 0.0,
        WindowListPlace::Top => SMALL_BAR_H,
    };
    let column = part_at(0.0, column_top, 0.25, SMALL_WINDOW_H - column_top - 2.0)
        .map(|el| match list {
            WindowListPlace::Side => el.rounded_l(px(5.0)),
            WindowListPlace::Top => el.rounded_bl(px(5.0)),
        })
        .bg(theme.sidebar_bg)
        .border_r_1()
        .border_color(theme.border_subtle);
    let windows = (0..3).map(|i| {
        let at = i as f32;
        match list {
            WindowListPlace::Side => part_at(0.025, SMALL_BAR_H + 3.0 + 12.0 * at, 0.2, 9.0),
            WindowListPlace::Top => part_at(0.03 + 0.18 * at, 3.0, 0.16, 7.0),
        }
        .rounded(px(2.5))
        .bg(color(i))
    });
    div()
        .relative()
        .w_full()
        .h(px(SMALL_WINDOW_H))
        .rounded(px(6.0))
        .overflow_hidden()
        .bg(theme.active_tab_bg)
        .border_1()
        .border_color(theme.border_strong)
        .child(
            part_at(0.0, 0.0, 1.0, SMALL_BAR_H)
                .rounded_t(px(5.0))
                .bg(theme.tabbar_bg),
        )
        .when(has_column, |el| el.child(column))
        .children(windows)
}

/// A small window with the page of a new one in it, on which one of its parts is set off, less so
/// when it is turned off.
fn window_with_part(theme: Theme, list: WindowListPlace, about: StartPart, is_shown: bool) -> Div {
    const LEFT: f32 = 0.31;
    const HALF: f32 = 0.31;
    const RIGHT: f32 = 0.645;
    let parts = StartPart::ALL.into_iter().flat_map(|part| {
        let color = match (part == about, is_shown) {
            (true, true) => theme.accent_warp,
            (true, false) => theme.accent_warp.opacity(0.35),
            (false, _) => faint(theme),
        };
        let blocks = match part {
            StartPart::Hosts => (0..4)
                .map(|i| part_at(LEFT + 0.165 * i as f32, 21.0, 0.15, 13.0))
                .collect(),
            StartPart::Undone => vec![part_at(LEFT, 41.0, HALF, 13.0)],
            StartPart::Commands => vec![part_at(LEFT, 59.0, HALF, 24.0)],
            StartPart::Folders => vec![part_at(RIGHT, 41.0, HALF, 42.0)],
        };
        let blocks = blocks.into_iter();
        blocks.map(move |block| block.rounded(px(2.5)).bg(color))
    });
    empty_small_window(theme, list, false).children(parts)
}

/// A small window with the picture of the monitor in its place.
pub(crate) fn window_with_picture(theme: Theme, list: WindowListPlace, place: MonitorPlace) -> Div {
    let picture = match place {
        MonitorPlace::Sidebar => part_at(0.025, SMALL_WINDOW_H - 23.0, 0.2, 18.0),
        MonitorPlace::TopRight => part_at(0.74, SMALL_BAR_H + 6.0, 0.23, 19.0),
        MonitorPlace::BottomRight => part_at(0.74, SMALL_WINDOW_H - 27.0, 0.23, 19.0),
        MonitorPlace::Top => part_at(0.25, SMALL_BAR_H, 0.75, 8.0),
        MonitorPlace::TabBar => part_at(0.68, 3.0, 0.2, 7.0),
    };
    let is_strip = place == MonitorPlace::Top;
    small_window(theme, list, false).child(
        picture
            .bg(theme.accent_warp)
            .when(!is_strip, |el| el.rounded(px(2.5))),
    )
}
