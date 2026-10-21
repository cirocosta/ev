//! A file call's path as one element that keeps the file name and its
//! `:line` in view: a long path gives up its directory first, then the
//! end of the file name. GPUI truncates each text once, at the width of
//! its first measure, so sibling texts that shrink together overflow
//! without an ellipsis; this element cuts at the width it is given.

use gpui::{
    App, Bounds, ContentMask, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, SharedString, Style, TextStyle, Window, point, px, size,
};

const ELLIPSIS: &str = "\u{2026}";

pub struct PathText {
    directory: SharedString,
    file: SharedString,
    line: SharedString,
}

impl PathText {
    /// Splits `hint`, a path with an optional `:line`.
    pub fn new(hint: &str) -> Self {
        let (directory, file) = hint
            .rfind('/')
            .map_or(("", hint), |slash| hint.split_at(slash + 1));
        let (file, line) = file
            .rfind(':')
            .filter(|colon| file[colon + 1..].parse::<u64>().is_ok())
            .map_or((file, ""), |colon| file.split_at(colon));
        let shared = |s: &str| {
            if s.is_empty() {
                SharedString::default()
            } else {
                SharedString::new(s)
            }
        };
        Self {
            directory: shared(directory),
            file: shared(file),
            line: shared(line),
        }
    }
}

impl IntoElement for PathText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Which parts to cut at `width`, given each part's width: none when the
/// whole path fits; else the directory to `Some(room)`, or, when not even
/// an ellipsis fits there, the directory away and the file name to its
/// room. The line is never cut.
pub fn fit(
    [directory, file, line]: [Pixels; 3],
    ellipsis: Pixels,
    width: Pixels,
) -> Option<(Option<Pixels>, Option<Pixels>)> {
    if directory + file + line <= width {
        return None;
    }
    let rest = width - file - line;
    if directory > px(0.) && rest >= ellipsis {
        return Some((Some(rest), None));
    }
    Some((Some(px(0.)), Some((width - line).max(px(0.)))))
}

impl Element for PathText {
    type RequestLayoutState = TextStyle;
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
    ) -> (LayoutId, TextStyle) {
        let text = window.text_style();
        let rem = window.rem_size();
        let font_size = text.font_size.to_pixels(rem);
        let line_height = text.line_height.to_pixels(text.font_size, rem);
        // the whole path, measured once: the row shrinks the element.
        let whole = [&self.directory, &self.file, &self.line]
            .into_iter()
            .map(|part| f32::from(shape(window, &text, part.clone(), font_size).width))
            .sum::<f32>()
            .ceil();
        let mut style = Style::default();
        style.min_size.width = px(0.).into();
        style.flex_shrink = 1.;
        style.size = size(px(whole).into(), line_height.into());
        (window.request_layout(style, [], cx), text)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut TextStyle,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        text: &mut TextStyle,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = window.rem_size();
        let font_size = text.font_size.to_pixels(rem);
        let line_height = text.line_height.to_pixels(text.font_size, rem);
        let mut parts = [&self.directory, &self.file, &self.line]
            .map(|part| (part.clone(), shape(window, text, part.clone(), font_size)));
        let widths = parts.each_ref().map(|(_, shaped)| shaped.width);
        let ellipsis = shape(window, text, ELLIPSIS.into(), font_size).width;
        if let Some(cuts) = fit(widths, ellipsis, bounds.size.width) {
            let mut wrapper = cx.text_system().line_wrapper(text.font(), font_size);
            for (ix, room) in [(0, cuts.0), (1, cuts.1)] {
                let Some(room) = room else { continue };
                let cut = match parts[ix].0.strip_suffix('/') {
                    _ if room <= px(0.) => SharedString::default(),
                    // keep the slash before the file name after the ellipsis.
                    Some(directory) => {
                        let room = room - shape(window, text, "/".into(), font_size).width;
                        let cut = wrapper.truncate_line(
                            SharedString::new(directory),
                            room,
                            ELLIPSIS,
                            &mut Vec::new(),
                        );
                        format!("{cut}/").into()
                    }
                    None => {
                        wrapper.truncate_line(parts[ix].0.clone(), room, ELLIPSIS, &mut Vec::new())
                    }
                };
                parts[ix] = (cut.clone(), shape(window, text, cut, font_size));
            }
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut x = bounds.left();
            for (part, shaped) in parts {
                if part.is_empty() {
                    continue;
                }
                let width = shaped.width;
                let _ = shaped.paint(point(x, bounds.top()), line_height, window, cx);
                x += width;
            }
        });
    }
}

fn shape(
    window: &Window,
    text: &TextStyle,
    part: SharedString,
    font_size: Pixels,
) -> gpui::ShapedLine {
    let run = text.to_run(part.len());
    window
        .text_system()
        .shape_line(part, font_size, &[run], None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_split_into_directory_file_and_line() {
        for (hint, parts) in [
            ("/w/src/a.rs:37", ["/w/src/", "a.rs", ":37"]),
            ("/w/src/a.rs", ["/w/src/", "a.rs", ""]),
            ("a.rs:9", ["", "a.rs", ":9"]),
            ("~/notes:draft", ["~/", "notes:draft", ""]),
            ("", ["", "", ""]),
        ] {
            let path = PathText::new(hint);
            assert_eq!(
                [&path.directory, &path.file, &path.line].map(SharedString::as_ref),
                parts,
                "{hint}"
            );
        }
    }

    #[test]
    fn the_directory_gives_way_before_the_file_name_and_never_the_line() {
        let fit = |widths: [f32; 3], width: f32| fit(widths.map(px), px(10.), px(width));
        assert_eq!(fit([100., 80., 20.], 200.), None, "the whole path fits");
        assert_eq!(fit([100., 80., 20.], 150.), Some((Some(px(50.)), None)));
        assert_eq!(fit([100., 80., 20.], 110.), Some((Some(px(10.)), None)));
        assert_eq!(
            fit([100., 80., 20.], 105.),
            Some((Some(px(0.)), Some(px(85.)))),
            "no room for an ellipsis: the directory goes, the file name is cut"
        );
        assert_eq!(
            fit([0., 80., 20.], 60.),
            Some((Some(px(0.)), Some(px(40.))))
        );
        assert_eq!(fit([0., 80., 20.], 10.), Some((Some(px(0.)), Some(px(0.)))));
    }
}
