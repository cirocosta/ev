//! The status bar under the text: the mode and command feedback on the
//! left, the modified state and the cursor position on the right. It
//! changes with every keystroke, so it is painted as two shaped lines: a
//! row of truncating divs added a third to each editor frame's
//! allocations.

use gpui::{
    App, Bounds, CursorStyle, Element, ElementId, Entity, GlobalElementId, Hitbox, HitboxBehavior,
    IntoElement, LayoutId, Pixels, Style, TextRun, Window, fill, point, px, size,
};

use super::FileEditor;
use crate::theme;

pub(super) const HEIGHT: Pixels = px(28.);
const PAD: Pixels = px(12.);
const GAP: &str = "  ";
const TEXT: Pixels = px(11.);
const LINE: Pixels = px(16.);

pub(super) struct Footer {
    pub(super) editor: Entity<FileEditor>,
}

pub(super) fn status(editor: &FileEditor) -> std::borrow::Cow<'_, str> {
    // pending commands take precedence, especially a destructive ex command.
    let command = editor.buffer.status();
    if command.is_empty() {
        std::borrow::Cow::Owned(editor.search.status())
    } else {
        std::borrow::Cow::Borrowed(command)
    }
}

/// Where the two halves go in a bar `width` wide: the right half keeps
/// its width when it fits, the left half gets the room left of it. Each
/// is (x from the left edge, width).
pub(super) fn place(width: Pixels, left: Pixels, right: Pixels) -> [(Pixels, Pixels); 2] {
    let room = (width - PAD - PAD).max(px(0.));
    let right = right.min(room);
    let gap = if right > px(0.) { PAD } else { px(0.) };
    let left = left.min((room - right - gap).max(px(0.)));
    [(PAD, left), (width - PAD - right, right)]
}

impl IntoElement for Footer {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for Footer {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        // the column stretches it; a percentage width resolves to 0 in a
        // pane whose width is not definite yet.
        style.size.height = HEIGHT.into();
        style.flex_shrink = 0.;
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // the editor above shows the text cursor; the bar is not text.
        window.set_cursor_style(CursorStyle::Arrow, hitbox);
        let font = window.text_style().font();
        let run = |len: usize, color: gpui::Rgba| TextRun {
            len,
            font: font.clone(),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let editor = self.editor.read(cx);
        let mode = editor.mode();
        let status = status(editor);
        let mut left = String::from(mode);
        let mut left_runs = vec![run(mode.len(), theme::muted())];
        if !status.is_empty() {
            left.push_str(GAP);
            left.push_str(&status);
            left_runs.push(run(GAP.len() + status.len(), theme::text()));
        }
        let mut right = String::new();
        let mut right_runs = Vec::with_capacity(2);
        if editor.dirty() {
            right.push_str("Modified");
            right.push_str(GAP);
            right_runs.push(run(right.len(), theme::accent()));
        }
        let position = editor.position_label();
        right.push_str(&position);
        right_runs.push(run(position.len(), theme::muted()));
        window.paint_quad(fill(
            Bounds::new(bounds.origin, size(bounds.size.width, px(1.))),
            theme::border(),
        ));
        let text = window.text_system().clone();
        let left_line = text.shape_line(left.into(), TEXT, &left_runs, None);
        let right_line = text.shape_line(right.into(), TEXT, &right_runs, None);
        let [(lx, lw), (rx, rw)] = place(
            (bounds.size.width - crate::find::LAUNCHER_WIDTH).max(px(0.)),
            left_line.width,
            right_line.width,
        );
        // the hairline takes the bar's first pixel; center in the rest.
        let top = bounds.origin.y + px(1.) + (HEIGHT - px(1.) - LINE) / 2.;
        for (line, mut runs, x, w) in [
            (left_line, left_runs, lx, lw),
            (right_line, right_runs, rx, rw),
        ] {
            if w <= px(0.) {
                continue;
            }
            let line = if line.width > w {
                let cut = cx
                    .text_system()
                    .line_wrapper(font.clone(), TEXT)
                    .truncate_line(line.text.clone(), w, "\u{2026}", &mut runs);
                text.shape_line(cut, TEXT, &runs, None)
            } else {
                line
            };
            let _ = line.paint(point(bounds.origin.x + x, top), LINE, window, cx);
        }
        self.editor.update(cx, |editor, _| editor.footer = bounds);
    }
}
