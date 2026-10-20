//! The column of an answer's blocks. A long answer is one row of the
//! transcript, which GPUI lays out whole each frame it shows. Laid out
//! whole once at a width, the column then lays out only the blocks near
//! the view, and stands in for the others by the heights they took
//! before rounding, so that every block sits where it would.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Display, Element, ElementId, FlexDirection,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Length, ParentElement, Pixels,
    Position, Style, Styled, TextStyleRefinement, Window, div, px, relative, size,
};

use crate::selection::Selection;

/// The blocks of an answer, one above the other.
pub struct Column {
    id: ElementId,
    children: Vec<Option<AnyElement>>,
    /// The selection texts each block holds, so that blocks out of view
    /// take no part in hit tests.
    slots: Vec<Range<usize>>,
    selection: Option<Selection>,
    /// What the blocks' heights depend on besides their width, and the
    /// width of the list it is drawn in: laid out whole whenever either
    /// changes, and every frame while `None`.
    key: Option<(u64, Pixels)>,
    /// A block drawn even out of view, such as the hovered one, whose
    /// hover handler must see the pointer leave.
    keep: Option<usize>,
}

/// Space between blocks.
const GAP: f32 = 10.;
/// How far past the part seen last blocks are laid out, in views: a
/// frame that scrolls further lays out the blocks it shows alone.
const REACH: f32 = 0.25;
/// How far past the view blocks still draw, for parts of a block that
/// reach out of it.
const SLACK: f32 = 32.;

impl Column {
    pub fn new(
        id: ElementId,
        key: Option<(u64, Pixels)>,
        selection: Option<Selection>,
        keep: Option<usize>,
    ) -> Self {
        Self {
            id,
            children: Vec::new(),
            slots: Vec::new(),
            selection,
            key,
            keep,
        }
    }

    /// Adds a block whose texts took the selection's `slots`.
    pub fn block(&mut self, child: AnyElement, slots: Range<usize>) {
        self.children.push(Some(child));
        self.slots.push(slots);
    }
}

/// What the column learned when last drawn.
#[derive(Default)]
struct Placed {
    key: Option<(u64, Pixels)>,
    scale: f32,
    /// Each block's height, as layout found it before rounding, so that
    /// a block stood in for by its height leaves the others where they
    /// would be.
    heights: Vec<Pixels>,
    /// The part of the column in view, from its top, and the height of
    /// the view.
    seen: Option<(Range<Pixels>, Pixels)>,
}

impl Placed {
    /// The blocks to lay out: those near the part seen last, as a frame
    /// scrolls by less than the view.
    fn near(&self, keep: Option<usize>) -> Vec<bool> {
        let Some((seen, view)) = &self.seen else {
            return vec![true; self.heights.len()];
        };
        let reach = *view * REACH;
        let (from, to) = (seen.start - reach, seen.end + reach);
        let mut top = px(0.);
        self.heights
            .iter()
            .enumerate()
            .map(|(ix, &height)| {
                let near = top + height >= from && top <= to;
                top += height + px(GAP);
                near || keep == Some(ix)
            })
            .collect()
    }
}

/// How each block was laid out this frame.
enum Part {
    /// In place, in a column of its own that measures it.
    Laid { slot: LayoutId },
    /// Stood in for by an empty box of its height.
    Spacer(LayoutId),
}

pub struct Layout {
    parts: Vec<Part>,
    /// The heights the laid out blocks took, before rounding.
    heights: Rc<RefCell<Vec<Option<Pixels>>>>,
    whole: bool,
}

