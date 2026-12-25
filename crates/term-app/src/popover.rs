//! What the popovers above the input line have in common: the frame, a list of which only a part is
//! visible, and the line at the bottom that explains the keys.

use std::ops::Range;

use gpui::{Div, ElementId, Hsla, Pixels, SharedString, Stateful, div, prelude::*, px};

use crate::icons::icon;
use crate::theme::Theme;
use crate::ui;

/// Rows of a list that are visible at a time, and the height of one.
pub const VISIBLE_ROWS: usize = 8;
pub const ROW_H: f32 = 27.0;
/// Popovers are this wide unless the pane is narrower.
pub const WIDTH: f32 = 500.0;
pub const FOOTER_H: f32 = 28.0;
pub const HEADER_H: f32 = 36.0;
const LIST_PADDING: f32 = 4.0;

/// The part of a long list that is visible. It follows the selected row and the mouse wheel.
#[derive(Clone, Debug, Default)]
pub struct ListWindow {
    top: usize,
    /// The part of a row that the wheel has been turned beyond `top`.
    turned: f32,
}

impl ListWindow {
    pub fn rows(&self, count: usize) -> Range<usize> {
        let top = self.top.min(count.saturating_sub(VISIBLE_ROWS));
        top..(top + VISIBLE_ROWS).min(count)
    }

    /// Bring row `idx` into view, moving only as far as needed.
    pub fn reveal(&mut self, idx: usize) {
        self.top = self.top.clamp((idx + 1).saturating_sub(VISIBLE_ROWS), idx);
    }

    /// Move by `rows`, which may be a fraction. Returns whether anything moved.
    pub fn scroll(&mut self, rows: f32, count: usize) -> bool {
        self.turned += rows;
        let whole = self.turned.trunc();
        self.turned -= whole;
        let last = count.saturating_sub(VISIBLE_ROWS);
        let top = self.top.saturating_add_signed(whole as isize).min(last);
        std::mem::replace(&mut self.top, top) != top
    }
}

/// As many of the `shown` rows as fit into `height`, among them the selected one.
pub fn fit_rows(shown: Range<usize>, selected: Option<usize>, height: f32) -> Range<usize> {
    let fitting = ((height - 2.0 * LIST_PADDING) / ROW_H).max(2.0) as usize;
    if shown.len() <= fitting {
        return shown;
    }
    let first = selected
        .map_or(shown.start, |idx| (idx + 1).saturating_sub(fitting))
        .clamp(shown.start, shown.end - fitting);
    first..first + fitting
}

/// How many rows a turn of the wheel is worth.
pub fn wheel_rows(ev: &gpui::ScrollEvent) -> f32 {
    -f32::from(ev.delta.pixel_delta(px(ROW_H)).y) / ROW_H
}

/// The box itself, `bottom` above the lower edge of the pane.
pub fn frame(
    theme: Theme,
    id: impl Into<ElementId>,
    left: f32,
    bottom: f32,
    width: f32,
) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .left(px(left))
        .bottom(px(bottom))
        .w(px(width))
        .flex()
        .flex_col()
        .rounded(ui::POPOVER_RADIUS)
        .bg(theme.popup_bg)
        .border_1()
        .border_color(theme.border_strong)
        .shadow(theme.popover_shadows())
        .overflow_hidden()
        .occlude()
}

/// The visible rows with a thin bar at the side when there are more.
pub fn list(
    theme: Theme,
    count: usize,
    shown: Range<usize>,
    rows: impl IntoIterator<Item = Stateful<Div>>,
) -> Div {
    let track_h = shown.len() as f32 * ROW_H;
    let bar = (count > shown.len()).then(|| {
        let bar_h = (track_h * shown.len() as f32 / count as f32).max(18.0);
        let way = shown.start as f32 / (count - shown.len()) as f32;
        div()
            .absolute()
            .top(px(LIST_PADDING + (track_h - bar_h) * way))
            .right(px(1.0))
            .w(px(3.0))
            .h(px(bar_h))
            .rounded_full()
            .bg(theme.border_strong)
    });
    div()
        .relative()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .py(px(LIST_PADDING))
        .children(rows)
        .children(bar)
}

/// One row of a [`list`].
pub fn row(theme: Theme, id: impl Into<ElementId>, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_2()
        .h(px(ROW_H))
        .mx_1()
        .px_2p5()
        .rounded(px(6.0))
        .cursor_pointer()
        .map(|el| match selected {
            true => el.relative().bg(theme.popup_selected_bg).child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(5.0))
                    .bottom(px(5.0))
                    .w(px(2.0))
                    .rounded_full()
                    .bg(theme.accent_warp),
            ),
            false => el.hover(move |s| s.bg(theme.hover_bg)),
        })
}

