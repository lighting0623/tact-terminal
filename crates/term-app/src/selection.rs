//! Text that is selected with the mouse in what a command has printed, in classic mode, or in a
//! program that has the whole screen.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    Bounds, Context, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point,
    canvas, prelude::*,
};
use term_core::{BlockId, CellFlags, TermLine};
use term_editor::{Reach, run_at};
use term_session::TerminalSession;
use uuid::Uuid;

use crate::links;
use crate::tab::TerminalPane;
use crate::workspace::WorkspaceView;

/// The row and the column of a cell.
pub type Place = (usize, usize);
/// From one cell to another, both of them included.
pub type Span = (Place, Place);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputSelectionSource {
    Block(BlockId),
    Classic,
    AltScreen,
}

impl OutputSelectionSource {
    /// All that is there.
    pub fn lines(self, session: &TerminalSession) -> Option<Arc<Vec<TermLine>>> {
        Some(match self {
            Self::Block(id) => session.block(id)?.output_lines_arc(),
            Self::Classic => Arc::new(session.classic_snapshot().0),
            Self::AltScreen => Arc::new(session.alt_screen_snapshot().0),
        })
    }
}

/// The left mouse button, where text can be selected.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Held {
    #[default]
    No,
    /// It was pressed there. No hand is quite still, so a little movement does not drag yet.
    Down(Point<Pixels>),
    Dragging,
}

impl Held {
    /// The mouse was moved. Returns whether that drags something along.
    pub fn moved(&mut self, ev: &MouseMoveEvent) -> bool {
        match *self {
            // It was released where nobody noticed.
            _ if ev.pressed_button != Some(MouseButton::Left) => *self = Self::No,
            Self::Down(from) if (ev.position - from).magnitude() > 3.0 => *self = Self::Dragging,
            _ => {}
        }
        *self == Self::Dragging
    }
}

/// Its rows are counted from the first line of the whole output, even if that is too long for all of
/// it to be drawn.
#[derive(Clone, Debug)]
pub struct OutputSelection {
    pub source: OutputSelectionSource,
    /// What was clicked.
    from: Span,
    /// From there to where the mouse was dragged.
    span: Span,
    /// How much was clicked, if it was more than once. Dragging goes on word by word or line by line.
    reach: Option<Reach>,
    pub held: Held,
}

impl OutputSelection {
    /// The mouse was pressed at a cell of `lines`, which are those from row `first_row` on, for the
    /// `clicks`th time in a row.
    pub fn press(
        source: OutputSelectionSource,
        lines: &[TermLine],
        first_row: usize,
        at: Place,
        clicks: usize,
    ) -> Option<Self> {
        let reach = (clicks > 1).then(|| Reach::of(clicks, &Line::around(lines, at.0).text));
        let from = below(first_row, reached(lines, at, reach)?);
        Some(Self {
            source,
            from,
            span: from,
            reach,
            held: Held::No,
        })
    }

    /// The mouse is dragged there. Returns whether that makes a difference.
    pub fn drag(&mut self, lines: &[TermLine], first_row: usize, at: Place) -> bool {
        let to = reached(lines, at, self.reach).unwrap_or((at, at));
        let to = below(first_row, to);
        let span = (self.from.0.min(to.0), self.from.1.max(to.1));
        std::mem::replace(&mut self.span, span) != span
    }

    /// A click alone selects nothing. It only is where a click with ⇧ goes on from.
    pub fn span(&self) -> Option<Span> {
        (self.reach.is_some() || self.span != self.from).then_some(self.span)
    }

    /// Like [`Self::span`], but counted from the first line that is drawn.
    pub fn drawn_from(&self, first_row: usize) -> Option<Span> {
        let ((r0, c0), (r1, c1)) = self.span()?;
        let end = (r1.checked_sub(first_row)?, c1);
        let start = r0.checked_sub(first_row).map_or((0, 0), |row| (row, c0));
        Some((start, end))
    }
}

