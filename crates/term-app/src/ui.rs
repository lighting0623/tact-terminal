//! Shared building blocks that keep pages, docked panels, popovers and dialogs on one visual
//! grammar.
//!
//! What it comes down to:
//! - A page is made of cards. What there is to choose from stands in them as tiles or chips, with an
//!   outline; what is chosen is outlined and tinted in the accent colour.
//! - A button has an outline and an icon in front of its words. The one that matters is filled.
//! - Colours say something: the accent colour what is chosen and which server it is, red production
//!   and what went wrong, yellow what comes close to a limit, green what is connected and well.
//! - Four sizes of type: 12 for what is read and pressed, 11 for labels and small things, 13.5 for
//!   the title of a card, 15 for that of a page or a dialog.

use std::ops::Range;

use gpui::{
    App, Div, ElementId, FontWeight, HighlightStyle, Hsla, IntoElement, MouseButton,
    MouseDownEvent, Pixels, SharedString, Stateful, StyledText, Window, div, prelude::*, px,
    relative, rgb,
};

use crate::icons::{Icons, icon, make_tooltip};
use crate::theme::Theme;

/// Height shared by buttons and single-line inputs so they line up when placed side by side.
pub const CONTROL_H: Pixels = px(32.0);
pub const CONTROL_RADIUS: Pixels = px(7.0);
/// Of the small buttons in rows, panels and the titles of cards.
pub const SMALL_H: Pixels = px(22.0);
/// Header height of every docked side panel (hosts / SFTP / monitor), so their rules line up.
pub const PANEL_HEADER_H: Pixels = px(40.0);
/// Corner radius of floating popovers and of the command palette.
pub const POPOVER_RADIUS: Pixels = px(12.0);
/// Corner radius for children painted flush against a [`POPOVER_RADIUS`] edge.
///
/// GPUI clips overflow to a plain rectangle, not to the parent's rounded outline. A header or footer
/// strip with its own background therefore has to round its outer corners itself, one border width
/// tighter than the parent, or its square corners poke out past the border.
pub const POPOVER_INNER_RADIUS: Pixels = px(11.0);
/// Around the content of a [`card`].
pub const CARD_PADDING: f32 = 20.0;

/// Gap every dialog keeps from the window edges, however small the window gets.
pub const MODAL_MARGIN: f32 = 16.0;

/// What pages are made of. It lies on `app_bg`, and what can be typed into or chosen in it is
/// `app_bg` again.
pub fn card(theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(14.0))
        .p(px(CARD_PADDING))
        .rounded(px(12.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .shadow(theme.card_shadow())
}

/// The first line of a [`card`]. What belongs to all of it goes to the right end.
pub fn card_title(theme: Theme, title: impl Into<SharedString>) -> Div {
    div().flex().items_center().gap_2().min_h(px(22.0)).child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(13.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_command)
            .child(title.into()),
    )
}

/// Standard dialog sheet: one padding, radius, border and shadow for every modal.
pub fn modal_sheet(theme: Theme, width: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .w(px(width))
        .max_w_full()
        .p(px(22.0))
        .gap(px(14.0))
        .rounded(px(14.0))
        .bg(theme.popup_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .shadow(theme.modal_shadows())
}

/// The title at the top of a [`modal_sheet`], with an icon for what it is about. What belongs to all
/// of the dialog goes to the right end.
pub fn modal_title(theme: Theme, svg: &'static [u8], title: impl Into<SharedString>) -> Div {
    colored_title(theme, svg, theme.accent_warp, title)
}

/// The same for a question to think about, with the icon in the colour of how grave it is.
pub fn colored_title(
    theme: Theme,
    svg: &'static [u8],
    color: Hsla,
    title: impl Into<SharedString>,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .child(icon(svg, px(16.0), color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_command)
                .child(title.into()),
        )
}

/// A sentence in a dialog.
pub fn body_text(theme: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(theme.text_secondary)
        .child(text.into())
}

/// Around a command, a path or a name that is shown to the letter.
pub fn code_block(theme: Theme, font: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .px_3()
        .py_2()
        .rounded(CONTROL_RADIUS)
        .bg(theme.app_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .font_family(font)
        .text_size(px(12.0))
        .text_color(theme.text_command)
}

/// The buttons at the end of a dialog. What `hint` says about the keys stands at the left.
pub fn button_row(theme: Theme, hint: &'static str) -> Div {
    div().flex().items_center().gap_2().pt_1().child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(11.0))
            .text_color(theme.text_muted)
            .child(hint),
    )
}