impl IntoElement for Column {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

fn text_style() -> TextStyleRefinement {
    TextStyleRefinement {
        line_height: Some(relative(1.5)),
        ..TextStyleRefinement::default()
    }
}

/// A box that takes `height` in the column.
fn spacer(height: Pixels, window: &mut Window, cx: &mut App) -> LayoutId {
    let mut style = Style::default();
    style.size.height = Length::Definite(height.into());
    window.request_layout(style, [], cx)
}

/// A column of its own for `child`, as the column would lay it out, with
/// a zero-width box over its height that notes that height unrounded.
fn slot(
    child: LayoutId,
    ix: usize,
    heights: &Rc<RefCell<Vec<Option<Pixels>>>>,
    window: &mut Window,
    cx: &mut App,
) -> LayoutId {
    let mut probe = Style {
        position: Position::Absolute,
        ..Style::default()
    };
    probe.inset.top = px(0.).into();
    probe.inset.left = px(0.).into();
    let heights = heights.clone();
    let probe = window.request_measured_layout(probe, move |_, space, _, _| {
        // an absolute box is offered its container's height, unrounded.
        let height = match space.height {
            AvailableSpace::Definite(height) => Some(height),
            _ => None,
        };
        heights.borrow_mut()[ix] = height;
        size(px(0.), px(0.))
    });
    let style = Style {
        display: Display::Flex,
        flex_direction: FlexDirection::Column,
        ..Style::default()
    };
    window.request_layout(style, [child, probe], cx)
}

impl Element for Column {
    type RequestLayoutState = Layout;
    /// The blocks to paint: those in view, the kept one, and blocks in
    /// view that layout stood in for, each laid out alone.
    type PrepaintState = (Vec<usize>, Vec<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Layout) {
        let id = id.expect("a column has an id");
        let scale = window.scale_factor();
        let count = self.children.len();
        let near = window.with_element_state(id, |placed: Option<Placed>, _| {
            let placed = placed.unwrap_or_default();
            let same = self.key.is_some()
                && placed.key == self.key
                && placed.scale.to_bits() == scale.to_bits()
                && placed.heights.len() == count;
            let near = same.then(|| (placed.near(self.keep), placed.heights.clone()));
            (near, placed)
        });
        let whole = near.is_none();
        let (near, known) = near.unwrap_or_else(|| (vec![true; count], Vec::new()));
        let heights = Rc::new(RefCell::new(vec![None; count]));
        let parts = window.with_text_style(Some(text_style()), |window| {
            self.children
                .iter_mut()
                .enumerate()
                .map(|(ix, child)| {
                    if near[ix] {
                        let child = child.as_mut().expect("a block").request_layout(window, cx);
                        Part::Laid {
                            slot: slot(child, ix, &heights, window, cx),
                        }
                    } else {
                        Part::Spacer(spacer(known[ix], window, cx))
                    }
                })
                .collect::<Vec<_>>()
        });
        let style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            gap: gpui::Size {
                width: px(0.).into(),
                height: px(GAP).into(),
            },
            ..Style::default()
        };
        let ids = parts.iter().map(|part| match part {
            Part::Laid { slot } | Part::Spacer(slot) => *slot,
        });
        let layout = window.request_layout(style, ids.collect::<Vec<_>>(), cx);
        (
            layout,
            Layout {
                parts,
                heights,
                whole,
            },
        )
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Layout,
        window: &mut Window,
        cx: &mut App,
    ) -> (Vec<usize>, Vec<AnyElement>) {
        let id = id.expect("a column has an id");
        let mask = window.content_mask().bounds;
        let (top, bottom) = (mask.top() - px(SLACK), mask.bottom() + px(SLACK));
        let mut paint = Vec::new();
        let mut alone = Vec::new();
        let mut missed = false;
        window.with_text_style(Some(text_style()), |window| {
            for (ix, part) in layout.parts.iter().enumerate() {
                match part {
                    Part::Laid { slot } => {
                        let b = window.layout_bounds(*slot);
                        self.children[ix]
                            .as_mut()
                            .expect("a block")
                            .prepaint(window, cx);
                        if self.keep == Some(ix) || (b.bottom() >= top && b.top() <= bottom) {
                            paint.push(ix);
                        }
                    }
                    Part::Spacer(spacer) => {
                        let b = window.layout_bounds(*spacer);
                        if b.bottom() >= mask.top() && b.top() <= mask.bottom() {
                            // scrolled further than a view since the last frame:
                            // lay it out alone here, and in place next frame.
                            missed = true;
                            let child = self.children[ix].take().expect("a block");
                            let mut block = div()
                                .w(b.size.width)
                                .flex()
                                .flex_col()
                                .child(child)
                                .into_any_element();
                            block.prepaint_as_root(
                                b.origin,
                                size(
                                    AvailableSpace::Definite(b.size.width),
                                    AvailableSpace::MinContent,
                                ),
                                window,
                                cx,
                            );
                            alone.push(block);
                        } else if let Some(selection) = &self.selection {
                            selection.unplace(self.slots[ix].clone());
                        }
                    }
                }
            }
        });
        let measured = layout.heights.borrow();
        let seen = (mask.top().max(bounds.top()) - bounds.top())
            ..(mask.bottom().min(bounds.bottom()) - bounds.top());
        let key = self.key;
        let scale = window.scale_factor();
        let whole = layout.whole;
        let kept = window.with_element_state(id, |placed: Option<Placed>, _| {
            let mut placed = placed.unwrap_or_default();
            if whole {
                placed.heights = vec![px(0.); measured.len()];
            }
            for (height, now) in placed.heights.iter_mut().zip(measured.iter()) {
                if let Some(now) = now {
                    *height = *now;
                }
            }
            // a block that did not note its height leaves the column to be
            // laid out whole again.
            let noted = !whole || measured.iter().all(Option::is_some);
            placed.key = key.filter(|_| noted);
            placed.scale = scale;
            placed.seen = Some((seen, mask.size.height));
            (placed.key.is_some(), placed)
        });
        if missed || (whole && kept) {
            // the next frame lays out only the blocks near the view, and
            // frames that reuse it then carry no more than those.
            // once: the view that holds the column draws again.
            let view = window.current_view();
            window.on_next_frame(move |_, cx| cx.notify(view));
            #[cfg(feature = "perf")]
            ASKED.set(true);
        }
        (paint, alone)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Layout,
        (paint, alone): &mut (Vec<usize>, Vec<AnyElement>),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_text_style(Some(text_style()), |window| {
            for &ix in paint.iter() {
                if let Some(child) = self.children[ix].as_mut() {
                    child.paint(window, cx);
                }
            }
            for block in alone {
                block.paint(window, cx);
            }
        });
    }
}