/// Text that is drawn, of which parts can be selected.
#[derive(Clone, Copy)]
pub struct Selectable {
    pane: Uuid,
    source: OutputSelectionSource,
    /// Which one the first line is that is drawn.
    first_row: usize,
    pub selection: Option<Span>,
    pub is_held: bool,
    /// The half of a split window that has the focus, if this is in another one.
    focused: Option<usize>,
}

/// The cell that was clicked last.
pub struct Clicked {
    pane: Uuid,
    source: OutputSelectionSource,
    at: Place,
    mouse: Point<Pixels>,
}

impl WorkspaceView {
    pub fn selectable(
        &self,
        pane: &TerminalPane,
        source: OutputSelectionSource,
        first_row: usize,
    ) -> Selectable {
        let selection = pane.output_selection.as_ref();
        let selection = selection.filter(|selection| selection.source == source);
        let focused = self.active_tab().filter(|tab| tab.id != pane.id);
        Selectable {
            pane: pane.id,
            source,
            first_row,
            selection: selection.and_then(|selection| selection.drawn_from(first_row)),
            is_held: selection.is_some_and(|selection| selection.held != Held::No),
            focused: focused.map(|tab| tab.active_pane),
        }
    }

    /// The left mouse button was pressed at a cell of `lines`.
    pub fn press_output(
        &mut self,
        text: Selectable,
        lines: &[TermLine],
        at: Place,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        // With the focus comes what belongs to the session: its files at the side, or a line about it
        // above the window. All of the text can move then, so that waits until none is being selected.
        if let Some(focused) = text.focused
            && let Some(tab) = self.active_tab_mut()
        {
            let pressed = std::mem::replace(&mut tab.active_pane, focused);
            self.pane_to_focus = Some(pressed);
        }
        let Some(pane) = self.pane_by_session_id_mut(text.pane) else {
            return;
        };
        let (source, first_row) = (text.source, text.first_row);
        let goes_on = |it: &OutputSelection| ev.modifiers.shift && it.source == source;
        let mut selection = match pane.output_selection.take().filter(goes_on) {
            Some(mut selection) => {
                selection.drag(lines, first_row, at);
                Some(selection)
            }
            None => OutputSelection::press(source, lines, first_row, at, ev.click_count),
        };
        if let Some(selection) = &mut selection {
            selection.held = Held::Down(ev.position);
        }
        pane.output_selection = selection;
        self.clicked_output = Some(Clicked {
            pane: text.pane,
            source,
            at: (first_row + at.0, at.1),
            mouse: ev.position,
        });
        cx.notify();
    }

    /// A click right after one on an output is for the same cell, whatever is under the mouse by now:
    /// more can have been printed, or the input line has taken its room. Returns whether it was one.
    /// This has to hear of every click first.
    pub fn press_output_again(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        let is_again = |clicked: &Clicked| {
            ev.button == MouseButton::Left
                && ev.click_count > 1
                && !ev.modifiers.modified()
                && (ev.position - clicked.mouse).magnitude() < 8.0
        };
        let Some(clicked) = self.clicked_output.take().filter(is_again) else {
            return false;
        };
        let Some(pane) = self.pane_by_session_id_mut(clicked.pane) else {
            return false;
        };
        let Some(lines) = clicked.source.lines(&pane.session) else {
            return false;
        };
        let clicks = ev.click_count;
        let selection = OutputSelection::press(clicked.source, &lines, 0, clicked.at, clicks);
        pane.output_selection = selection.map(|selection| OutputSelection {
            held: Held::Down(ev.position),
            ..selection
        });
        self.clicked_output = Some(clicked);
        cx.notify();
        true
    }

    pub fn drag_output(
        &mut self,
        text: Selectable,
        lines: &[TermLine],
        at: Place,
        ev: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane_by_session_id_mut(text.pane);
        let Some(selection) = pane.and_then(|pane| pane.output_selection.as_mut()) else {
            return;
        };
        if selection.held.moved(ev) && selection.drag(lines, text.first_row, at) {
            cx.notify();
        }
    }