/// A line of a form: the label in a column of its own, and what belongs to it.
pub fn form_row(
    theme: Theme,
    label_w: f32,
    label: impl Into<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex_shrink_0()
                .w(px(label_w))
                .h(CONTROL_H)
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(12.0))
                .text_color(theme.text_secondary)
                .child(label.into()),
        )
        .child(div().flex().flex_1().min_w_0().child(control))
}

/// A part of a form with its label above it.
pub fn labeled(theme: Theme, label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(caption(theme, label))
        .child(control)
}

/// A small heading above something.
pub fn caption(theme: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text_secondary)
        .child(text.into())
}

/// A dialog whose parts go from edge to edge, with hairlines in between. Mostly a [`search_line`],
/// a list, and a [`sheet_footer`].
pub fn flush_sheet(theme: Theme, width: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .w(px(width))
        .max_w_full()
        .rounded(POPOVER_RADIUS)
        .bg(theme.popup_bg)
        .border_1()
        .border_color(theme.border_strong)
        .shadow(theme.modal_shadows())
        .overflow_hidden()
}

/// Where to type what is being looked for.
pub fn search_line(theme: Theme) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2p5()
        .h(px(46.0))
        .px_4()
        .border_b_1()
        .border_color(theme.border_subtle)
        .text_size(px(14.0))
        .text_color(theme.text_command)
        .child(icon(Icons::SEARCH, px(13.0), theme.text_muted))
}

pub fn sheet_footer(theme: Theme) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(theme.border_subtle)
}

/// How far something is, from 0 to 1.
pub fn progress_bar(theme: Theme, ratio: f32) -> Div {
    div()
        .w_full()
        .h(px(3.0))
        .rounded_full()
        .bg(theme.accent_warp.opacity(0.17))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(ratio.clamp(0.02, 1.0)))
                .rounded_full()
                .bg(theme.accent_warp),
        )
}

/// What went wrong, in a word below something small.
pub fn error_text(theme: Theme, message: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(11.0))
        .text_color(theme.accent_red)
        .child(message.into())
}

/// What went wrong with a dialog or a page.
pub fn error_strip(theme: Theme, message: impl Into<SharedString>) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded(CONTROL_RADIUS)
        .bg(theme.err_chip_bg)
        .border_1()
        .border_color(theme.accent_red.opacity(0.5))
        .text_size(px(12.0))
        .text_color(theme.accent_red)
        .child(message.into())
}

fn button_base(id: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .h(CONTROL_H)
        .px(px(12.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .border_1()
        .text_size(px(12.0))
        .whitespace_nowrap()
}

fn primary_base(theme: Theme, id: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id)
        .px(px(14.0))
        .bg(theme.accent_fill)
        .border_color(theme.accent_fill)
        .shadow(theme.card_shadow())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.accent_fg)
        .hover(|s| s.opacity(0.9))
}

fn secondary_base(theme: Theme, id: impl Into<SharedString>) -> Stateful<Div> {
    button_base(id)
        .bg(theme.popup_bg)
        .border_color(theme.border_subtle)
        .shadow(theme.card_shadow())
        .text_color(theme.text_primary)
        .hover(move |s| s.bg(theme.hover_bg).border_color(theme.border_strong))
}

/// The one emphasized action of a dialog or page.
pub fn primary_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    primary_base(theme, id)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.into())
}

/// The same with an icon.
pub fn primary_icon_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    svg: &'static [u8],
    label: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    primary_base(theme, id)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon(svg, px(13.0), theme.accent_fg))
        .child(label.into())
}

/// Any other button.
pub fn secondary_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    secondary_base(theme, id)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.into())
}

/// The same with an icon.
pub fn secondary_icon_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    svg: &'static [u8],
    label: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    secondary_base(theme, id)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon(svg, px(13.0), theme.text_secondary))
        .child(label.into())
}

/// The same with nothing but an icon, as wide as it is high.
pub fn square_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    svg: &'static [u8],
    color: Hsla,
    tooltip: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    secondary_base(theme, id)
        .w(CONTROL_H)
        .px_0()
        .tooltip(make_tooltip(tooltip, theme))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon(svg, px(14.0), color))
}

/// Stops something, or opens the way to something destructive, which is asked about once more.
pub fn red_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    svg: &'static [u8],
    label: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    button_base(id)
        .bg(theme.err_chip_bg)
        .border_color(theme.accent_red.opacity(0.3))
        .text_color(theme.accent_red)
        .hover(move |s| s.border_color(theme.accent_red))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon(svg, px(13.0), theme.accent_red))
        .child(label.into())
}

