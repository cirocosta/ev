//! Text with inline code: the code in mono on a light rounded fill that
//! reaches a little past its glyphs without moving them, so lines keep
//! their height and wrap as before.

use std::ops::Range;

use ev_gui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, IntoElement, LayoutId, Pixels,
    Rgba, SharedString, Style, TextLayout, TextStyle, Window, fill, point, px, size,
};

use crate::theme;

/// Builds the text once the inherited text style is known: the element
/// and the layout of its text.
type Build = Box<dyn FnOnce(&TextStyle) -> (AnyElement, TextLayout)>;

/// Text whose `code` ranges, laid out in a mono face, get a fill.
pub struct CodeText {
    build: Option<Build>,
    code: Vec<Range<usize>>,
    text: SharedString,
}

/// How far the fill reaches past the code on each side.
pub const PAD_X: f32 = 2.;
/// The fill's height, as a share of the font size.
const FILL: f32 = 1.3;

impl CodeText {
    pub fn new(
        code: Vec<Range<usize>>,
        text: SharedString,
        build: impl FnOnce(&TextStyle) -> (AnyElement, TextLayout) + 'static,
    ) -> Self {
        Self {
            build: Some(Box::new(build)),
            code,
            text,
        }
    }
}

pub struct Laid {
    child: AnyElement,
    layout: TextLayout,
    font_size: Pixels,
}

impl IntoElement for CodeText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for CodeText {
    type RequestLayoutState = Laid;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Laid) {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let build = self.build.take().expect("a text is laid out once");
        let (mut child, layout) = build(&style);
        let child_id = child.request_layout(window, cx);
        let id = window.request_layout(Style::default(), [child_id], cx);
        (
            id,
            Laid {
                child,
                layout,
                font_size,
            },
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Bounds<Pixels>,
        laid: &mut Laid,
        window: &mut Window,
        cx: &mut App,
    ) {
        laid.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Bounds<Pixels>,
        laid: &mut Laid,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let color = Rgba {
            a: 0.07,
            ..theme::text()
        };
        for range in &self.code {
            for (x0, x1, y) in pieces(&laid.layout, &self.text, range.clone()) {
                let line = laid.layout.line_height();
                let height = laid.font_size * FILL;
                let top = y + (line - height) / 2.;
                let mut quad = fill(
                    Bounds::new(
                        point(x0 - px(PAD_X), top),
                        size(x1 - x0 + px(2. * PAD_X), height),
                    ),
                    color,
                );
                quad.corner_radii = px(3.).into();
                window.paint_quad(quad);
            }
        }
        laid.child.paint(window, cx);
    }
}

/// The parts of `range` on each line, as left, right and the line's top.
fn pieces(layout: &TextLayout, text: &str, range: Range<usize>) -> Vec<(Pixels, Pixels, Pixels)> {
    let Some(code) = text.get(range.clone()) else {
        return Vec::new();
    };
    // truncation swaps the tail for an ellipsis, which keeps the length when
    // it drops just as many bytes, so only a tail span pays to read the text.
    if (layout.len() != text.len() || range.end + '…'.len_utf8() > text.len())
        && layout.text().get(range.clone()) != Some(code)
    {
        return Vec::new();
    }
    // a span on one row needs only its ends: ascii glyphs only move right.
    if !code.is_empty()
        && code.is_ascii()
        && let (Some(from), Some(to)) = (
            layout.position_for_index(range.start),
            layout.position_for_index(range.end),
        )
        && from.y == to.y
    {
        return vec![(from.x, to.x, from.y)];
    }
    walk(layout, code, range.start)
}

