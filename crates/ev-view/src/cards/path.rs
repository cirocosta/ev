//! A file path as one element that keeps the file name and its `:line`
//! in view: a long path gives up its directory first, then the end of
//! the file name. ev-gui truncates each text once, at the width of its
//! first measure, so sibling texts that shrink together overflow
//! without an ellipsis; this element cuts at the width it is given.

use std::ops::Range;

use ev_gui::{
    App, Bounds, ContentMask, Element, ElementId, GlobalElementId, Hsla, IntoElement, LayoutId,
    Pixels, ShapedLine, SharedString, Style, TextRun, TextStyle, Window, point, px, size,
};

const ELLIPSIS: &str = "\u{2026}";

pub struct PathText {
    text: SharedString,
    /// Where the file name and the `:line` start in `text`.
    file: usize,
    line: usize,
    /// The directory's color when it is quieter than the name.
    directory_color: Option<Hsla>,
}

impl PathText {
    /// Splits `hint`, a path with an optional `:line`.
    pub fn new(hint: impl Into<SharedString>) -> Self {
        let text: SharedString = hint.into();
        let file = text.rfind('/').map_or(0, |slash| slash + 1);
        let line = text[file..]
            .rfind(':')
            .map(|colon| file + colon)
            .filter(|&colon| text[colon + 1..].parse::<u64>().is_ok())
            .unwrap_or(text.len());
        Self {
            text,
            file,
            line,
            directory_color: None,
        }
    }

    /// width-aware ellipsis for a label with no protected path components.
    pub fn plain(text: impl Into<SharedString>) -> Self {
        let text = text.into();
        Self {
            line: text.len(),
            text,
            file: 0,
            directory_color: None,
        }
    }

    /// Draws the directory in `color`, the file name in the text's own.
    pub fn directory_color(mut self, color: impl Into<Hsla>) -> Self {
        self.directory_color = Some(color.into());
        self
    }

    fn parts(&self) -> [Range<usize>; 3] {
        [
            0..self.file,
            self.file..self.line,
            self.line..self.text.len(),
        ]
    }

    /// The runs of a text of `len` bytes whose first `directory` bytes
    /// are the directory.
    fn runs(&self, style: &TextStyle, len: usize, directory: usize) -> ([TextRun; 2], usize) {
        let mut quiet = style.to_run(directory);
        if let Some(color) = self.directory_color {
            quiet.color = color;
        }
        let rest = style.to_run(len - directory);
        if directory == 0 {
            ([rest, quiet], 1)
        } else {
            ([quiet, rest], 2)
        }
    }

    fn shape(
        &self,
        window: &Window,
        style: &TextStyle,
        text: SharedString,
        directory: usize,
    ) -> ShapedLine {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let (runs, n) = self.runs(style, text.len(), directory);
        window
            .text_system()
            .shape_line(text, font_size, &runs[..n], None)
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

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, TextStyle) {
        let style = window.text_style();
        let line_height = style
            .line_height
            .to_pixels(style.font_size, window.rem_size());
        // the whole path, measured once: the row shrinks the element.
        let whole = self.shape(window, &style, self.text.clone(), self.file);
        let mut layout = Style::default();
        layout.min_size.width = px(0.).into();
        layout.flex_shrink = 1.;
        layout.size = size(px(f32::from(whole.width).ceil()).into(), line_height.into());
        (window.request_layout(layout, [], cx), style)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Bounds<Pixels>,
        _: &mut TextStyle,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        style: &mut TextStyle,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let line_height = style
            .line_height
            .to_pixels(style.font_size, window.rem_size());
        // the same shape as the layout's, from the frame's line cache.
        let whole = self.shape(window, style, self.text.clone(), self.file);
        if whole.width <= bounds.size.width {
            let _ = whole.paint(bounds.origin, line_height, window, cx);
            return;
        }
        let lines = self.cut(window, style, bounds.size.width, cx);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut x = bounds.left();
            for line in lines {
                let width = line.width;
                let _ = line.paint(point(x, bounds.top()), line_height, window, cx);
                x += width;
            }
        });
    }
}