/// Does something destructive.
pub fn danger_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    button_base(id)
        .px(px(14.0))
        .bg(theme.danger_fill)
        .border_color(theme.danger_fill)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.danger_fg)
        .hover(|s| s.opacity(0.9))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.into())
}

/// A small button where there is no room for words. `tooltip` says what it does, unless that is
/// plain (`""`).
pub fn icon_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    svg_data: &'static [u8],
    tooltip: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let tooltip: SharedString = tooltip.into();
    let color = match active {
        true => theme.accent_warp,
        false => theme.text_secondary,
    };
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(24.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .when(active, |el| el.bg(theme.chosen_bg))
        .hover(move |s| s.bg(theme.hover_bg))
        .when(!tooltip.is_empty(), |el| {
            el.tooltip(make_tooltip(tooltip, theme))
        })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon(svg_data, px(13.5), color))
}

/// An icon in a box of its own, for the one thing that can be done with something.
pub fn boxed_icon_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    svg_data: &'static [u8],
    tooltip: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(SMALL_H)
        .rounded(px(5.0))
        .cursor_pointer()
        .bg(theme.app_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .hover(move |s| s.bg(theme.chosen_bg).border_color(theme.accent_warp))
        .tooltip(make_tooltip(tooltip, theme))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(icon(svg_data, px(12.0), theme.accent_warp))
}

/// A few choices of which one applies. Takes [`segment`]s.
pub fn segmented(theme: Theme) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(29.0))
        .p(px(2.0))
        .rounded(CONTROL_RADIUS)
        .bg(theme.app_bg)
        .border_1()
        .border_color(theme.border_subtle)
}

/// One of the choices in a [`segmented`] control.
pub fn segment(
    theme: Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    chosen: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .h_full()
        .px(px(10.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .text_size(px(11.0))
        .whitespace_nowrap()
        .map(|el| match chosen {
            true => el
                .bg(theme.active_tab_bg)
                .shadow(theme.card_shadow())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_command),
            false => el
                .text_color(theme.text_secondary)
                .hover(move |s| s.text_color(theme.text_command)),
        })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.into())
}

/// Outlined, and tinted in the accent colour when it is `chosen`: the way of tiles and chips.
pub fn choice(theme: Theme, el: Stateful<Div>, chosen: bool) -> Stateful<Div> {
    let el = el.cursor_pointer().border_1();
    match chosen {
        true => el
            .bg(theme.chosen_bg)
            .border_color(theme.accent_warp)
            .text_color(theme.chosen_text),
        false => el
            .bg(theme.app_bg)
            .border_color(theme.border_subtle)
            .text_color(theme.text_secondary)
            .hover(move |s| s.border_color(theme.accent_warp)),
    }
}

/// [`tile`]s next to each other, all of one width.
pub fn tiles() -> Div {
    div().flex().w_full().min_w_0().gap(px(7.0))
}

/// One of a few big choices.
pub fn tile(
    theme: Theme,
    id: impl Into<ElementId>,
    svg: Option<&'static [u8]>,
    label: impl Into<SharedString>,
    chosen: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let color = match chosen {
        true => theme.chosen_text,
        false => theme.text_secondary,
    };
    choice(theme, div().id(id.into()), chosen)
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .justify_center()
        .gap(px(7.0))
        .h(px(if svg.is_some() { 37.0 } else { 33.0 }))
        .px_2()
        .rounded(CONTROL_RADIUS)
        .text_size(px(12.0))
        .when(chosen, |el| el.font_weight(FontWeight::SEMIBOLD))
        .on_mouse_down(MouseButton::Left, on_click)
        .children(svg.map(|svg| icon(svg, px(14.0), color)))
        .child(div().min_w_0().truncate().child(label.into()))
}

/// A choice that takes a sentence to explain.
pub fn wide_tile(
    theme: Theme,
    id: impl Into<ElementId>,
    title: impl IntoElement,
    detail: impl Into<SharedString>,
    chosen: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    choice(theme, div().id(id.into()), chosen)
        .flex()
        .items_center()
        .gap_3()
        .px(px(13.0))
        .py(px(9.0))
        .rounded(CONTROL_RADIUS)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(!chosen, |el| el.text_color(theme.text_command))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(detail.into()),
                ),
        )
        .when(chosen, |el| {
            el.child(icon(Icons::CHECK, px(13.0), theme.accent_warp))
        })
}

