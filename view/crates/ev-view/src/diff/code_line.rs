//! A line of code in a diff as one element. As nested divs, a line took
//! eleven elements and four text layouts a frame; this draws the same:
//! the bar, the old and new numbers right-aligned in their columns, the
//! marker, and the code clipped and scrolled sideways, at the places the
//! flex layout gave them, rounded to device pixels as it rounds them.

use std::rc::Rc;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Rgba, SharedString, Style, TextStyle, Window, fill, point, px,
    quad, relative, size,
};

use super::{Code, Diff, Kind, LINE, MARKER, gutter};
use crate::theme;

/// Line `ix` of `diff`, a line of code, with the selection's fill when
/// `selected`.
pub struct CodeLine {
    pub diff: Rc<Diff>,
    pub ix: usize,
    pub selected: bool,
}

impl IntoElement for CodeLine {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for CodeLine {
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
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = px(LINE).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(super::Line::Code(code)) = self.diff.lines.get(self.ix) else {
            return;
        };
        let diff = &self.diff;
        let (marker, color) = marker(code.kind);
        let fade = match (self.selected, color) {
            (true, _) => Some(theme::fade(theme::attention(), 0.12)),
            (false, Some(color)) => Some(theme::fade(color, 0.09)),
            (false, None) => None,
        };
        if let Some(fade) = fade {
            window.paint_quad(fill(bounds, fade));
        }
        let bar = Bounds::new(bounds.origin, size(px(3.), bounds.size.height));
        match code.kind {
            Kind::Added => window.paint_quad(fill(bar, theme::added())),
            Kind::Removed => {
                let mut clear = gpui::Hsla::from(theme::removed());
                clear.a = 0.;
                window.paint_quad(quad(
                    bar,
                    px(0.),
                    clear,
                    gpui::Edges {
                        left: px(2.),
                        ..Default::default()
                    },
                    theme::removed(),
                    BorderStyle::Dashed,
                ));
            }
            Kind::Context => {}
        }

        // the places the flex layout gives each part, rounded as taffy
        // rounds a node's place: on its own, in device pixels.
        let scale = window.scale_factor();
        let round = |v: f32| px((v * scale).round() / scale);
        let mut base = window.text_style();
        base.font_family = theme::MONO.into();
        base.font_size = px(super::CODE_SIZE).into();
        let rem = window.rem_size();
        let font_size = base.font_size.to_pixels(rem);
        // unrounded, as a text element lays its line out.
        let line_height = base.line_height.to_pixels(base.font_size, rem);
        let middle = round((LINE - f32::from(line_height)) / 2.);
        let top = bounds.top() + middle;
        let mut x = 3.;
        if diff.digits > 0 {
            let g = gutter(diff);
            for n in [code.old, code.new] {
                if let Some(n) = n {
                    let shaped = shape(
                        window,
                        &base,
                        theme::faint(),
                        n.to_string().into(),
                        font_size,
                    );
                    let width = f32::from(shaped.width).ceil();
                    let at = bounds.left() + round(x) + round(g - 8. - width);
                    let _ = shaped.paint(point(at, top), line_height, window, cx);
                }
                x += g;
            }
        }
        if code.kind != Kind::Context {
            let shaped = shape(
                window,
                &base,
                color.unwrap_or_else(theme::faint),
                marker.into(),
                font_size,
            );
            let at = bounds.left() + round(x) + round(4.);
            let _ = shaped.paint(point(at, top), line_height, window, cx);
        }
        let code_left = bounds.left() + round(x + MARKER);
        let mask = Bounds::from_corners(
            point(code_left, bounds.top()),
            point(bounds.right(), bounds.top() + px(LINE)),
        );
        let text = code_text(code, &base, color);
        let shaped = window
            .text_system()
            .shape_line(code.text.clone(), font_size, &text, None);
        let at = point(code_left + round(-diff.scroll.get()), top);
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
            if !code.marks.is_empty() && color.is_some() {
                let _ = shaped.paint_background(at, line_height, window, cx);
            }
            let _ = shaped.paint(at, line_height, window, cx);
        });
    }
}

/// A line's marker and its color, none for context.
pub(super) fn marker(kind: Kind) -> (&'static str, Option<Rgba>) {
    match kind {
        Kind::Added => ("+", Some(theme::added())),
        Kind::Removed => ("-", Some(theme::removed())),
        Kind::Context => (" ", None),
    }
}

fn shape(
    window: &Window,
    base: &TextStyle,
    color: Rgba,
    text: SharedString,
    font_size: Pixels,
) -> gpui::ShapedLine {
    let mut style = base.clone();
    style.color = color.into();
    let run = style.to_run(text.len());
    window
        .text_system()
        .shape_line(text, font_size, &[run], None)
}

/// The runs of the code: its color, with the words that changed on a
/// stronger fill, as `StyledText` highlights lay them out.
fn code_text(code: &Code, base: &TextStyle, color: Option<Rgba>) -> Vec<gpui::TextRun> {
    let mut style = base.clone();
    style.color = theme::code().into();
    let mut runs = Vec::new();
    let mut at = 0;
    if let Some(color) = color {
        let marked = gpui::HighlightStyle {
            background_color: Some(theme::fade(color, 0.25).into()),
            ..gpui::HighlightStyle::default()
        };
        for range in &code.marks {
            if at < range.start {
                runs.push(style.to_run(range.start - at));
            }
            runs.push(style.clone().highlight(marked).to_run(range.len()));
            at = range.end;
        }
    }
    if at < code.text.len() {
        runs.push(style.to_run(code.text.len() - at));
    }
    runs
}
