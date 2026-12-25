use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, BorderStyle, Bounds, Element, ElementId, ElementInputHandler, Entity, FocusHandle, Font,
    FontFeatures, FontStyle, FontWeight, GlobalElementId, Hsla, InspectorElementId, LayoutId,
    Pixels, Point, ShapedLine, SharedString, Size, StrikethroughStyle, Style, TextAlign, TextRun,
    UnderlineStyle, Window, fill, outline, point, px, rgb, rgba, size,
};
use term_core::{CellFlags, TermColor, TermLine};

use crate::selection::{Span, selected_cols};
use crate::settings::CursorStyleSetting;
use crate::theme::Theme;
use crate::workspace::WorkspaceView;

#[inline]
fn snap_px(val: f32, scale: f32) -> f32 {
    (val * scale).round() / scale
}

/// The width of a cell and the height of a line for a font and its size.
pub fn measure_cell_metrics(
    window: &Window,
    font_family: &str,
    font_size: f32,
    line_height_ratio: f32,
) -> (f32, f32) {
    let family = SharedString::from(font_family.to_string());
    let line_h = (font_size * line_height_ratio).round().max(font_size + 3.0);
    (cell_width(window, &family, font_size), line_h)
}

/// Exactly as wide as a letter. Rounded, it would be off by a whole letter at the end of a line.
fn cell_width(window: &Window, family: &SharedString, font_size: f32) -> f32 {
    let font = mono_font(family, FontWeight::NORMAL, FontStyle::Normal);
    let font_id = window.text_system().resolve_font(&font);
    window
        .text_system()
        .advance(font_id, px(font_size), 'm')
        .map_or(font_size * 0.605, |advance| f32::from(advance.width))
        .max(4.0)
}

pub fn mono_font(family: &SharedString, weight: FontWeight, style: FontStyle) -> Font {
    Font {
        family: family.clone(),
        features: FontFeatures::default(),
        fallbacks: None,
        weight,
        style,
    }
}

/// Neighbouring cells of a line that have something in the same color: `(start, end, color)`.
type Spans = Vec<(usize, usize, Hsla)>;

fn add_to_spans(spans: &mut Spans, col: usize, cells: usize, color: Hsla) {
    match spans.last_mut() {
        Some((_, end, last)) if *end == col && *last == color => *end += cells,
        _ => spans.push((col, col + cells, color)),
    }
}

/// How a character gets into its cells.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fit {
    /// Latin letters fill their cells by themselves, the font being a monospaced one.
    Natural,
    /// The font may be without it. Those of another one are put into their cells one by one.
    Narrow,
    /// Chinese characters and the like have two cells.
    Wide,
    /// It can be wider than its cell, like ①. It may reach into the next one if that `is_free`, and is
    /// made smaller otherwise.
    Alone { is_free: bool },
}

impl Fit {
    fn of(ch: char, is_wide: bool, next: Option<&term_core::Cell>) -> Self {
        match ch {
            _ if is_wide => Self::Wide,
            '\0'..='\x7f' => Self::Natural,
            // Accents, Greek, Russian, and what frames and bars are made of.
            '\u{80}'..='\u{24f}'
            | '\u{370}'..='\u{52f}'
            | '\u{2500}'..='\u{259f}'
            | '\u{2800}'..='\u{28ff}' => Self::Narrow,
            _ => Self::Alone {
                is_free: next.is_none_or(|next| matches!(next.ch, ' ' | '\0')),
            },
        }
    }
}