/// A row in a list to choose from. What is chosen can also carry a [`check_mark`].
pub fn choice_row(theme: Theme, id: impl Into<ElementId>, chosen: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .min_h(px(28.0))
        .px_2()
        .rounded(CONTROL_RADIUS)
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(theme.text_primary)
        .map(|el| match chosen {
            true => el.bg(theme.chosen_bg).text_color(theme.chosen_text),
            false => el.hover(move |s| s.bg(theme.hover_bg)),
        })
}

pub fn check_mark(theme: Theme) -> impl IntoElement {
    icon(Icons::CHECK, px(12.0), theme.accent_warp)
}

/// Something that can be done with one row of a list, or with a part of a page.
pub fn row_action(
    theme: Theme,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(SMALL_H)
        .px(px(8.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .bg(theme.app_bg)
        .border_1()
        .border_color(theme.border_subtle)
        .text_size(px(11.0))
        .whitespace_nowrap()
        .text_color(theme.text_secondary)
        .hover(move |s| {
            s.border_color(theme.accent_warp)
                .text_color(theme.accent_warp)
        })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.into())
}

/// Something that can be put into an input with a click, or one of several things that apply.
pub fn suggestion(
    theme: Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    chosen: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    chip(theme, id, chosen)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.into())
}

/// The box of a [`suggestion`], for more than words.
pub fn chip(theme: Theme, id: impl Into<ElementId>, chosen: bool) -> Stateful<Div> {
    choice(theme, div().id(id.into()), chosen)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(5.0))
        .h(px(25.0))
        .px(px(9.0))
        .rounded(px(5.0))
        .text_size(px(11.0))
        .whitespace_nowrap()
        .when(chosen, |el| el.font_weight(FontWeight::MEDIUM))
}

/// Production, wherever a host or a group of it is named.
pub fn production_tag(theme: Theme) -> Div {
    tag("生产", theme.err_chip_bg, theme.accent_red)
}

/// A word about something, small and tinted, behind its name.
pub fn tag(text: impl Into<SharedString>, bg: Hsla, color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .px(px(5.0))
        .rounded(px(3.0))
        .bg(bg)
        .text_size(px(10.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .whitespace_nowrap()
        .child(text.into())
}

/// The dot in the colour of a state or of a group.
pub fn dot(size: f32, color: impl Into<Hsla>) -> Div {
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded_full()
        .bg(color.into())
}

/// How much of something is taken, in percent.
pub fn meter(percent: f32, height: f32, color: Hsla) -> Div {
    div()
        .w_full()
        .h(px(height))
        .rounded(px(3.0))
        .bg(color.opacity(0.17))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative((percent / 100.0).clamp(0.0, 1.0)))
                .rounded(px(3.0))
                .bg(color),
        )
}

/// The box around a single-line input.
pub fn input_box(theme: Theme, focused: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .h(CONTROL_H)
        .px(px(10.0))
        .rounded(CONTROL_RADIUS)
        .cursor_text()
        .bg(theme.app_bg)
        .border_1()
        .border_color(match focused {
            true => theme.accent_warp,
            false => theme.border_strong,
        })
        .text_size(px(12.0))
        .text_color(theme.text_command)
}

/// Shows what is chosen. Pressing it pulls down a [`menu`] with the other choices.
pub fn popup_btn(
    theme: Theme,
    id: impl Into<SharedString>,
    is_open: bool,
    label: impl IntoElement,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    input_box(theme, is_open)
        .id(id.into())
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, on_click)
        .child(div().flex_1().min_w_0().child(label))
        .child(icon(Icons::CHEVRON_DOWN, px(12.0), theme.text_muted))
}

/// The box around the lines of a menu, which are [`choice_row`]s.
pub fn menu(theme: Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .p_1()
        .rounded(px(9.0))
        .bg(theme.popup_bg)
        .border_1()
        .border_color(theme.border_strong)
        .shadow(theme.popover_shadows())
}

/// Between two groups of a [`menu`].
pub fn menu_divider(theme: Theme) -> Div {
    div().h(px(1.0)).mx_2().my_1().bg(theme.border_subtle)
}

/// `−  16  +`
pub fn stepper(
    theme: Theme,
    id: &'static str,
    value: impl Into<SharedString>,
    on_less: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    on_more: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let step = |way: usize, sign: &'static str| {
        div()
            .id((id, way))
            .flex()
            .items_center()
            .justify_center()
            .w(px(26.0))
            .h_full()
            .rounded(px(4.5))
            .cursor_pointer()
            .text_size(px(14.0))
            .text_color(theme.text_secondary)
            .hover(move |s| s.bg(theme.hover_bg).text_color(theme.text_command))
            .child(sign)
    };
    segmented(theme)
        .child(step(0, "−").on_mouse_down(MouseButton::Left, on_less))
        .child(
            div()
                .min_w(px(40.0))
                .text_center()
                .text_size(px(12.0))
                .text_color(theme.text_command)
                .child(value.into()),
        )
        .child(step(1, "+").on_mouse_down(MouseButton::Left, on_more))
}