impl PathText {
    /// The parts as drawn when the whole path does not fit in `width`.
    fn cut(&self, window: &Window, style: &TextStyle, width: Pixels, cx: &App) -> Vec<ShapedLine> {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let [directory, file, line] = self.parts().map(|range| self.text[range].to_string());
        let shaped = |text: String, quiet: bool| {
            let at = if quiet { text.len() } else { 0 };
            self.shape(window, style, text.into(), at)
        };
        let mut parts = [shaped(directory.clone(), true), shaped(file.clone(), false)];
        let line = shaped(line, false);
        let ellipsis = shaped(ELLIPSIS.into(), false).width;
        let Some(cuts) = fit(
            [parts[0].width, parts[1].width, line.width],
            ellipsis,
            width,
        ) else {
            return parts.into_iter().chain([line]).collect();
        };
        let mut wrapper = cx.text_system().line_wrapper(style.font(), font_size);
        let mut truncate = |text: &str, room: Pixels| {
            wrapper
                .truncate_line(text.to_string().into(), room, ELLIPSIS, &mut Vec::new())
                .to_string()
        };
        if let Some(room) = cuts.0 {
            parts[0] = match directory.strip_suffix('/') {
                _ if room <= px(0.) => shaped(String::new(), true),
                // keep the slash before the file name after the ellipsis.
                Some(directory) => {
                    let room = room - shaped("/".into(), false).width;
                    shaped(format!("{}/", truncate(directory, room)), true)
                }
                None => shaped(truncate(&directory, room), true),
            };
        }
        if let Some(room) = cuts.1 {
            parts[1] = shaped(truncate(&file, room), false);
        }
        parts.into_iter().chain([line]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Label;
    impl ev_gui::Render for Label {
        fn render(&mut self, _: &mut Window, _: &mut ev_gui::Context<Self>) -> impl IntoElement {
            ev_gui::div()
        }
    }

    #[ev_gui::test]
    fn plain_labels_elide_at_the_final_width_without_protecting_a_path(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|_, _| Label);
        let text = format!(
            "to {} /src/file.rs:37",
            "inspect the synthetic hierarchy ".repeat(6)
        );
        let label = PathText::plain(text.clone());
        assert_eq!(
            label.parts().map(|range| &label.text[range]),
            ["", &text, ""]
        );
        cx.update(|window, cx| {
            let style = window.text_style();
            for width in [80., 200., 80.] {
                let lines = label.cut(window, &style, px(width), cx);
                let shown = lines
                    .iter()
                    .map(|line| line.text.as_ref())
                    .collect::<String>();
                assert!(shown.starts_with("to "));
                assert!(shown.ends_with(ELLIPSIS), "{shown}");
                assert!(
                    !shown.contains(":37"),
                    "the suffix is not a protected line number"
                );
                assert!(lines.iter().fold(px(0.), |width, line| width + line.width) <= px(width));
            }
        });
    }

    #[test]
    fn directory_runs_keep_the_filename_ink() {
        let was_dark = crate::theme::is_dark();
        for dark in [false, true] {
            crate::theme::set_dark(dark);
            let path = PathText::new("./src/file.rs:37").directory_color(crate::theme::faint());
            let style = TextStyle {
                color: crate::theme::muted().into(),
                ..Default::default()
            };
            let (runs, count) = path.runs(&style, path.text.len(), path.file);
            assert_eq!(count, 2);
            assert_eq!(runs[0].len, "./src/".len());
            assert_eq!(runs[0].color, crate::theme::faint().into());
            assert_eq!(runs[1].len, "file.rs:37".len());
            assert_eq!(runs[1].color, crate::theme::muted().into());
        }
        crate::theme::set_dark(was_dark);
    }

    #[test]
    fn hints_split_into_directory_file_and_line() {
        for (hint, parts) in [
            ("/w/src/a.rs:37", ["/w/src/", "a.rs", ":37"]),
            ("/w/src/a.rs", ["/w/src/", "a.rs", ""]),
            ("a.rs:9", ["", "a.rs", ":9"]),
            ("~/notes:draft", ["~/", "notes:draft", ""]),
            ("", ["", "", ""]),
        ] {
            let path = PathText::new(hint.to_string());
            assert_eq!(path.parts().map(|range| &path.text[range]), parts, "{hint}");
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