/// Neighbouring characters of a line that are drawn in one go.
struct Stretch {
    col: usize,
    fit: Fit,
    text: String,
    runs: Vec<TextRun>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct CachedRunKey {
    len: usize,
    family: SharedString,
    weight_bits: u32,
    italic: bool,
    color_bits: [u32; 4],
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ShapedLineKey {
    text: SharedString,
    font_size_bits: u32,
    room_bits: Option<u32>,
    scale_bits: u32,
    runs: Vec<CachedRunKey>,
}

/// Two-generation bounded CoreText/DirectWrite `ShapedLine` cache.
/// Eliminates redundant per-frame text shaping across unchanged terminal rows while keeping
/// memory strictly bounded (~2048 active rows max) and avoiding cold-cache thrashing on eviction.
struct ShapeLineCache {
    current: HashMap<ShapedLineKey, Rc<ShapedLine>>,
    previous: HashMap<ShapedLineKey, Rc<ShapedLine>>,
}

impl ShapeLineCache {
    const MAX_GEN_ENTRIES: usize = 1024;

    fn new() -> Self {
        Self {
            current: HashMap::with_capacity(256),
            previous: HashMap::new(),
        }
    }

    fn get_or_shape(
        &mut self,
        text: &SharedString,
        font_size: Pixels,
        runs: &[TextRun],
        room: Option<Pixels>,
        window: &Window,
    ) -> Rc<ShapedLine> {
        let key = ShapedLineKey {
            text: text.clone(),
            font_size_bits: f32::from(font_size).to_bits(),
            room_bits: room.map(|r| f32::from(r).to_bits()),
            scale_bits: window.scale_factor().to_bits(),
            runs: runs
                .iter()
                .map(|r| CachedRunKey {
                    len: r.len,
                    family: r.font.family.clone(),
                    weight_bits: r.font.weight.0.to_bits(),
                    italic: r.font.style == FontStyle::Italic,
                    color_bits: [
                        r.color.h.to_bits(),
                        r.color.s.to_bits(),
                        r.color.l.to_bits(),
                        r.color.a.to_bits(),
                    ],
                })
                .collect(),
        };
        if let Some(hit) = self.current.get(&key) {
            return Rc::clone(hit);
        }
        if let Some(hit) = self.previous.remove(&key) {
            let promoted = Rc::clone(&hit);
            if self.current.len() >= Self::MAX_GEN_ENTRIES {
                self.previous = std::mem::replace(
                    &mut self.current,
                    HashMap::with_capacity(Self::MAX_GEN_ENTRIES / 2),
                );
            }
            self.current.insert(key, hit);
            return promoted;
        }
        let shaped = Rc::new(
            window
                .text_system()
                .shape_line(text.clone(), font_size, runs, room),
        );
        if self.current.len() >= Self::MAX_GEN_ENTRIES {
            self.previous = std::mem::replace(
                &mut self.current,
                HashMap::with_capacity(Self::MAX_GEN_ENTRIES / 2),
            );
        }
        self.current.insert(key, Rc::clone(&shaped));
        shaped
    }
}

thread_local! {
    static SHAPE_LINE_CACHE: RefCell<ShapeLineCache> = RefCell::new(ShapeLineCache::new());
}

impl Stretch {
    fn new(col: usize, fit: Fit) -> Self {
        Self {
            col,
            fit,
            text: String::new(),
            runs: Vec::new(),
        }
    }

    /// Whether a character that fits like that can be added at its end.
    fn takes(&self, fit: Fit) -> bool {
        self.fit == fit && !matches!(fit, Fit::Alone { .. })
    }

    /// `line` is where the first cell of the line begins.
    fn paint(
        self,
        line: Point<Pixels>,
        cell: Size<Pixels>,
        font_size: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        let count = self.text.chars().count().max(1) as f32;
        let text = SharedString::from(self.text);
        let room = match self.fit {
            Fit::Natural => None,
            Fit::Narrow | Fit::Alone { .. } => Some(cell.width),
            Fit::Wide => Some(cell.width * 2.0),
        };
        let shape = |size, window: &Window| -> Rc<ShapedLine> {
            SHAPE_LINE_CACHE
                .with(|cache| cache.borrow_mut().get_or_shape(&text, size, &self.runs, room, window))
        };
        let mut shaped = shape(font_size, window);
        let mut origin = point(line.x + cell.width * self.col as f32, line.y);
        if let Some(room) = room {
            let width = shaped.width / count;
            match self.fit {
                Fit::Alone { is_free } if width > room => {
                    if !is_free {
                        shaped = shape(font_size * (room / width), window);
                    }
                }
                // A Chinese character is narrower than two cells, and stands in the middle of them.
                _ => origin.x += (room - width) / 2.0,
            }
        }
        let _ = shaped.paint(origin, cell.height, TextAlign::Left, None, window, cx);
    }
}

/// The cursor in a grid. It can be in the line below the last one.
#[derive(Clone, Copy)]
pub struct GridCursor {
    pub row: usize,
    pub col: usize,
    pub style: CursorStyleSetting,
    /// Not while something else takes the keys. It is only faint then.
    pub has_keys: bool,
}

/// Hardware-accelerated Metal GPU terminal grid element.
///
/// Renders Warp Block outputs, Classic PTY, and Alt-Screen apps (`vim`/`htop`/`tmux`)
/// directly via GPUI's Metal `paint_quad` + `TextSystem::shape_line` glyph-atlas pipeline
/// with viewport culling, zero per-run font allocations, GPU mouse text-selection quads,
/// and exact screen-bounds recording for drag/click selection.
pub struct TerminalGridElement {
    lines: Arc<Vec<TermLine>>,
    theme: Theme,
    font_family: SharedString,
    font_size: Pixels,
    line_height: Pixels,
    /// Pre-measured cell width from the workspace metrics cache (avoids N CoreText lookups/frame!).
    precomputed_cell_w: Option<Pixels>,
    cursor: Option<GridCursor>,
    selection: Option<Span>,
    /// `(row, start_col, end_col_exclusive, is_current_active_match)`
    search_highlights: Vec<(usize, usize, usize, bool)>,
    bounds_slot: Option<Rc<Cell<Bounds<Pixels>>>>,
}

impl TerminalGridElement {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        lines: Arc<Vec<TermLine>>,
        theme: Theme,
        font_family: impl Into<SharedString>,
        font_size: f32,
        line_height: f32,
        cursor: Option<GridCursor>,
        selection: Option<Span>,
        bounds_slot: Option<Rc<Cell<Bounds<Pixels>>>>,
    ) -> Self {
        Self {
            lines,
            theme,
            font_family: font_family.into(),
            font_size: px(font_size),
            line_height: px(line_height),
            precomputed_cell_w: None,
            cursor,
            selection,
            search_highlights: Vec::new(),
            bounds_slot,
        }
    }

    pub fn with_cell_width(mut self, cell_w: f32) -> Self {
        if cell_w >= 4.0 {
            self.precomputed_cell_w = Some(px(cell_w));
        }
        self
    }

    pub fn with_search_highlights(mut self, highlights: Vec<(usize, usize, usize, bool)>) -> Self {
        self.search_highlights = highlights;
        self
    }
}

impl Element for TerminalGridElement {
    type RequestLayoutState = ();
    type PrepaintState = Pixels; // measured cell width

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
        let total_h = px(f32::from(self.line_height) * self.lines.len().max(1) as f32);
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = total_h.into();
        style.flex_shrink = 0.0;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(slot) = &self.bounds_slot {
            slot.set(bounds);
        }
        if let Some(cw) = self.precomputed_cell_w {
            return cw;
        }
        px(cell_width(
            window,
            &self.font_family,
            f32::from(self.font_size),
        ))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        cell_width: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(slot) = &self.bounds_slot {
            slot.set(bounds);
        }
        let scale = window.scale_factor().max(1.0);
        let cell_w = *cell_width;
        let line_h = self.line_height;
        let vp_h = f32::from(window.viewport_size().height);
        let origin_x = px(snap_px(f32::from(bounds.origin.x), scale));
        let origin_y = px(snap_px(f32::from(bounds.origin.y), scale));
        // Where a cell begins, on a whole pixel: what is painted there has sharp edges.
        let edge = |col: usize| {
            let x = f32::from(origin_x) + col as f32 * f32::from(cell_w);
            px(snap_px(x, scale))
        };