/// What it is about, above the list. Its own ground sets it off, like the [`footer`].
pub fn header(theme: Theme, svg: &'static [u8], color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(6.0))
        .h(px(HEADER_H))
        .pl(px(13.0))
        .pr(px(8.0))
        .rounded_t(ui::POPOVER_INNER_RADIUS)
        .bg(theme.popup_footer_bg)
        .border_b_1()
        .border_color(theme.border_subtle)
        .child(icon(svg, px(13.0), color))
}

/// The name in a [`row`].
pub fn row_name(theme: Theme, font: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_family(font)
        .text_size(px(12.0))
        .text_color(theme.text_primary)
}

/// What is said about it at the right end of a [`row`].
pub fn row_note(theme: Theme) -> Div {
    div()
        .flex_shrink_0()
        .truncate()
        .text_size(px(12.0))
        .text_color(theme.text_muted)
}

/// The position in the list, and what the keys do.
pub fn footer(
    theme: Theme,
    note: impl Into<SharedString>,
    keys: &[(&'static str, &'static str)],
) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .h(px(FOOTER_H))
        .px(px(14.0))
        .rounded_b(ui::POPOVER_INNER_RADIUS)
        .bg(theme.popup_footer_bg)
        .border_t_1()
        .border_color(theme.border_subtle)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(note.into()),
        )
        .child(
            div().flex().items_center().gap(px(10.0)).children(
                keys.iter()
                    .map(|(key, action)| ui::key_hint(theme, key, action)),
            ),
        )
}

/// "3 / 12" for the selected row, or how many there are.
pub fn position(selected: Option<usize>, count: usize) -> String {
    match selected {
        Some(idx) => format!("{} / {count}", idx + 1),
        None => format!("共 {count} 项"),
    }
}

/// An item of the line above the input: the host, the folder, the branch and so on.
pub fn context_item(theme: Theme, id: impl Into<ElementId>, height: Pixels) -> Stateful<Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap_1p5()
        .h(height)
        .px(px(CONTEXT_ITEM_PADDING))
        .rounded(px(5.0))
        .border_1()
        .border_color(theme.chip_border)
        .text_color(theme.text_secondary)
}

const CONTEXT_ITEM_PADDING: f32 = 7.5;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_visible_part_moves_only_as_far_as_needed() {
        let mut w = ListWindow::default();
        assert_eq!((w.rows(3), w.rows(31)), (0..3, 0..8));
        w.reveal(7);
        assert_eq!(w.rows(31), 0..8);
        w.reveal(9);
        assert_eq!(w.rows(31), 2..10);
        w.reveal(6);
        assert_eq!(w.rows(31), 2..10);
        w.reveal(0);
        assert_eq!(w.rows(31), 0..8);
        w.reveal(30);
        assert_eq!(w.rows(31), 23..31);
        // The list got shorter in the meantime.
        assert_eq!((w.rows(5), w.rows(0)), (0..5, 0..0));
    }

    #[test]
    fn a_low_pane_shows_fewer_rows() {
        let rows = |n: f32| n * ROW_H + 2.0 * LIST_PADDING;
        assert_eq!(fit_rows(2..10, Some(9), rows(8.0)), 2..10);
        assert_eq!(fit_rows(2..10, Some(9), rows(3.5)), 7..10);
        assert_eq!(fit_rows(2..10, Some(3), rows(3.0)), 2..5);
        assert_eq!(fit_rows(2..10, Some(6), rows(3.0)), 4..7);
        assert_eq!(fit_rows(2..10, None, 0.0), 2..4);
        assert_eq!(fit_rows(0..1, None, 0.0), 0..1);
    }

    #[test]
    fn small_turns_of_the_wheel_add_up() {
        let mut w = ListWindow::default();
        assert!(!w.scroll(0.6, 31));
        assert!(w.scroll(0.6, 31));
        assert_eq!(w.rows(31), 1..9);
        assert!(w.scroll(100.0, 31));
        assert_eq!(w.rows(31), 23..31);
        assert!(w.scroll(-100.0, 31));
        assert_eq!(w.rows(31), 0..8);
        assert!(!w.scroll(5.0, 4), "everything is visible already");
    }
}
