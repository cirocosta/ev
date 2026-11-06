//! Only img attributes are data; no HTML is executed or interpreted as a document.
use super::Diagrams;
use crate::theme;
use ev_gui::{AnyElement, IntoElement, ParentElement, Styled, div, img, px};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ImageBounds {
    pub width: Option<f32>,
    pub height: Option<f32>,
}

fn dimension(value: &str) -> Option<f32> {
    if !value.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return None;
    }
    value
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0. && *n <= 16384.)
}

pub(super) fn tag(html: &str) -> Option<(String, String, ImageBounds)> {
    let html = html.trim();
    let mut rest = html.get(1..)?.strip_suffix('>')?;
    if rest.contains('<') {
        return None;
    }
    let end = rest.find(char::is_whitespace)?;
    if !rest[..end].eq_ignore_ascii_case("img") {
        return None;
    }
    rest = &rest[end..];
    let mut bounds = ImageBounds::default();
    let (mut source, mut alt) = (None, String::new());
    while !rest.trim().is_empty() && rest.trim() != "/" {
        let (name, value, tail) = attribute(rest)?;
        rest = tail;
        let Some(value) = value else {
            continue;
        };
        if name.eq_ignore_ascii_case("src") {
            if source.is_some() {
                return None;
            }
            source = Some(entities(value));
        } else if name.eq_ignore_ascii_case("width") {
            bounds.width = dimension(value);
        } else if name.eq_ignore_ascii_case("height") {
            bounds.height = dimension(value);
        } else if name.eq_ignore_ascii_case("alt") {
            alt = entities(value);
        }
    }
    Some((source?, alt, bounds))
}

pub(super) fn entities(value: &str) -> String {
    // parse only isolated entity candidates, never the attribute's markup or markdown.
    // the existing parser supplies HTML's named and numeric entity rules in one pass.
    let mut decoded = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest[1..]
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '#')
            .map_or(rest.len(), |end| end + 1);
        if rest.as_bytes().get(end) == Some(&b';') {
            let candidate = &rest[..=end];
            for event in pulldown_cmark::Parser::new(candidate) {
                if let pulldown_cmark::Event::Text(text) = event {
                    decoded.push_str(&text);
                }
            }
            rest = &rest[end + 1..];
        } else {
            decoded.push('&');
            rest = &rest[1..];
        }
    }
    decoded.push_str(rest);
    decoded
}

pub(super) fn attribute(rest: &str) -> Option<(&str, Option<&str>, &str)> {
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(rest.len());
    let name = &rest[..end];
    if name.is_empty() {
        return None;
    }
    let rest = rest[end..].trim_start();
    let Some(rest) = rest.strip_prefix('=') else {
        return Some((name, None, rest));
    };
    let rest = rest.trim_start();
    let first = rest.chars().next()?;
    if matches!(first, '\'' | '"') {
        let rest = &rest[1..];
        let end = rest.find(first)?;
        Some((name, Some(&rest[..end]), &rest[end + 1..]))
    } else {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        Some((name, Some(&rest[..end]), &rest[end..]))
    }
}

pub(crate) fn fallback(source: &str, alt: &str, images: &super::PreviewImages) -> Option<String> {
    match images.get(source) {
        Some(Ok(_)) => None,
        Some(Err(reason)) => Some(format!("{alt} ({reason})")),
        None => Some(format!("{alt} (Loading image...)")),
    }
}

