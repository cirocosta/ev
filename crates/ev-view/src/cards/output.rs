//! measure the selectable output at its real width before clipping wrapped rows.
use std::{cell::RefCell, rc::Rc};

use gpui::prelude::FluentBuilder;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, GlobalElementId,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, Rgba,
    SharedString, Style, Styled, TextRun, Window, WrappedLine, div, point, px, relative, size,
};

pub(super) struct Section {
    pub(super) id: &'static str,
    pub(super) text: SharedString,
    pub(super) color: Rgba,
}

pub struct Preview {
    prose: bool,
    footer: Option<AnyElement>,
    full: bool,
    sections: Vec<Section>,
    quiet: bool,
}

impl Preview {
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }
}

pub struct Layout {
    child: Option<AnyElement>,
    sections: Vec<Section>,
    footer: AnyElement,
    visible: Pixels,
    overflow: bool,
}

pub fn preview(sections: Vec<Section>, footer: impl IntoElement, full: bool) -> Preview {
    Preview {
        prose: false,
        footer: Some(footer.into_any_element()),
        full,
        sections,
        quiet: false,
    }
}

impl Preview {
    pub(super) fn prose(mut self, prose: bool) -> Self {
        self.prose = prose;
        self
    }
}

impl IntoElement for Preview {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Preview {
    type RequestLayoutState = Rc<RefCell<Layout>>;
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
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let state = Rc::new(RefCell::new(Layout {
            child: None,
            sections: Vec::new(),
            footer: self.footer.take().unwrap(),
            visible: Pixels::ZERO,
            overflow: false,
        }));
        let measured = state.clone();
        let full = self.full;
        let line_height = window.line_height();
        let limit = line_height * super::EXPANDED_LINES;
        let text_style = window.text_style();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let sections = std::mem::take(&mut self.sections);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let id = window.request_measured_layout(style, move |known, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let budget = if full {
                usize::MAX
            } else {
                super::EXPANDED_LINES
            };
            let (rows, visible_sections) =
                measure_sections(&sections, &text_style, font_size, width, budget, window);
            let height = line_height * rows;
            let mut state = measured.borrow_mut();
            state.sections = visible_sections;
            state.overflow = height > limit;
            state.visible = if full { height } else { height.min(limit) };
            let footer = if state.overflow {
                px(24.)
            } else {
                Pixels::ZERO
            };
            size(width.unwrap_or_default(), state.visible + footer)
        });
        (id, state)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut state = state.borrow_mut();
        let mut child = div().w_full().when(!self.prose && !self.quiet, |child| {
            child.bg(crate::theme::code_bg())
        });
        for section in &state.sections {
            child = child.child(div().id(section.id).text_color(section.color).child(
                if section.id.ends_with("-label") {
                    section.text.clone().into_any_element()
                } else {
                    crate::selection::plain(section.text.clone())
                },
            ));
        }
        let mut child = child.into_any_element();
        child.layout_as_root(
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::MinContent,
            ),
            window,
            cx,
        );
        if state.overflow {
            state.footer.layout_as_root(
                size(
                    AvailableSpace::Definite(bounds.size.width),
                    AvailableSpace::Definite(px(24.)),
                ),
                window,
                cx,
            );
        }
        let mask = ContentMask {
            bounds: Bounds::new(bounds.origin, size(bounds.size.width, state.visible)),
        };
        window.with_content_mask(Some(mask), |window| {
            child.prepaint_at(bounds.origin, window, cx);
        });
        state.child = Some(child);
        if state.overflow {
            let origin = bounds.origin + point(Pixels::ZERO, state.visible);
            state.footer.prepaint_at(origin, window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut state = state.borrow_mut();
        let mask = ContentMask {
            bounds: Bounds::new(bounds.origin, size(bounds.size.width, state.visible)),
        };
        window.with_content_mask(Some(mask), |window| {
            state.child.as_mut().unwrap().paint(window, cx);
        });
        if state.overflow {
            state.footer.paint(window, cx);
        }
    }
}

fn measure_sections(
    sections: &[Section],
    style: &gpui::TextStyle,
    font_size: Pixels,
    width: Option<Pixels>,
    budget: usize,
    window: &mut Window,
) -> (usize, Vec<Section>) {
    let mut rows = 0;
    let mut visible = Vec::new();
    for section in sections {
        let remaining = budget.saturating_sub(rows);
        // one extra logical line proves overflow; shaping the hidden tail
        // on every scroll frame defeats the compact preview's row limit.
        let end = if budget == usize::MAX {
            section.text.len()
        } else {
            section
                .text
                .match_indices('\n')
                .nth(remaining)
                .map_or(section.text.len(), |(at, _)| at)
        };
        let text = section.prefix(end).text;
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color: section.color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let Ok(lines) = window
            .text_system()
            .shape_text(text, font_size, &[run], width, None)
        else {
            continue;
        };
        let (count, end) = visible_prefix(&lines, remaining);
        rows += count;
        if remaining > 0 {
            visible.push(section.prefix(end));
        }
        if rows > budget {
            break;
        }
    }
    (rows, visible)
}