        // Pre-build the 4 font variants ONCE per paint call (zero String allocations in hot loop!)
        let font_normal = mono_font(&self.font_family, FontWeight::NORMAL, FontStyle::Normal);
        let font_bold = mono_font(&self.font_family, FontWeight::BOLD, FontStyle::Normal);
        let font_italic = mono_font(&self.font_family, FontWeight::NORMAL, FontStyle::Italic);
        let font_bold_italic = mono_font(&self.font_family, FontWeight::BOLD, FontStyle::Italic);
        // How far below the top of a line it is underlined and struck through.
        let (under_y, through_y) = {
            let text_system = window.text_system();
            let id = text_system.resolve_font(&font_normal);
            let ascent = text_system.ascent(id, self.font_size);
            let descent = text_system.descent(id, self.font_size).abs();
            let baseline = (line_h - ascent - descent) / 2.0 + ascent;
            (baseline + descent * 0.618, (ascent * 0.5 + baseline) * 0.5)
        };

        let match_bg: Hsla = if self.theme.is_light() {
            rgba(0xf5b80066).into()
        } else {
            rgba(0xf5c54252).into()
        };
        let active_match_bg: Hsla = rgb(0xff9f1c).into();

        for (row_idx, line) in self.lines.iter().enumerate() {
            let y = px(snap_px(
                f32::from(origin_y) + row_idx as f32 * f32::from(line_h),
                scale,
            ));
            let y_f = f32::from(y);
            // GPU viewport culling: skip rows entirely off-screen!
            if y_f + f32::from(line_h) < -f32::from(line_h) || y_f > vp_h + f32::from(line_h) {
                continue;
            }

            // 0. Paint mouse-drag text selection highlight quad on GPU
            if let Some(span) = self.selection
                && (span.0.0..=span.1.0).contains(&row_idx)
            {
                let cols = selected_cols(line, row_idx, span);
                // An empty line in between shows that it is selected, too.
                if !cols.is_empty() || cols.end == 0 {
                    let (x0, x1) = (edge(cols.start), edge(cols.end.max(1)));
                    window.paint_quad(fill(
                        Bounds::new(point(x0, y), size(x1 - x0, line_h)),
                        self.theme.selection_bg,
                    ));
                }
            }

            // 0b. Paint Cmd+F search highlights on GPU (normal = amber, active = vivid orange)
            for &(h_row, start_col, end_col, is_active) in &self.search_highlights {
                if h_row == row_idx && end_col > start_col {
                    let hx = edge(start_col);
                    let hw = edge(end_col) - hx;
                    let quad_bounds = Bounds::new(
                        point(hx, y + px(1.0)),
                        size(hw.max(px(4.0)), (line_h - px(2.0)).max(px(8.0))),
                    );
                    window.paint_quad(fill(
                        quad_bounds,
                        if is_active { active_match_bg } else { match_bg },
                    ));
                }
            }

            // Find last non-empty cell so trailing default spaces don't waste GPU work
            let mut last_non_blank = 0usize;
            for (c_idx, cell) in line.cells.iter().enumerate() {
                if cell.ch != ' '
                    || cell.bg != TermColor::Default
                    || cell.flags.contains(CellFlags::INVERSE)
                    || cell.flags.contains(CellFlags::UNDERLINE)
                {
                    last_non_blank = c_idx + 1;
                }
            }

            if last_non_blank > 0 {
                let mut stretches: Vec<Stretch> = Vec::new();
                let mut bg_quads = Spans::new();
                let mut underlined = Spans::new();
                let mut struck_through = Spans::new();

                let mut col = 0usize;
                while col < last_non_blank {
                    let cell = &line.cells[col];
                    if cell.flags.is_spacer() {
                        col += 1;
                        continue;
                    }
                    let is_wide = cell.flags.contains(CellFlags::WIDE_CHAR);
                    let cell_cols = if is_wide { 2 } else { 1 };

                    let (mut fg, bg_opt) =
                        resolve_cell_colors(cell.fg, cell.bg, cell.flags, self.theme);
                    // Ensure dark text on bright active Cmd+F orange match highlight (zero scan when empty!)
                    let in_active_match = !self.search_highlights.is_empty()
                        && self.search_highlights.iter().any(|&(hr, sc, ec, act)| {
                            act && hr == row_idx && col >= sc && col < ec
                        });
                    if in_active_match {
                        fg = rgb(0x111318).into();
                    } else if cell.flags.contains(CellFlags::DIM) {
                        fg.a *= 0.62;
                    }

                    if let Some(bg_col) = bg_opt {
                        add_to_spans(&mut bg_quads, col, cell_cols, bg_col);
                    }
                    if cell.flags.contains(CellFlags::UNDERLINE) {
                        add_to_spans(&mut underlined, col, cell_cols, fg);
                    }
                    if cell.flags.contains(CellFlags::STRIKETHROUGH) {
                        add_to_spans(&mut struck_through, col, cell_cols, fg);
                    }

                    let ch = if cell.ch == '\0' { ' ' } else { cell.ch };
                    let ch_len = ch.len_utf8();
                    let fit = Fit::of(ch, is_wide, line.cells.get(col + 1));
                    if !stretches.last().is_some_and(|last| last.takes(fit)) {
                        stretches.push(Stretch::new(col, fit));
                    }
                    let Some(Stretch { text, runs, .. }) = stretches.last_mut() else {
                        break;
                    };
                    text.push(ch);

                    let is_bold = cell.flags.contains(CellFlags::BOLD);
                    let is_italic = cell.flags.contains(CellFlags::ITALIC);
                    let weight = if is_bold {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    };
                    let style = if is_italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    };
                    if let Some(last_run) = runs.last_mut()
                        && last_run.color == fg
                        && last_run.font.weight == weight
                        && last_run.font.style == style
                    {
                        last_run.len += ch_len;
                    } else {
                        let font = match (is_bold, is_italic) {
                            (false, false) => font_normal.clone(),
                            (true, false) => font_bold.clone(),
                            (false, true) => font_italic.clone(),
                            (true, true) => font_bold_italic.clone(),
                        };
                        runs.push(TextRun {
                            len: ch_len,
                            font,
                            color: fg,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        });
                    }

                    col += 1;
                }

                // 1. Paint colored cell backgrounds as batched Metal GPU quads
                for (start_col, end_col, bg_col) in bg_quads {
                    let (x0, x1) = (edge(start_col), edge(end_col));
                    let quad = Bounds::new(point(x0, y), size(x1 - x0, line_h));
                    window.paint_quad(fill(quad, bg_col));
                }

                // 2. The text on top of them
                for stretch in stretches {
                    let cell = size(cell_w, line_h);
                    stretch.paint(point(origin_x, y), cell, self.font_size, window, cx);
                }
                for (start_col, end_col, color) in underlined {
                    let style = UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(color),
                        wavy: false,
                    };
                    let x0 = edge(start_col);
                    let width = edge(end_col) - x0;
                    window.paint_underline(point(x0, y + under_y), width, &style);
                }
                for (start_col, end_col, color) in struck_through {
                    let style = StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(color),
                    };
                    let x0 = edge(start_col);
                    let width = edge(end_col) - x0;
                    window.paint_strikethrough(point(x0, y + through_y), width, &style);
                }
            }
        }

        // 3. Paint the cursor on top of the text
        if let Some(cursor) = self.cursor {
            let line = self.lines.get(cursor.row);
            let under = line.and_then(|line| line.cells.get(cursor.col));
            let is_wide = under.is_some_and(|cell| cell.flags.contains(CellFlags::WIDE_CHAR));
            let x = edge(cursor.col);
            let width = edge(cursor.col + if is_wide { 2 } else { 1 }) - x;
            let y = px(snap_px(
                f32::from(origin_y) + cursor.row as f32 * f32::from(line_h),
                scale,
            ));
            let mut color = match cursor.has_keys {
                true => self.theme.accent_warp,
                false => self.theme.border_strong,
            };
            let shape = match cursor.style {
                CursorStyleSetting::Bar => {
                    Bounds::new(point(x, y + px(1.5)), size(px(2.0), line_h - px(3.0)))
                }
                CursorStyleSetting::Underline => {
                    Bounds::new(point(x, y + line_h - px(2.5)), size(width, px(2.0)))
                }
                CursorStyleSetting::Block => {
                    color.a *= 0.85;
                    Bounds::new(point(x, y + px(1.0)), size(width, line_h - px(2.0)))
                }
            };
            let is_block = cursor.style == CursorStyleSetting::Block;
            window.paint_quad(match is_block && !cursor.has_keys {
                true => outline(shape, color, BorderStyle::Solid),
                false => fill(shape, color),
            });

            if is_block
                && cursor.has_keys
                && let Some(cell) = under
                && cell.ch != ' '
                && cell.ch != '\0'
                && !cell.flags.is_spacer()
            {
                let next = line.and_then(|line| line.cells.get(cursor.col + 1));
                let mut stretch = Stretch::new(cursor.col, Fit::of(cell.ch, is_wide, next));
                stretch.text.push(cell.ch);
                stretch.runs.push(TextRun {
                    len: stretch.text.len(),
                    font: font_normal.clone(),
                    color: self.theme.app_bg_solid,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                let cell = size(cell_w, line_h);
                stretch.paint(point(origin_x, y), cell, self.font_size, window, cx);
            }
        }
    }
}

