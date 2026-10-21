//! Color source spans through the same tab/grapheme map used for hit testing.

use gpui::{Hsla, TextRun, TextStyle, Window, WrappedLine};

use super::{
    shape,
    syntax::{Kind, Span},
};
use crate::theme;

pub(crate) fn color(kind: Kind, plain: Hsla) -> Hsla {
    let (dark, light) = match kind {
        Kind::Comment => (0x009d_9990, 0x0072_6f68),
        Kind::String => (0x0098_c59f, 0x0038_6b43),
        Kind::Keyword | Kind::Heading => (0x00c6_a0de, 0x0078_418c),
        Kind::Number | Kind::Constant => (0x00dc_aa78, 0x0094_5b20),
        Kind::Type => (0x0082_c6c2, 0x0023_6e72),
        Kind::Function | Kind::Link => (0x008a_b4f8, 0x0035_67ad),
        Kind::Property | Kind::Emphasis => (0x00d8_bd86, 0x0080_5f25),
        Kind::Variable | Kind::Operator | Kind::Punctuation => return plain,
    };
    gpui::rgb(if theme::is_dark() { dark } else { light }).into()
}

pub(super) fn runs(style: &TextStyle, map: &[(usize, usize)], spans: &[Span]) -> Vec<TextRun> {
    let mut runs: Vec<TextRun> = Vec::with_capacity(spans.len().saturating_mul(2) + 1);
    let mut index = 0;
    for pair in map.windows(2) {
        let (source, display) = pair[0];
        while index < spans.len() && spans[index].range.end <= source {
            index += 1;
        }
        let tint = spans
            .get(index)
            .filter(|span| span.range.contains(&source))
            .map_or(style.color, |span| color(span.kind, style.color));
        let len = pair[1].1 - display;
        if let Some(last) = runs.last_mut()
            && last.color == tint
        {
            last.len += len;
        } else {
            let mut run = style.to_run(len);
            run.color = tint;
            runs.push(run);
        }
    }
    runs
}

pub(super) fn shape_row(
    window: &mut Window,
    style: &TextStyle,
    display: String,
    map: &[(usize, usize)],
    spans: &[Span],
) -> Option<WrappedLine> {
    if spans.is_empty() || display.is_empty() {
        return shape(window, style, display, style.color);
    }
    let runs = runs(style, map, spans);
    let size = style.font_size.to_pixels(window.rem_size());
    window
        .text_system()
        .shape_text(display.into(), size, &runs, None, None)
        .ok()?
        .into_iter()
        .next()
}

#[cfg(test)]
mod tests {
    use super::super::display_segment;
    use super::*;

    #[test]
    fn colors_follow_tabs_unicode_and_horizontal_clipping() {
        let source = "a\t😀e\u{301} let value = 42;";
        let start = source.find("let").unwrap();
        let spans = [Span {
            range: start..start + 3,
            kind: Kind::Keyword,
        }];
        let style = TextStyle::default();
        for skip in [0, 1, 2, 3, 4, 5, 10, 200] {
            let (display, map) = display_segment(source, skip);
            let runs = runs(&style, &map, &spans);
            assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), display.len());
            let mut offset = 0;
            for run in runs {
                assert!(display.is_char_boundary(offset));
                offset += run.len;
                assert!(display.is_char_boundary(offset));
                if run.color == color(Kind::Keyword, style.color) {
                    assert_eq!(&display[offset - run.len..offset], "let");
                }
            }
        }
    }
}