#[cfg(feature = "perf")]
thread_local! {
    static ASKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a column asked for another frame since the last call, for
/// perf cases, whose hidden windows draw only when told.
#[cfg(feature = "perf")]
pub fn asked() -> bool {
    ASKED.replace(false)
}

/// Wraps a list, and notes its width for the rows it draws while it
/// lays them out.
pub struct Probe {
    pub child: AnyElement,
    pub width: std::rc::Rc<std::cell::Cell<Option<Pixels>>>,
}

impl IntoElement for Probe {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Probe {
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
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.width.set(Some(bounds.size.width));
        self.child.prepaint(window, cx);
        self.width.set(None);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui::{
        IntoElement, ListAlignment, ListState, ParentElement, Pixels, Render, Styled, StyledText,
        TextLayout, px,
    };

    use super::{Column, Probe};

    /// A list of one long answer of blocks of unrounded heights, its
    /// column keyed or laid out whole every frame.
    struct Answer {
        list: ListState,
        width: Rc<Cell<Option<Pixels>>>,
        keyed: bool,
        texts: Rc<RefCell<Vec<TextLayout>>>,
    }

    impl Render for Answer {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let (width, keyed, texts) = (self.width.clone(), self.keyed, self.texts.clone());
            let list = gpui::list(self.list.clone(), move |_, _, _| {
                texts.borrow_mut().clear();
                let key = width.get().filter(|_| keyed).map(|w| (1, w));
                let mut column = Column::new("blocks".into(), key, None, None);
                for b in 0..60 {
                    let text = StyledText::new("word ".repeat(1 + b * 7 % 40));
                    texts.borrow_mut().push(text.layout().clone());
                    column.block(
                        gpui::div()
                            .text_size(px(13.5))
                            .child(text)
                            .into_any_element(),
                        0..0,
                    );
                }
                column.into_any_element()
            })
            .size_full();
            gpui::div().size_full().child(Probe {
                child: list.into_any_element(),
                width: self.width.clone(),
            })
        }
    }

    /// Blocks laid out near the view sit exactly where the whole column
    /// puts them, though the blocks between are stood in for.
    #[gpui::test]
    fn blocks_in_view_sit_where_the_whole_column_puts_them(cx: &mut gpui::TestAppContext) {
        let windows = [true, false].map(|keyed| {
            let texts = Rc::new(RefCell::new(Vec::new()));
            let list = ListState::new(1, ListAlignment::Top, px(200.));
            let answer = Answer {
                list: list.clone(),
                width: Rc::default(),
                keyed,
                texts: texts.clone(),
            };
            let window = cx.add_window(|_, _| answer);
            (window, list, texts)
        });
        for step in 0..12 {
            for (window, list, _) in &windows {
                list.scroll_by(px(if step < 8 { 150. } else { -90. }));
                gpui::AnyWindowHandle::from(*window)
                    .update(cx, |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear();
                    })
                    .unwrap();
            }
            let [(_, list, keyed), (_, _, whole)] = &windows;
            let view = list.viewport_bounds();
            let (keyed, whole) = (keyed.borrow(), whole.borrow());
            let shown: Vec<_> = (0..whole.len())
                .filter(|&b| {
                    let at = whole[b].bounds();
                    at.bottom() > view.top() && at.top() < view.bottom()
                })
                .collect();
            assert_ne!(shown, [] as [usize; 0], "blocks in view at step {step}");
            for b in shown {
                assert_eq!(
                    keyed[b].bounds(),
                    whole[b].bounds(),
                    "block {b} at step {step}"
                );
            }
        }
    }

    /// A long answer that opens with a table too wide for its column.
    struct WideTable {
        list: ListState,
        width: Rc<Cell<Option<Pixels>>>,
        blocks: Vec<crate::markdown::Block>,
    }

    impl Render for WideTable {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let (width, blocks) = (self.width.clone(), self.blocks.clone());
            let list = gpui::list(self.list.clone(), move |_, _, _| {
                let key = width.get().map(|w| (1, w));
                let mut column = Column::new("blocks".into(), key, None, None);
                let diagrams = crate::markdown::Diagrams::default();
                for block in &blocks {
                    column.block(crate::markdown::render_block(block, &diagrams), 0..0);
                }
                column.into_any_element()
            })
            .size_full();
            gpui::div().size_full().child(Probe {
                child: list.into_any_element(),
                width: self.width.clone(),
            })
        }
    }

    /// A table scrolled sideways keeps its place when the column stands
    /// in for it while the answer stays in view.
    #[gpui::test]
    fn a_table_keeps_its_sideways_scroll_out_of_view(cx: &mut gpui::TestAppContext) {
        let head = (0..10).map(|c| format!("column {c}")).collect::<Vec<_>>();
        let cells = ["a fairly long cell of words"; 10];
        let mut source = format!(
            "| {} |\n|{}\n| {} |\n\n",
            head.join(" | "),
            "---|".repeat(10),
            cells.join(" | "),
        );
        for p in 0..60 {
            source.push_str(&"word ".repeat(20 + p % 30));
            source.push_str("\n\n");
        }
        let list = ListState::new(1, ListAlignment::Top, px(200.));
        let (_, cx) = cx.add_window_view(|_, _| WideTable {
            list: list.clone(),
            width: Rc::default(),
            blocks: crate::markdown::parse(&source),
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
        };
        draw(cx);
        draw(cx);
        let before = cx.debug_bounds("table").expect("table in view");
        let at = before.origin + gpui::point(px(40.), px(10.));
        cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(-120.), px(0.))),
            ..Default::default()
        });
        draw(cx);
        let scrolled = cx.debug_bounds("table").expect("table in view");
        assert_eq!(scrolled.origin.x, before.origin.x - px(120.));
        list.scroll_by(px(1500.));
        draw(cx);
        draw(cx);
        assert_eq!(
            list.logical_scroll_top().item_ix,
            0,
            "the answer is in view"
        );
        list.scroll_by(px(-1500.));
        draw(cx);
        draw(cx);
        let back = cx.debug_bounds("table").expect("table in view");
        assert_eq!(back.origin.x, scrolled.origin.x);
    }
}