/// Something that is either on or off, at the end of its row.
pub fn toggle_switch(
    theme: Theme,
    id: impl Into<SharedString>,
    on: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .w(px(34.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded_full()
        .cursor_pointer()
        .bg(match on {
            true => theme.accent_fill,
            false => theme.border_strong,
        })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(
            div()
                .ml(px(if on { 14.0 } else { 0.0 }))
                .size(px(16.0))
                .rounded_full()
                .bg(rgb(0xffffff))
                .shadow(theme.thumb_shadow()),
        )
}

/// Checkbox glyph; wrap it in a clickable row or use [`checkbox_row`].
pub fn checkbox(theme: Theme, checked: bool) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(15.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(if checked {
            theme.accent_fill
        } else {
            theme.border_strong
        })
        .bg(if checked {
            theme.accent_fill
        } else {
            theme.app_bg
        })
        .when(checked, |el| {
            el.child(icon(Icons::CHECK, px(10.5), theme.accent_fg))
        })
}

/// The [`checkbox`] of something of which only a part is ticked.
pub fn half_checkbox(theme: Theme) -> Div {
    checkbox(theme, false)
        .bg(theme.accent_fill)
        .border_color(theme.accent_fill)
        .child(
            div()
                .w(px(7.0))
                .h(px(1.5))
                .rounded_full()
                .bg(theme.accent_fg),
        )
}

/// Checkbox with a clickable label.
pub fn checkbox_row(
    theme: Theme,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    checked: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(theme.text_primary)
        .on_mouse_down(MouseButton::Left, on_click)
        .child(checkbox(theme, checked))
        .child(label.into())
}

/// Text caret for the custom single-line inputs.
pub fn caret(theme: Theme, height: f32) -> Div {
    div()
        .flex_shrink_0()
        .w(px(1.5))
        .h(px(height))
        .bg(theme.accent_warp)
}

/// Placeholder shown inside an empty input, right after the caret.
pub fn placeholder(theme: Theme, text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .ml(px(2.0))
        .text_color(theme.text_muted)
        .opacity(0.75)
        .truncate()
        .child(text.into())
}

/// Single-line text that keeps its tail visible (`…/conf.d/default.conf`) when space runs out:
/// right for paths, and for typed input whose caret sits at the end.
pub fn tail_text(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_start()
        .child(text.into())
}

/// What a key does, for the footer of a popover.
pub fn key_hint(theme: Theme, key: &'static str, action: &'static str) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.0))
        .text_size(px(11.0))
        .text_color(theme.text_muted)
        .child(div().text_color(theme.text_secondary).child(key))
        .child(action)
}

/// `label` with the letters that match what is being looked for set off.
pub fn matched_text(theme: Theme, label: &str, matched: &[usize]) -> StyledText {
    let hit = HighlightStyle {
        color: Some(theme.text_command),
        font_weight: Some(FontWeight::BOLD),
        ..HighlightStyle::default()
    };
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (idx, (at, ch)) in label.char_indices().enumerate() {
        if !matched.contains(&idx) {
            continue;
        }
        let end = at + ch.len_utf8();
        match runs.last_mut() {
            Some(run) if run.end == at => run.end = end,
            _ => runs.push(at..end),
        }
    }
    StyledText::new(label.to_string()).with_highlights(runs.into_iter().map(|run| (run, hit)))
}

/// What to say where nothing is yet, and what to do about it unless that is plain (`""`).
pub fn empty_state(
    theme: Theme,
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
) -> Div {
    let hint: SharedString = hint.into();
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .px_6()
        .py_8()
        .text_center()
        .child(
            div()
                .text_size(px(12.5))
                .text_color(theme.text_muted)
                .child(title.into()),
        )
        .when(!hint.is_empty(), |el| {
            el.child(
                div()
                    .max_w(px(320.0))
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(hint),
            )
        })
}

/// Compact run time: `76ms`, `3.3s`, `2m5s`.
pub fn duration_label(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m{}s", secs / 60, secs % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::duration_label;

    #[test]
    fn duration_labels_stay_short_at_every_scale() {
        assert_eq!(duration_label(76), "76ms");
        assert_eq!(duration_label(3_280), "3.3s");
        assert_eq!(duration_label(125_000), "2m5s");
    }
}
