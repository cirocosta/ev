//! Text with inline code: the code in mono on a light rounded fill that
//! reaches a little past its glyphs without moving them, so lines keep
//! their height and wrap as before.

use std::ops::Range;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Rgba, Style, TextLayout, TextStyle, Window, fill, point, px, size,
};

use crate::theme;

/// Builds the text once the inherited text style is known: the element
/// and the layout of its text.
type Build = Box<dyn FnOnce(&TextStyle) -> (AnyElement, TextLayout)>;

/// Text whose `code` ranges, laid out in a mono face, get a fill.
pub struct CodeText {
    build: Option<Build>,
    code: Vec<Range<usize>>,
}

/// How far the fill reaches past the code on each side.
pub const PAD_X: f32 = 2.;
/// The fill's height, as a share of the font size.
const FILL: f32 = 1.3;

impl CodeText {
    pub fn new(
        code: Vec<Range<usize>>,
        build: impl FnOnce(&TextStyle) -> (AnyElement, TextLayout) + 'static,
    ) -> Self {
        Self {
            build: Some(Box::new(build)),
            code,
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

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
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
        _: Option<&InspectorElementId>,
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
        _: Option<&InspectorElementId>,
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
            for (x0, x1, y) in pieces(&laid.layout, range.clone()) {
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
/// The index where a line wraps reads as the end of the line before, so
/// a character whose end is on a later line starts that line.
fn pieces(layout: &TextLayout, range: Range<usize>) -> Vec<(Pixels, Pixels, Pixels)> {
    let mut out: Vec<(Pixels, Pixels, Pixels)> = Vec::new();
    let full = layout.text();
    let Some(text) = full.get(range.clone()) else {
        return out;
    };
    let left = layout.bounds().left();
    for (offset, c) in text.char_indices() {
        let at = range.start + offset;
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