/// The parts of `code`, which starts at `start`, char by char. The index
/// where a line wraps reads as the end of the line before, so a character
/// whose end is on a later line starts that line.
fn walk(layout: &TextLayout, code: &str, start: usize) -> Vec<(Pixels, Pixels, Pixels)> {
    let mut out: Vec<(Pixels, Pixels, Pixels)> = Vec::new();
    let left = layout.bounds().left();
    for (offset, c) in code.char_indices() {
        let at = start + offset;
        let (Some(from), Some(to)) = (
            layout.position_for_index(at),
            layout.position_for_index(at + c.len_utf8()),
        ) else {
            break;
        };
        let (x0, x1, y) = if to.y > from.y {
            (left, to.x, to.y)
        } else {
            (from.x, to.x, from.y)
        };
        match out.last_mut() {
            Some(last) if last.2 == y => last.1 = last.1.max(x1),
            _ => out.push((x0, x1, y)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use ev_gui::{IntoElement, ParentElement, Render, Styled, StyledText, TestAppContext, div, px};

    use super::{pieces, walk};

    /// Text in a narrow box, wrapped or truncated to fit.
    struct Narrow(Option<StyledText>, bool);

    impl Render for Narrow {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            _: &mut ev_gui::Context<Self>,
        ) -> impl IntoElement {
            let narrow = div().w(px(120.));
            let narrow = if self.1 { narrow.truncate() } else { narrow };
            narrow.children(self.0.take())
        }
    }

    /// One-row spans take their ends alone; every span still fills what
    /// walking it char by char fills, across wraps and at their edges.
    #[ev_gui::test]
    fn spans_fill_what_walking_them_fills(cx: &mut TestAppContext) {
        let text = "fine words wrapping along here\nand 界 here again and again";
        let styled = StyledText::new(text);
        let layout = styled.layout().clone();
        let (_, cx) = cx.add_window_view(|_, _| Narrow(Some(styled), false));
        cx.update(|window, cx| window.draw(cx).clear());
        let (mut one_row, mut wrapped) = (0, 0);
        for start in (0..=text.len()).filter(|&at| text.is_char_boundary(at)) {
            for end in (start..=text.len()).filter(|&at| text.is_char_boundary(at)) {
                let code = &text[start..end];
                let walked = walk(&layout, code, start);
                match walked.len() {
                    0 => {}
                    1 => one_row += 1,
                    _ => wrapped += 1,
                }
                assert_eq!(pieces(&layout, text, start..end), walked, "{code:?}");
            }
        }
        assert!(one_row > 0 && wrapped > 0, "{one_row} {wrapped}");
    }

    /// A span that truncation cuts gets no fill, though its source has it.
    #[ev_gui::test]
    fn a_span_cut_by_truncation_has_no_fill(cx: &mut TestAppContext) {
        let text = "a long line of words that the narrow box truncates";
        let styled = StyledText::new(text);
        let layout = styled.layout().clone();
        let (_, cx) = cx.add_window_view(|_, _| Narrow(Some(styled), true));
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(layout.len() < text.len());
        assert_eq!(pieces(&layout, text, 0..text.len()), []);
        assert_eq!(pieces(&layout, text, 0..1).len(), 1);
    }

    /// Dropping exactly the ellipsis's three bytes keeps the length, so
    /// only the bytes at the range tell.
    #[ev_gui::test]
    fn a_span_cut_by_truncation_that_kept_the_length_has_no_fill(cx: &mut TestAppContext) {
        for n in 10..60 {
            let text = "a".repeat(n);
            let styled = StyledText::new(text.clone());
            let layout = styled.layout().clone();
            let (_, cx) = cx.add_window_view(|_, _| Narrow(Some(styled), true));
            cx.update(|window, cx| window.draw(cx).clear());
            if layout.len() == text.len() && layout.text() != text {
                for cut in [n - 2..n - 1, n - 4..n - 2, n - 4..n] {
                    assert_eq!(pieces(&layout, &text, cut.clone()), [], "{cut:?}");
                }
                assert_eq!(pieces(&layout, &text, 0..n - 3).len(), 1);
                return;
            }
        }
        panic!("no truncation kept the length");
    }
}