impl Section {
    fn prefix(&self, end: usize) -> Self {
        Self {
            id: self.id,
            text: if end >= self.text.len() {
                self.text.clone()
            } else {
                self.text[..end].to_owned().into()
            },
            color: self.color,
        }
    }
}

// only prefixes are made selectable: a paint mask alone does not limit copying.
fn visible_prefix(lines: &[WrappedLine], budget: usize) -> (usize, usize) {
    let mut rows = 0;
    let mut offset = 0;
    let mut end = 0;
    for line in lines {
        let count = line.wrap_boundaries.len() + 1;
        let remaining = budget.saturating_sub(rows);
        if remaining >= count {
            end = offset + line.len();
        } else if remaining > 0 {
            let boundary = line.wrap_boundaries[remaining - 1];
            let glyph = &line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix];
            end = offset + glyph.index;
        }
        rows += count;
        // shaped lines omit the newline separating logical lines.
        offset += line.len() + 1;
    }
    (rows, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, InteractiveElement, ParentElement, Render, Styled, TestAppContext, div, px,
    };

    struct Fixture {
        text: String,
        full: bool,
        width: Pixels,
    }
    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            let footer = super::super::output_footer(0, self.full, move |_, cx| {
                view.update(cx, |view, cx| {
                    view.full = !view.full;
                    cx.notify();
                });
            });
            div()
                .w(self.width)
                .font_family(crate::theme::MONO)
                .text_size(px(12.))
                .line_height(px(18.))
                .child(div().debug_selector(|| "preview".into()).child(preview(
                    vec![Section {
                        id: "fixture-output",
                        text: self.text.clone().into(),
                        color: gpui::rgba(0xffff_ffff),
                    }],
                    footer,
                    self.full,
                )))
        }
    }

    fn height(cx: &mut TestAppContext, text: String, full: bool) -> Pixels {
        let (_, cx) = cx.add_window_view(move |_, _| Fixture {
            text,
            full,
            width: px(180.),
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.debug_bounds("preview").unwrap().size.height
    }

    #[gpui::test]
    fn dragging_past_the_footer_copies_only_visible_rows(cx: &mut TestAppContext) {
        let text = (1..=80)
            .map(|row| format!("row {row}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (view, cx) = cx.add_window_view(|_, _| Fixture {
            text: text.clone(),
            full: false,
            width: px(180.),
        });
        cx.simulate_resize(size(px(400.), px(1800.)));
        for full in [false, true] {
            view.update(cx, |view, cx| {
                view.full = full;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let bounds = cx.debug_bounds("preview").unwrap();
            let from = bounds.origin + point(px(0.), px(9.));
            let to = bounds.origin + point(px(180.), px(1700.));
            cx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_mouse_move(
                to,
                Some(gpui::MouseButton::Left),
                gpui::Modifiers::default(),
            );
            cx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_keystrokes("cmd-c");
            let copied = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap();
            let expected = if full {
                text.clone()
            } else {
                text.lines().take(15).collect::<Vec<_>>().join("\n")
            };
            assert_eq!(copied, expected);
        }
    }

    #[gpui::test]
    fn wrapped_utf8_prefix_excludes_hidden_text(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Fixture {
            text: String::new(),
            full: false,
            width: px(180.),
        });
        cx.update(|window, _| {
            let text: SharedString = "é界 wrapped output ".repeat(100).into();
            let run = TextRun {
                len: text.len(),
                font: gpui::font(crate::theme::MONO),
                color: gpui::rgba(0xffff_ffff).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let lines = window
                .text_system()
                .shape_text(text.clone(), px(12.), &[run], Some(px(180.)), None)
                .unwrap();
            let (rows, end) = visible_prefix(&lines, 15);
            assert!(rows > 15);
            assert!(end < text.len());
            assert!(text.is_char_boundary(end));
            let visible: SharedString = text[..end].to_owned().into();
            assert!(!visible.contains(&text[end..]));
            assert_eq!(visible_prefix(&lines, usize::MAX).1, text.len());
            assert_eq!(visible_prefix(&lines, 0).1, 0);
        });
    }

    #[gpui::test]
    fn compact_measurement_preserves_wrapping_and_blank_lines(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Fixture {
            text: String::new(),
            full: false,
            width: px(180.),
        });
        cx.update(|window, _| {
            let style = window.text_style();
            for text in [
                String::new(),
                "\n".into(),
                "a\n".into(),
                "a\n\nb\n".into(),
                "\n".repeat(14),
                "\n".repeat(15),
                "é界 wrapped output \n\n".repeat(40),
                "é界 wrapped output ".repeat(100),
            ] {
                let section = Section {
                    id: "output",
                    text: text.into(),
                    color: crate::theme::text(),
                };
                let run = TextRun {
                    len: section.text.len(),
                    font: style.font(),
                    color: section.color.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                for width in [None, Some(px(36.)), Some(px(180.))] {
                    let all = window
                        .text_system()
                        .shape_text(
                            section.text.clone(),
                            px(12.),
                            std::slice::from_ref(&run),
                            width,
                            None,
                        )
                        .unwrap();
                    for budget in [0, 1, 15, 16, usize::MAX] {
                        let (expected_rows, expected_end) = visible_prefix(&all, budget);
                        let (rows, visible) = measure_sections(
                            std::slice::from_ref(&section),
                            &style,
                            px(12.),
                            width,
                            budget,
                            window,
                        );
                        assert_eq!(rows > budget, expected_rows > budget);
                        assert_eq!(visible.len(), usize::from(budget > 0));
                        if budget > 0 {
                            assert_eq!(visible[0].text.as_ref(), &section.text[..expected_end]);
                        }
                    }
                }
            }
        });
    }

    #[gpui::test]
    fn compact_measurement_stops_after_detecting_overflow(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Fixture {
            text: String::new(),
            full: false,
            width: px(180.),
        });
        cx.update(|window, _| {
            let sections = ["output", "hidden-output"].map(|id| Section {
                id,
                text: vec!["row"; 10_000].join("\n").into(),
                color: crate::theme::text(),
            });
            let style = window.text_style();
            let (rows, visible) =
                measure_sections(&sections, &style, px(12.), Some(px(180.)), 15, window);
            assert_eq!(rows, 16, "only one extra row is needed to detect overflow");
            assert_eq!(visible.len(), 1, "hidden sections must not be measured");
            assert_eq!(visible[0].text.lines().count(), 15);
            let (rows, visible) = measure_sections(
                &sections,
                &style,
                px(12.),
                Some(px(180.)),
                usize::MAX,
                window,
            );
            assert_eq!(rows, 20_000, "full output still measures every row");
            assert_eq!(visible.len(), 2);
        });
    }

    #[gpui::test]
    fn sections_share_one_fifteen_row_budget(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Fixture {
            text: String::new(),
            full: false,
            width: px(180.),
        });
        cx.update(|window, _| {
            let sections = ["command", "output"].map(|id| Section {
                id,
                text: ["row"; 12].join("\n").into(),
                color: crate::theme::text(),
            });
            let style = window.text_style();
            let (rows, visible) =
                measure_sections(&sections, &style, px(12.), Some(px(180.)), 15, window);
            assert_eq!(rows, 16);
            assert_eq!(visible.len(), 2);
            assert_eq!(visible[0].text.lines().count(), 12);
            assert_eq!(visible[1].text.lines().count(), 3);
        });
    }

    #[gpui::test]
    fn a_section_after_an_exact_fit_still_detects_overflow(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Fixture {
            text: String::new(),
            full: false,
            width: px(180.),
        });
        cx.update(|window, _| {
            let style = window.text_style();
            for head in [
                vec!["row"; 15].join("\n"),
                format!("{}\n", vec!["row"; 14].join("\n")),
            ] {
                for tail in ["", "\n", "é界"] {
                    let sections = [head.as_str(), tail].map(|text| Section {
                        id: "output",
                        text: text.to_owned().into(),
                        color: crate::theme::text(),
                    });
                    let (rows, visible) =
                        measure_sections(&sections, &style, px(12.), Some(px(180.)), 15, window);
                    assert_eq!(rows, 16);
                    assert_eq!(visible.len(), 1);
                    assert_eq!(visible[0].text.as_ref(), head.as_str());
                }
            }
        });
    }

    #[gpui::test]
    fn fifteen_rows_fit_and_sixteen_rows_get_a_footer(cx: &mut TestAppContext) {
        let lines = |count| vec!["row"; count].join("\n");
        assert_eq!(height(cx, lines(15), false), px(270.));
        assert_eq!(height(cx, lines(16), false), px(294.));
        assert_eq!(height(cx, lines(16), true), px(312.));
    }

    #[gpui::test]
    fn a_single_wrapped_line_is_clipped_and_can_expand(cx: &mut TestAppContext) {
        let text = "wrapped output ".repeat(100);
        assert_eq!(height(cx, text.clone(), false), px(294.));
        assert!(height(cx, text, true) > px(294.));
    }
    #[gpui::test]
    fn resizing_and_toggling_remeasure_wrapped_output(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Fixture {
            text: "wrapped output ".repeat(100),
            full: false,
            width: px(180.),
        });
        cx.simulate_resize(size(px(800.), px(1800.)));
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(cx.debug_bounds("preview").unwrap().size.height, px(294.));
        let footer = cx.debug_bounds("output-show-full").unwrap();
        cx.simulate_click(footer.center(), gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(view.read_with(cx, |view, _| view.full));
        let narrow = cx.debug_bounds("preview").unwrap().size.height;
        assert!(narrow > px(294.));
        view.update(cx, |view, cx| {
            view.width = px(360.);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("preview").unwrap().size.height < narrow);
        let footer = cx.debug_bounds("output-show-less").unwrap();
        cx.simulate_click(footer.center(), gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(!view.read_with(cx, |view, _| view.full));
        assert_eq!(cx.debug_bounds("preview").unwrap().size.height, px(294.));
    }
}