/// Invisible anchor that takes no room, painted right next to the active caret so macOS
/// `NSTextInputClient` places the Chinese/Japanese/Korean IME candidate window
/// directly beneath the cursor instead of at screen `(0, 0)`!
pub struct ImeAnchorElement {
    focus_handle: FocusHandle,
    view: Entity<WorkspaceView>,
    anchor_slot: Rc<Cell<Bounds<Pixels>>>,
    height: Pixels,
}

impl ImeAnchorElement {
    pub fn new(
        focus_handle: FocusHandle,
        view: Entity<WorkspaceView>,
        anchor_slot: Rc<Cell<Bounds<Pixels>>>,
        height: Pixels,
    ) -> Self {
        Self {
            focus_handle,
            view,
            anchor_slot,
            height,
        }
    }
}

impl Element for ImeAnchorElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
        let mut style = Style::default();
        style.size.width = px(1.0).into();
        style.margin.right = px(-1.0).into();
        style.size.height = self.height.into();
        style.flex_shrink = 0.0;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        self.anchor_slot.set(bounds);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.anchor_slot.set(bounds);
        window.handle_input(
            &self.focus_handle,
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
    }
}

fn resolve_cell_colors(
    fg: TermColor,
    bg: TermColor,
    flags: CellFlags,
    theme: Theme,
) -> (Hsla, Option<Hsla>) {
    if flags.contains(CellFlags::INVERSE) {
        let fg_resolved = if bg == TermColor::Default {
            theme.app_bg_solid
        } else {
            theme.term_color(bg, false)
        };
        let bg_resolved = if fg == TermColor::Default {
            theme.text_primary
        } else {
            theme.term_color(fg, true)
        };
        (fg_resolved, Some(bg_resolved))
    } else {
        let fg_resolved = theme.term_color(fg, true);
        let bg_resolved = if bg == TermColor::Default {
            None
        } else {
            Some(theme.term_color(bg, false))
        };
        (fg_resolved, bg_resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_get_into_their_cells() {
        let cell = |ch| term_core::Cell {
            ch,
            fg: TermColor::Default,
            bg: TermColor::Default,
            flags: CellFlags::empty(),
        };
        let fit = |ch, next: Option<char>| Fit::of(ch, false, next.map(cell).as_ref());
        assert_eq!(fit('a', None), Fit::Natural);
        assert_eq!(fit('─', Some('─')), Fit::Narrow);
        assert_eq!(Fit::of('你', true, None), Fit::Wide);
        assert_eq!(fit('①', Some('②')), Fit::Alone { is_free: false });
        assert_eq!(fit('①', Some(' ')), Fit::Alone { is_free: true });
        assert_eq!(fit('①', None), Fit::Alone { is_free: true });

        // Letters are drawn together, and so are the lines of a frame. What may not fit is not.
        assert!(Stretch::new(0, Fit::Natural).takes(Fit::Natural));
        assert!(!Stretch::new(0, Fit::Natural).takes(Fit::Wide));
        let alone = fit('①', None);
        assert!(!Stretch::new(0, alone).takes(alone));
    }
}
