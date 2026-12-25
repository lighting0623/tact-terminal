//! A command with its output. While the beginning of a long output is above what can be seen, the
//! command stays at the upper edge, so that it can always be seen what the output belongs to.

use std::ops::Range;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, CursorStyle, Display, Element, ElementId,
    FlexDirection, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement,
    LayoutId, MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle, Style, Window, fill, point,
    px, relative, size,
};

/// Room above and below the command while it stays at the upper edge.
const PINNED_PY: f32 = 9.0;
/// An output that is not this many times as tall as its command scrolls away together with it.
const LONG: f32 = 3.0;
/// How much of what can be seen the command may take up.
const MAX_SHARE: f32 = 0.4;

pub struct PinnedHead {
    head: AnyElement,
    /// Stands in at the upper edge for a command that is too long to stay there as a whole.
    short: Option<AnyElement>,
    /// Lies on top of the head and goes along with it.
    tools: Option<AnyElement>,
    body: Option<AnyElement>,
    /// Of the area around it. Without one it is all about what is visible of that area.
    scroll: Option<ScrollHandle>,
    /// How far the block goes on above the head and below the output.
    padding: f32,
    line: Hsla,
}

impl PinnedHead {
    pub fn new(head: impl IntoElement, line: Hsla) -> Self {
        Self {
            head: head.into_any_element(),
            short: None,
            tools: None,
            body: None,
            scroll: None,
            padding: 0.0,
            line,
        }
    }

    pub fn short(mut self, short: Option<impl IntoElement>) -> Self {
        self.short = short.map(IntoElement::into_any_element);
        self
    }

    pub fn tools(mut self, tools: impl IntoElement) -> Self {
        self.tools = Some(tools.into_any_element());
        self
    }

    pub fn body(mut self, body: Option<impl IntoElement>) -> Self {
        self.body = body.map(IntoElement::into_any_element);
        self
    }

    /// A click on the command at the upper edge scrolls back to where its output begins.
    pub fn scrolled_by(mut self, scroll: ScrollHandle) -> Self {
        self.scroll = Some(scroll);
        self
    }

    pub fn padding(mut self, padding: f32) -> Self {
        self.padding = padding;
        self
    }
}

pub struct PinnedLayout {
    head: LayoutId,
    tools: Option<LayoutId>,
    body: Option<LayoutId>,
}

/// The command at the upper edge.
pub struct Pinned {
    hitbox: Hitbox,
    /// Of the buttons on top of it, which mean something else.
    tools: Bounds<Pixels>,
    /// What is left for the output.
    below: ContentMask<Pixels>,
    /// How far it is up to where the block begins.
    to_start: Pixels,
    /// The end of the output is already pushing it out.
    is_leaving: bool,
    is_short: bool,
}

/// Where the command goes that belongs to what is at the upper edge of `view`, and `None` as long
/// as it can be seen in its own place. The `end` of its block pushes it out.
fn pinned_top(
    head: Range<f32>,
    pinned_h: f32,
    body_h: f32,
    end: f32,
    view: Range<f32>,
) -> Option<f32> {
    let top = view.start + PINNED_PY;
    let is_away = head.start < top && head.end <= top + pinned_h;
    let is_long = body_h >= pinned_h * LONG;
    let has_room = pinned_h + PINNED_PY * 2.0 <= (view.end - view.start) * MAX_SHARE;
    (is_away && is_long && has_room && end > view.start)
        .then(|| top.min(end - PINNED_PY - pinned_h))
}