pub(super) fn render(
    source: &str,
    alt: &str,
    bounds: ImageBounds,
    diagrams: &Diagrams,
) -> AnyElement {
    let Some(images) = &diagrams.images else {
        return super::selectable_text(alt, diagrams, None);
    };
    if let Some(Ok(image)) = images.get(source) {
        if diagrams.preview_namespace.is_some()
            && let Some(selection) = &diagrams.selection
        {
            // match the preview's empty logical slot, leaving a list marker for real text.
            selection.reserve(ev_gui::SharedString::default(), super::Join::BLOCK);
        }
        let natural = image.size();
        #[allow(clippy::cast_precision_loss)] // loader bounds decoded dimensions
        let natural = (natural.width.0 as f32, natural.height.0 as f32);
        let (width, height) = fit(
            natural,
            diagrams.preview_width.unwrap_or(super::document::MEASURE),
            bounds,
        );
        img(image.clone())
            .w(px(width))
            .h(px(height))
            .into_any_element()
    } else {
        let text = fallback(source, alt, images).unwrap();
        div()
            .p_2()
            .rounded_md()
            .bg(theme::code_bg())
            .text_color(theme::muted())
            .child(super::selectable_text_exact(text.into(), diagrams, None))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{Block, parse_document};
    #[test]
    fn markdown_images_preserve_order_alt_and_nested_containers() {
        let blocks = parse_document(
            "before ![a **bold** `alt`](pic.png) after\n\n> ![quoted](q.png)\n\n- ![listed](l.png)",
        );
        assert!(matches!(&blocks[0], Block::Paragraph(t) if t.text == "before "));
        assert!(
            matches!(&blocks[1], Block::Image { source, alt, .. } if source == "pic.png" && alt == "a bold alt")
        );
        assert!(matches!(&blocks[2], Block::Paragraph(t) if t.text == " after"));
        assert!(
            matches!(&blocks[3], Block::Quote(b) if matches!(&b[0], Block::Image { source, .. } if source == "q.png"))
        );
        assert!(
            matches!(&blocks[4], Block::List { items, .. } if matches!(&items[0][0], Block::Image { source, .. } if source == "l.png"))
        );
    }
    #[test]
    fn restricted_html_extracts_only_img_attributes() {
        assert_eq!(
            tag("<IMG width=200 src='https://example.com/a' alt=hello onerror='evil()' />"),
            Some((
                "https://example.com/a".into(),
                "hello".into(),
                ImageBounds {
                    width: Some(200.),
                    height: None
                }
            ))
        );
        for html in [
            "<script><img src='x'></script>",
            "<iframe src='x'>",
            "<img src='a' src='b'>",
            "<img src='unterminated>",
        ] {
            assert!(tag(html).is_none(), "{html}");
        }
        let blocks = parse_document("before <img src=\"a.png\" alt=\"hello\" /> after");
        assert!(
            matches!(&blocks[1], Block::Image { source, alt, .. } if source == "a.png" && alt == "hello")
        );
    }
}

#[cfg(test)]
mod boundary_tests {
    #[test]
    fn html_img_decodes_common_attribute_entities() {
        assert_eq!(
            super::tag(r#"<img src="a?x=1&amp;y=2" alt="&lt;map&gt;">"#),
            Some((
                "a?x=1&y=2".into(),
                "<map>".into(),
                super::ImageBounds::default()
            ))
        );
    }

    #[test]
    fn html_img_does_not_swallow_adjacent_markup() {
        assert!(super::tag("<img src='x'><script>bad</script>").is_none());
    }
}

#[cfg(test)]
mod style_tests {
    use crate::markdown::{Block, parse_document};
    #[test]
    fn link_crossing_image_keeps_valid_ranges_on_both_sides() {
        let blocks = parse_document("[before ![alt](a.png) after](https://example.com)");
        for block in &blocks {
            if let Block::Paragraph(text) = block {
                for (range, _) in &text.links {
                    assert!(text.text.get(range.clone()).is_some());
                }
                assert_eq!(text.links.len(), 1);
            }
        }
    }
}

#[cfg(test)]
mod regression_tests {
    use super::tag;
    use crate::markdown::{Block, parse, parse_document};

    #[test]
    fn table_images_preserve_header_and_body_text_in_order() {
        for image in ["![alt](image.png)", "<IMG SRC='image.png' ALT='alt'>"] {
            let blocks = parse_document(&format!(
                "| before {image} after |\n|---|\n| body {image} tail |"
            ));
            assert_eq!(blocks.len(), 1, "{blocks:?}");
            let Block::Table { head, rows, .. } = &blocks[0] else {
                panic!("expected table: {blocks:?}");
            };
            assert_eq!(head[0].text, "before alt after");
            assert_eq!(rows[0][0].text, "body alt tail");
        }
    }

    #[test]
    fn image_alt_keeps_cell_styles_and_links_valid() {
        let blocks = parse_document(
            "| [**before ![outer ![inner](i) tail](o) after**](https://example.com) |\n|---|",
        );
        let Block::Table { head, .. } = &blocks[0] else {
            panic!("expected table: {blocks:?}");
        };
        let cell = &head[0];
        assert_eq!(cell.text, "before outer inner tail after");
        assert_eq!(cell.links.len(), 1);
        assert_eq!(cell.links[0].0, 0..cell.text.len());
        for (range, _) in &cell.spans {
            assert!(cell.text.get(range.clone()).is_some());
        }
    }

    #[test]
    fn nested_image_captures_complete_outer_alt() {
        let blocks = parse_document("![outer ![inner](inner.png) tail](outer.png)");
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert!(matches!(&blocks[0], Block::Image { source, alt, .. }
            if source == "outer.png" && alt == "outer inner tail"));
    }

    #[test]
    fn html_attributes_decode_entities_once_without_parsing_markup() {
        assert_eq!(
            tag(
                r#"<ImG SrC='a&#46;png?x=&#x31;&amp;y=2' AlT="&nbsp;&copy; &#65; &#x1f600; &amp;#65; **literal** &quot;">"#
            ),
            Some((
                "a.png?x=1&y=2".into(),
                "\u{a0}© A 😀 &#65; **literal** \"".into(),
                super::ImageBounds::default()
            ))
        );
    }

    #[test]
    fn messages_keep_an_image_as_its_alt_text_in_the_line() {
        for source in [
            "before ![a diagram](a.png) after",
            "before <img src=\"a.png\" alt=\"a diagram\" /> after",
        ] {
            let blocks = parse(source);
            assert!(
                matches!(blocks.as_slice(), [Block::Paragraph(_)]),
                "{source}: {blocks:?}"
            );
        }
        let Block::Paragraph(text) = &parse("before ![a diagram](a.png) after")[0] else {
            unreachable!()
        };
        assert_eq!(text.text.as_ref(), "before a diagram after");
    }
}

#[cfg(test)]
mod sizing_regressions {
    use super::*;
    #[test]
    fn html_dimensions_are_per_occurrence_bounds() {
        let blocks = crate::markdown::parse_document(
            "<img src='same.png' width='120'>\n\n<img src='same.png' height='80'>",
        );
        assert!(
            matches!(&blocks[0], crate::markdown::Block::Image { bounds, .. } if bounds.width == Some(120.))
        );
        assert!(
            matches!(&blocks[1], crate::markdown::Block::Image { bounds, .. } if bounds.height == Some(80.))
        );
    }
    #[test]
    fn image_fit_preserves_ratio_without_upscaling() {
        let bounds = super::super::ImageBounds::default();
        assert_eq!(fit((40., 20.), 680., bounds), (40., 20.));
        assert_eq!(fit((1000., 2000.), 680., bounds), (210., 420.));
        assert_eq!(fit((2000., 100.), 680., bounds), (680., 34.));
        assert_eq!(fit((1000., 500.), 200., bounds), (200., 100.));
    }
}

fn fit((width, height): (f32, f32), room: f32, bounds: ImageBounds) -> (f32, f32) {
    let safe = |n: Option<f32>| {
        n.filter(|n| n.is_finite() && *n > 0.)
            .unwrap_or(f32::INFINITY)
    };
    let scale = 1f32
        .min(room.clamp(1., super::document::MEASURE) / width)
        .min(420. / height)
        .min(safe(bounds.width) / width)
        .min(safe(bounds.height) / height);
    (width * scale, height * scale)
}