    /// The mouse button was released, wherever that was.
    pub fn release_mouse(&mut self, cx: &mut Context<Self>) {
        self.text_field.held = Held::No;
        for pane in self.tabs.iter_mut().flat_map(|tab| &mut tab.panes) {
            pane.held_in_input = Held::No;
            if let Some(selection) = &mut pane.output_selection {
                selection.held = Held::No;
            }
        }
        if let Some(pane) = self.pane_to_focus.take() {
            self.focus_pane(pane, cx);
        }
    }
}

/// Put into an element, this tells `moved` where the mouse is, wherever that is in the window, and
/// which part of the element is to be seen.
pub fn follow_mouse<F>(cx: &Context<WorkspaceView>, moved: F) -> impl IntoElement + use<F>
where
    F: Fn(&mut WorkspaceView, &MouseMoveEvent, Bounds<Pixels>, &mut Context<WorkspaceView>)
        + 'static,
{
    let view = cx.entity();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let seen = bounds.intersect(&window.content_mask().bounds);
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase.bubble() {
                    view.update(cx, |view, cx| moved(view, ev, seen, cx));
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn below(first_row: usize, ((r0, c0), (r1, c1)): Span) -> Span {
    ((first_row + r0, c0), (first_row + r1, c1))
}

/// What is selected around a cell, or only its character without a `reach`. There is nothing to
/// select in an empty line.
fn reached(lines: &[TermLine], at: Place, reach: Option<Reach>) -> Option<Span> {
    let Some(reach) = reach else {
        let (row, col) = at;
        let has = |col: usize, flag| {
            let cell = lines.get(row).and_then(|line| line.cells.get(col));
            cell.is_some_and(|cell| cell.flags.contains(flag))
        };
        // A Chinese character has two cells.
        let start = col - usize::from(col > 0 && has(col, CellFlags::WIDE_CHAR_SPACER));
        let end = col + usize::from(has(col, CellFlags::WIDE_CHAR));
        return Some(((row, start), (row, end)));
    };
    let line = Line::around(lines, at.0);
    line.span(reach.range(&line.text, line.word_at(at)))
}

/// A line of output. A long one takes up several rows.
#[derive(Default)]
struct Line {
    text: String,
    chars: Vec<Char>,
}

struct Char {
    /// Where it begins in the text.
    byte: usize,
    row: usize,
    /// Its first and its last column.
    cols: (usize, usize),
}

impl Line {
    /// The line that row `row` is a part of.
    fn around(lines: &[TermLine], row: usize) -> Self {
        let is_wrapped = |row: usize| lines.get(row).is_some_and(|line| line.wrapped);
        let mut first = row;
        while first > 0 && is_wrapped(first - 1) {
            first -= 1;
        }
        let mut last = row;
        while is_wrapped(last) {
            last += 1;
        }
        let mut out = Self::default();
        for (row, line) in lines.iter().enumerate().take(last + 1).skip(first) {
            for (col, cell) in line.cells[..line.printed_len()].iter().enumerate() {
                if cell.flags.is_spacer() {
                    continue;
                }
                let is_wide = cell.flags.contains(CellFlags::WIDE_CHAR);
                out.chars.push(Char {
                    byte: out.text.len(),
                    row,
                    cols: (col, col + usize::from(is_wide)),
                });
                out.text.push(if cell.ch == '\0' { ' ' } else { cell.ch });
            }
        }
        out
    }

    /// The word that a cell belongs to. Behind the end of a row it is the last one before that.
    fn word_at(&self, at: Place) -> Range<usize> {
        let up_to = self.chars.partition_point(|ch| (ch.row, ch.cols.0) <= at);
        let at = self.chars.get(up_to.saturating_sub(1));
        let at = at.map_or(0, |ch| ch.byte);
        let run = run_at(&self.text, at, kind_of);
        // It often ends a sentence, or stands before a colon.
        let word = self.text[run.clone()].trim_end_matches(links::CLOSING);
        match run.start + word.len() {
            // Of `../..` those are a part.
            _ if word.is_empty() || word.ends_with(['/', '\\']) => run,
            end if at < end => run.start..end,
            end => end..run.end,
        }
    }

    fn span(&self, bytes: Range<usize>) -> Option<Span> {
        let first = self.chars.partition_point(|ch| ch.byte < bytes.start);
        let end = self.chars.partition_point(|ch| ch.byte < bytes.end);
        let chars = self.chars.get(first..end)?;
        let (first, last) = (chars.first()?, chars.last()?);
        Some(((first.row, first.cols.0), (last.row, last.cols.1)))
    }
}

/// The characters of a word are of one kind. Quotes and brackets are not a part of it.
#[derive(PartialEq)]
enum Kind {
    Word,
    Blank,
    Separator(char),
}

fn kind_of(ch: char) -> Kind {
    match ch {
        _ if ch.is_whitespace() => Kind::Blank,
        _ if links::is_separator(ch) => Kind::Separator(ch),
        _ => Kind::Word,
    }
}

/// The columns of a row that are selected. The blanks a line ends with are only among them where the
/// selection ends, too: nobody means them between two lines.
pub fn selected_cols(line: &TermLine, row: usize, (start, end): Span) -> Range<usize> {
    let from = if row == start.0 { start.1 } else { 0 };
    let to = match row == end.0 {
        true => line.printed_len().min(end.1.saturating_add(1)),
        false if line.wrapped => line.printed_len(),
        false => line.text_len(),
    };
    from..to.max(from)
}

/// The text that is selected. A line that takes up several rows stays one.
pub fn selected_text(lines: &[TermLine], span: Span) -> String {
    let (first, last) = (span.0.0, span.1.0.min(lines.len().saturating_sub(1)));
    let mut out = String::new();
    for (row, line) in lines.iter().enumerate().take(last + 1).skip(first) {
        out.push_str(&line.copied_text(selected_cols(line, row, span)));
        if row < last && !line.wrapped {
            out.push('\n');
        }
    }
    out
}

/// All of an output as if it was selected.
pub fn whole_text(lines: &[TermLine]) -> String {
    let Some(last) = lines.last() else {
        return String::new();
    };
    let end = (lines.len() - 1, last.text_len().saturating_sub(1));
    selected_text(lines, ((0, 0), end))
}

#[cfg(test)]
mod tests {
    use gpui::{point, px};
    use term_core::TerminalEngine;

    use super::*;

    const SOURCE: OutputSelectionSource = OutputSelectionSource::Classic;

    /// What a grid with so many columns holds after that was printed.
    fn lines(cols: usize, printed: &str) -> Vec<TermLine> {
        let mut engine = TerminalEngine::new(cols, 20, "local");
        engine.feed_bytes(printed.replace('\n', "\r\n").as_bytes());
        engine.classic_lines()
    }

    fn text_of(lines: &[TermLine], selection: Option<&OutputSelection>) -> Option<String> {
        Some(selected_text(lines, selection?.span()?))
    }

    /// What is selected after one click, after two, and so on.
    fn clicks(lines: &[TermLine], at: Place) -> Vec<Option<String>> {
        let press = |clicks| OutputSelection::press(SOURCE, lines, 0, at, clicks);
        (1..=6).map(|n| text_of(lines, press(n).as_ref())).collect()
    }

    fn some(texts: [&str; 5]) -> Vec<Option<String>> {
        let texts = texts.into_iter().map(|text| Some(text.to_string()));
        std::iter::once(None).chain(texts).collect()
    }

    #[test]
    fn every_click_on_an_output_selects_a_little_more() {
        let yaml = lines(60, "devices:\n      - /dev/net/tun  \n\tgo build\t\n\nend");
        let whole = "      - /dev/net/tun  ";
        assert_eq!(
            clicks(&yaml, (1, 12)),
            some([
                "/dev/net/tun",
                "- /dev/net/tun",
                "      - /dev/net/tun",
                whole,
                whole
            ])
        );
        // Without blanks at either end the text is all there is.
        assert_eq!(
            clicks(&yaml, (0, 3)),
            some(["devices", "devices:", "devices:", "devices:", "devices:"])
        );
        // Tabs are blanks like any others, and stay what they are.
        let tabs = "\tgo build\t";
        assert_eq!(
            clicks(&yaml, (2, 9)),
            some(["go", "go build", "\tgo build", tabs, tabs])
        );
        // On the blanks themselves, and right of the end of a line.
        assert_eq!(clicks(&yaml, (1, 2))[1].as_deref(), Some("      "));
        assert_eq!(clicks(&yaml, (1, 50))[1].as_deref(), Some("  "));
        assert_eq!(clicks(&yaml, (4, 50))[1].as_deref(), Some("end"));
        // There is nothing in an empty line.
        assert_eq!(clicks(&yaml, (3, 0)), vec![None; 6]);
        assert_eq!(clicks(&[], (0, 0)), vec![None; 6]);
    }

    #[test]
    fn a_word_goes_without_what_is_around_it() {
        let word = |text: &str, part: &str| {
            let col = |at: usize| {
                let before = text[..at].chars();
                before.map(|ch| 1 + usize::from(!ch.is_ascii())).sum()
            };
            let at = (0, col(text.find(part).expect("it is there")));
            clicks(&lines(90, text), at)[1].clone().unwrap_or_default()
        };
        assert_eq!(word(r#""image": "nginx:1.25","#, "1.2"), "nginx:1.25");
        assert_eq!(
            word("see (https://a.b/c?d=e#f), then", "a.b"),
            "https://a.b/c?d=e#f"
        );
        assert_eq!(word("src/main.rs:42:7: error", "main"), "src/main.rs:42:7");
        assert_eq!(word("├── Cargo.toml", "toml"), "Cargo.toml");
        assert_eq!(word("--name=web -v ~/a_b:/c $HOME", "web"), "--name=web");
        assert_eq!(word("--name=web -v ~/a_b:/c $HOME", "_"), "~/a_b:/c");
        // A name in Chinese is one word, a sentence is not.
        assert_eq!(word("报告2024终稿.docx", "24"), "报告2024终稿.docx");
        assert_eq!(
            word("找不到文件：/etc/a.conf，请检查", "a.c"),
            "/etc/a.conf"
        );
        // And on those signs themselves.
        assert_eq!(word("ok... done", ".."), "...");
        assert_eq!(word("{{a}}", "}"), "}}");
        assert_eq!(word("cd ../..", ".."), "../..");
        assert_eq!(word("error: no", ":"), ":");
    }

    #[test]
    fn a_line_that_takes_up_several_rows_is_one_line() {
        let long = lines(12, "  curl https://example.com/a \nend\n");
        assert_eq!(long.len(), 5, "three rows, the end, and the cursor");
        let text = "curl https://example.com/a";
        for at in [(0, 8), (1, 3), (2, 1)] {
            let url = "https://example.com/a";
            let selected = clicks(&long, at);
            assert_eq!(selected[1].as_deref(), Some(url), "{at:?}");
            assert_eq!(selected[2].as_deref(), Some(text), "{at:?}");
            assert_eq!(selected[4], Some(format!("  {text} ")), "{at:?}");
        }
        let all = selected_text(&long, ((0, 0), (3, 2)));
        assert_eq!(all, format!("  {text}\nend"));
        assert_eq!(whole_text(&long[..4]), all);
        assert_eq!(whole_text(&[]), "");
    }

    #[test]
    fn dragging_goes_on_with_as_much_as_was_clicked() {
        let lines = lines(40, "  ab cd  \n\n  日志 ef  \n");
        let drag = |clicks, from, to: &[Place]| {
            let mut selection = OutputSelection::press(SOURCE, &lines, 0, from, clicks);
            for at in to {
                let selection = selection.as_mut().expect("something was clicked");
                selection.drag(&lines, 0, *at);
            }
            text_of(&lines, selection.as_ref())
        };
        // From character to character, a Chinese one being wide.
        assert_eq!(drag(1, (0, 3), &[(0, 5)]).as_deref(), Some("b c"));
        assert_eq!(drag(1, (0, 5), &[(0, 3)]).as_deref(), Some("b c"));
        assert_eq!(drag(1, (2, 3), &[(2, 4)]).as_deref(), Some("日志"));
        assert_eq!(drag(1, (2, 3), &[(2, 2)]), None, "it is the same one");
        assert_eq!(drag(1, (0, 3), &[(0, 5), (0, 3)]), None, "and back");
        // The blanks at the end belong to it where they are selected, and not in between.
        assert_eq!(drag(1, (0, 5), &[(0, 30)]).as_deref(), Some("cd  "));
        assert_eq!(drag(1, (0, 5), &[(2, 3)]).as_deref(), Some("cd\n\n  日"));
        // Word by word, and line by line.
        assert_eq!(drag(2, (0, 6), &[(0, 6)]).as_deref(), Some("cd"));
        assert_eq!(drag(2, (0, 6), &[(2, 4)]).as_deref(), Some("cd\n\n  日志"));
        assert_eq!(
            drag(2, (2, 4), &[(0, 6), (0, 2)]).as_deref(),
            Some("ab cd\n\n  日志")
        );
        assert_eq!(
            drag(3, (2, 4), &[(0, 6)]).as_deref(),
            Some("ab cd\n\n  日志 ef")
        );
        assert_eq!(
            drag(5, (0, 2), &[(2, 4)]).as_deref(),
            Some("  ab cd\n\n  日志 ef  ")
        );
        // Over an empty line it is as far as that.
        assert_eq!(drag(2, (0, 2), &[(1, 7)]).as_deref(), Some("ab cd\n"));
    }

    #[test]
    fn a_hand_that_is_not_still_drags_nothing() {
        let mut held = Held::Down(point(px(10.0), px(20.0)));
        let mut moved = |x: f32, pressed_button| {
            held.moved(&MouseMoveEvent {
                position: point(px(x), px(20.0)),
                pressed_button,
                ..Default::default()
            })
        };
        let left = Some(MouseButton::Left);
        assert!(!moved(12.0, left));
        assert!(moved(15.0, left));
        assert!(
            moved(11.0, left),
            "it goes along with every move from then on"
        );
        assert!(!moved(30.0, None), "the button was released");
        assert!(!moved(50.0, left), "and pressed somewhere else");
    }

    #[test]
    fn a_selection_is_drawn_where_its_text_is() {
        let mut output: Vec<TermLine> = Vec::new();
        for _ in 0..7 {
            output.extend(lines(20, "0\n1\n2\n3\n4\n5\n6\n7\n8\n9 end of it "));
        }
        // Only the lines from 30 on are there.
        let mut selection = OutputSelection::press(SOURCE, &output[30..], 30, (19, 4), 2);
        let selection = selection.as_mut().expect("a word was clicked");
        assert_eq!(selection.span(), Some(((49, 2), (49, 4))));
        assert!(selection.drag(&output[30..], 30, (9, 3)));
        assert!(!selection.drag(&output[30..], 30, (9, 2)));
        assert_eq!(selection.span(), Some(((39, 2), (49, 4))));
        assert_eq!(selection.drawn_from(30), Some(((9, 2), (19, 4))));
        // It begins above the first line that is drawn by now, or is out of sight altogether.
        assert_eq!(selection.drawn_from(40), Some(((0, 0), (9, 4))));
        assert_eq!(selection.drawn_from(50), None);
    }

    #[test]
    fn what_is_highlighted_is_what_is_copied() {
        let lines = lines(12, "ab  \n\n0123456789 1234 \n");
        let span = ((0, 1), (3, 9));
        let cols = lines.iter().enumerate().take(4);
        let cols: Vec<_> = cols
            .map(|(row, line)| selected_cols(line, row, span))
            .collect();
        assert_eq!(cols, [1..2, 0..0, 0..12, 0..4]);
        assert_eq!(selected_text(&lines, span), "b\n\n0123456789 1234 ");
    }
}