impl Element for PinnedHead {
    type RequestLayoutState = PinnedLayout;
    type PrepaintState = Option<Pinned>;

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
        let mut request = |part: &mut Option<AnyElement>| {
            part.as_mut()
                .map(|element| element.request_layout(window, cx))
        };
        let tools = request(&mut self.tools);
        let body = request(&mut self.body);
        let head = self.head.request_layout(window, cx);
        let mut style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            ..Style::default()
        };
        style.size.width = relative(1.0).into();
        let parts = [Some(head), body, tools].into_iter().flatten();
        let layout = window.request_layout(style, parts, cx);
        (layout, PinnedLayout { head, tools, body })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let visible = window.content_mask();
        let view = match &self.scroll {
            Some(scroll) => scroll.bounds(),
            None => visible.bounds,
        };
        let head = window.layout_bounds(layout.head);
        let pinned = layout.body.and_then(|body| {
            let end = bounds.bottom() + px(self.padding);
            if head.top() >= view.top() + px(PINNED_PY) || end <= view.top() {
                return None;
            }
            let short_h = self.short.as_mut().map(|short| {
                let room = size(
                    AvailableSpace::Definite(bounds.size.width),
                    AvailableSpace::MinContent,
                );
                short.layout_as_root(room, window, cx).height
            });
            let pinned_h = short_h.unwrap_or(head.size.height).min(head.size.height);
            let top = pinned_top(
                f32::from(head.top())..f32::from(head.bottom()),
                f32::from(pinned_h),
                f32::from(window.layout_bounds(body).size.height),
                f32::from(end),
                f32::from(view.top())..f32::from(view.bottom()),
            )?;
            Some((px(top), pinned_h))
        });

        let Some((top, pinned_h)) = pinned else {
            let parts = [self.body.as_mut(), self.tools.as_mut()];
            for part in [&mut self.head]
                .into_iter()
                .chain(parts.into_iter().flatten())
            {
                part.prepaint(window, cx);
            }
            return None;
        };

        let edge = top + pinned_h + px(PINNED_PY);
        let mut below = visible;
        below.bounds.origin.y = edge.max(visible.bounds.top());
        below.bounds.size.height = (visible.bounds.bottom() - below.bounds.top()).max(px(0.0));
        if let Some(body) = &mut self.body {
            window.with_content_mask(Some(below), |window| {
                body.prepaint(window, cx);
            });
        }

        let area = Bounds::from_corners(
            point(visible.bounds.left(), view.top()),
            point(visible.bounds.right(), edge),
        );
        let hitbox = window.insert_hitbox(area, HitboxBehavior::Normal);
        let is_short = pinned_h < head.size.height;
        let moved: Point<Pixels> = point(px(0.0), top - head.top());
        if is_short && let Some(short) = &mut self.short {
            short.prepaint_at(point(head.left(), top), window, cx);
        }
        let tools = window.with_element_offset(moved, |window| {
            if !is_short {
                self.head.prepaint(window, cx);
            }
            if let Some(tools) = &mut self.tools {
                tools.prepaint(window, cx);
            }
            layout.tools.map(|tools| window.layout_bounds(tools))
        });
        Some(Pinned {
            hitbox,
            tools: tools.unwrap_or_default(),
            below,
            to_start: view.top() - (head.top() - px(self.padding)),
            is_leaving: top < view.top() + px(PINNED_PY),
            is_short,
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        pinned: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(pinned) = pinned.take() else {
            let parts = [self.body.as_mut(), self.tools.as_mut()];
            for part in [&mut self.head]
                .into_iter()
                .chain(parts.into_iter().flatten())
            {
                part.paint(window, cx);
            }
            return;
        };

        if let Some(body) = &mut self.body {
            window.with_content_mask(Some(pinned.below), |window| body.paint(window, cx));
        }
        let area = pinned.hitbox.bounds;
        if !pinned.is_leaving {
            let line = Bounds::new(
                point(area.left(), area.bottom() - px(1.0)),
                size(area.size.width, px(1.0)),
            );
            window.paint_quad(fill(line, self.line));
        }
        if let Some(scroll) = self.scroll.clone() {
            window.set_cursor_style(CursorStyle::PointingHand, &pinned.hitbox);
            let view = window.current_view();
            let (hitbox, tools, to_start) = (pinned.hitbox, pinned.tools, pinned.to_start);
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase.bubble()
                    && ev.button == MouseButton::Left
                    && hitbox.is_hovered(window)
                    && !tools.contains(&ev.position)
                {
                    let at = scroll.offset();
                    scroll.set_offset(point(at.x, at.y + to_start));
                    cx.notify(view);
                }
            });
        }
        match &mut self.short {
            Some(short) if pinned.is_short => short.paint(window, cx),
            _ => self.head.paint(window, cx),
        }
        if let Some(tools) = &mut self.tools {
            tools.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command of 50 at `top` with an output of `body_h`, in a view from 100 to 900.
    fn at(top: f32, body_h: f32) -> Option<f32> {
        let end = top + 50.0 + body_h + 13.0;
        pinned_top(top..top + 50.0, 50.0, body_h, end, 100.0..900.0)
    }

    #[test]
    fn a_command_stays_when_its_output_goes_on() {
        assert_eq!(at(300.0, 2000.0), None);
        assert_eq!(at(109.0, 2000.0), None, "it is just there on its own");
        assert_eq!(at(108.0, 2000.0), Some(109.0));
        assert_eq!(at(-900.0, 2000.0), Some(109.0));
    }

    #[test]
    fn the_end_of_the_output_takes_it_along() {
        // Its lower edge with the room below it is where the block ends.
        assert_eq!(at(-1955.0, 2000.0), Some(108.0 - 59.0));
        // Nothing is left to be seen of the block.
        assert_eq!(at(-1963.0, 2000.0), None);
        // It does not jump on the way.
        let mut last = 109.0;
        for top in (-1962..100).rev() {
            let now = at(top as f32, 2000.0).unwrap();
            assert!(now <= last && last - now <= 1.0, "{last} to {now}");
            last = now;
        }
    }

    #[test]
    fn a_short_output_goes_with_its_command() {
        assert_eq!(at(60.0, 140.0), None);
        assert_eq!(at(60.0, 150.0), Some(109.0));
    }

    #[test]
    fn little_room_is_left_to_the_output() {
        let head = -500.0..-450.0;
        let within = |bottom| pinned_top(head.clone(), 50.0, 2000.0, 1513.0, 100.0..bottom);
        assert_eq!(within(260.0), None);
        assert_eq!(within(280.0), Some(109.0));
    }

    #[test]
    fn a_long_command_is_replaced_once_all_of_it_is_gone() {
        // It is 400 tall, and 100 of it are left at the upper edge.
        let top = |head: f32| pinned_top(head..head + 400.0, 100.0, 2000.0, 9999.0, 100.0..900.0);
        assert_eq!(top(0.0), None, "300 of it can still be seen");
        assert_eq!(top(-190.0), None);
        assert_eq!(top(-191.0), Some(109.0));
    }
}
