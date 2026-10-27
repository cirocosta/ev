//! The column of an answer's blocks. A long answer is one row of the
//! transcript, which GPUI lays out whole each frame it shows. The column
//! lays out only the blocks near the view, and stands in for the others
//! by the heights they took before rounding, so that every block sits
//! where it would. Heights it has not measured yet at a width are
//! guessed, from a block's height at the width before or from an
//! estimate; frames then measure a few blocks each, nearest the view
//! first, and keep the part in view where it was.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Display, Element, ElementId, FlexDirection,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Length, ListOffset, ListState,
    ParentElement, Pixels, Position, Style, Styled, TextStyleRefinement, Window, div, px, relative,
    size,
};

use crate::selection::Selection;

/// The blocks of an answer, one above the other.
#[must_use]
pub struct Column {
    id: ElementId,
    blocks: Blocks,
    /// What the blocks' heights depend on besides their width, and the
    /// width of the list it is drawn in: heights are measured again
    /// whenever either changes, and the column is laid out whole every
    /// frame while `None`.
    key: Option<(u64, Pixels)>,
    /// The uncapped container width, used only to defer background work
    /// while its edge moves, even when the height key stays the same.
    container_width: Option<Pixels>,
    /// A block drawn even out of view, such as the hovered one, whose
    /// hover handler must see the pointer leave.
    keep: Option<usize>,
    /// Guesses a block's height at a width; without it, a column whose
    /// key changed is laid out whole once.
    estimate: Option<Box<dyn Fn(usize, Pixels) -> Pixels>>,
    /// Where the view likely is in a column not drawn before.
    lean: Lean,
    /// Where the list that holds the column keeps its place.
    shift: Option<Shift>,
}

/// The end of a column the view is likely nearest, for a column not
/// drawn before: a list that follows its tail shows the ends of rows.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Lean {
    #[default]
    Head,
    Tail,
}

/// How a column in row `row` of a list keeps what the reader sees in
/// place as it learns the heights of blocks above the view: the list
/// moves by what they grew, before it lays out its rows again.
#[derive(Clone)]
pub struct Shift {
    pub row: usize,
    pub pending: Pending,
}

impl Shift {
    fn ask(&self, changes: Vec<(Range<Pixels>, Pixels)>) {
        *self.pending.borrow_mut() = Some(PendingShift {
            row: self.row,
            origin: px(0.),
            changes,
        });
    }
}

/// One layout transition, with old block ranges relative to its viewport.
#[derive(Default)]
pub struct PendingShift {
    row: usize,
    origin: Pixels,
    changes: Vec<(Range<Pixels>, Pixels)>,
}

impl PendingShift {
    fn correction(&self, offset: Pixels) -> Pixels {
        let at = offset - self.origin;
        self.changes
            .iter()
            .map(|(range, by)| {
                if at <= range.start {
                    px(0.)
                } else if at >= range.end {
                    *by
                } else {
                    // inside a changed block, retain distance from its start, capped
                    // by its new height rather than forcing a proportional jump.
                    let within = at - range.start;
                    within.min((range.end - range.start + *by).max(px(0.))) - within
                }
            })
            .fold(px(0.), |total, by| total + by)
    }
}

/// The next correction, consumed before the list lays its rows out again.
pub type Pending = Rc<RefCell<Option<PendingShift>>>;

/// Space between blocks.
const GAP: f32 = 10.;
/// How far past the part seen last blocks are laid out, in views: a
/// frame that scrolls further lays out the blocks it shows alone.
const REACH: f32 = 0.25;
/// How far past the view blocks still draw, for parts of a block that
/// reach out of it.
const SLACK: f32 = 32.;
/// How much of a column not drawn before is laid out from the end it
/// leans to, in views of guessed height.
const LEAN: f32 = 1.5;
/// How much a frame measures of the blocks not measured yet, in views
/// of guessed height.
const MEASURE: f32 = 3.;

impl Column {
    pub fn new(
        id: ElementId,
        key: Option<(u64, Pixels)>,
        selection: Option<Selection>,
        keep: Option<usize>,
    ) -> Self {
        Self {
            id,
            blocks: Blocks {
                built: Vec::new(),
                later: Vec::new(),
                slots: Vec::new(),
                selection,
            },
            key,
            container_width: None,
            keep,
            estimate: None,
            lean: Lean::Head,
            shift: None,
        }
    }

    /// Guesses heights with `estimate` (block, width) instead of laying
    /// the column out whole, from the end `lean` says the view is
    /// nearest, keeping the list's place through `shift`.
    pub fn guessed(
        mut self,
        estimate: impl Fn(usize, Pixels) -> Pixels + 'static,
        lean: Lean,
        shift: Option<Shift>,
    ) -> Self {
        self.estimate = Some(Box::new(estimate));
        self.lean = lean;
        self.shift = shift;
        self
    }

    /// Tracks container motion separately from the width heights depend on.
    pub fn container_width(mut self, width: Option<Pixels>) -> Self {
        self.container_width = width;
        self
    }

    /// Adds a block whose texts took the selection's `slots`.
    pub fn block(&mut self, child: AnyElement, slots: Range<usize>) {
        self.blocks.built.push(Some(child));
        self.blocks.later.push(None);
        self.blocks.slots.push(slots);
    }

    /// Adds a block that `build` makes from its index only if a frame
    /// lays it out; its texts hold the selection's `slots` already, and
    /// take them then. Blocks share one `build`, so that leaving a block
    /// for later allocates nothing.
    pub fn later(&mut self, build: &Build, slots: Range<usize>) {
        self.blocks.built.push(None);
        self.blocks.later.push(Some(Rc::clone(build)));
        self.blocks.slots.push(slots);
    }
}

/// Builds the block at an index of a column.
pub type Build = Rc<dyn Fn(usize) -> AnyElement>;

/// The blocks' elements, each built when a frame first needs it.
struct Blocks {
    built: Vec<Option<AnyElement>>,
    later: Vec<Option<Build>>,
    /// The selection texts each block holds, so that blocks out of view
    /// take no part in hit tests.
    slots: Vec<Range<usize>>,
    selection: Option<Selection>,
}

impl Blocks {
    fn len(&self) -> usize {
        self.built.len()
    }

    /// Block `ix`, built now if it was left for later.
    fn get(&mut self, ix: usize) -> &mut AnyElement {
        if self.built[ix].is_none()
            && let Some(build) = self.later[ix].take()
        {
            let child = match &self.selection {
                Some(selection) => selection.refill(self.slots[ix].clone(), || build(ix)),
                None => build(ix),
            };
            self.built[ix] = Some(child);
        }
        self.built[ix].as_mut().expect("a block")
    }

    fn take(&mut self, ix: usize) -> AnyElement {
        self.get(ix);
        self.built[ix].take().expect("a block")
    }

    /// Takes the texts of block `ix` out of hit tests: it was not drawn.
    fn unplace(&self, ix: usize) {
        if let Some(selection) = &self.selection {
            selection.unplace(self.slots[ix].clone());
        }
    }
}

/// What the column learned when last drawn.
#[derive(Default)]
struct Placed {
    key: Option<(u64, Pixels)>,
    container_width: Option<Pixels>,
    scale: f32,
    /// Each block's height, as layout found it before rounding, so that
    /// a block stood in for by its height leaves the others where they
    /// would be; or a guess, until measured.
    heights: Vec<Pixels>,
    /// Which heights layout found at this key.
    exact: Vec<bool>,
    /// The part of the column in view, from its top, and the height of
    /// the view.
    seen: Option<(Range<Pixels>, Pixels)>,
}

impl Placed {
    /// The blocks to lay out: those near the part seen last, as a frame
    /// scrolls by less than the view, or those at the end the view is
    /// likely nearest. Blocks above the part seen are laid out only once
    /// measured, as a height that changes there would move the view.
    fn near(&self, keep: Option<usize>, lean: Lean, view: Pixels) -> Vec<bool> {
        let count = self.heights.len();
        let Some((seen, view)) = &self.seen else {
            let mut near = vec![false; count];
            let mut left = view * LEAN;
            let order: Box<dyn Iterator<Item = usize>> = match lean {
                Lean::Head => Box::new(0..count),
                Lean::Tail => Box::new((0..count).rev()),
            };
            for ix in order {
                if left <= px(0.) {
                    break;
                }
                near[ix] = true;
                left -= self.heights[ix] + px(GAP);
            }
            if let Some(keep) = keep.filter(|&k| k < count) {
                near[keep] = true;
            }
            return near;
        };
        let reach = *view * REACH;
        let (from, to) = (seen.start - reach, seen.end + reach);
        let mut top = px(0.);
        self.heights
            .iter()
            .enumerate()
            .map(|(ix, &height)| {
                let bottom = top + height;
                let near = bottom >= from && top <= to;
                let above = bottom < seen.start;
                top = bottom + px(GAP);
                (near && (self.exact[ix] || !above)) || keep == Some(ix)
            })
            .collect()
    }

    /// Guesses heights for a new key: each block's height at the width
    /// before, scaled as its estimate scales, else its estimate.
    fn guess(
        &mut self,
        key: (u64, Pixels),
        estimate: &dyn Fn(usize, Pixels) -> Pixels,
        count: usize,
    ) {
        let width = key.1;
        let before = self
            .key
            .map(|(_, w)| w)
            .filter(|_| self.heights.len() == count);
        self.heights = (0..count)
            .map(|ix| {
                let guess = estimate(ix, width);
                match before {
                    Some(before) => {
                        let was = estimate(ix, before);
                        if was > px(0.) {
                            self.heights[ix] * (guess / was)
                        } else {
                            self.heights[ix]
                        }
                    }
                    None => guess,
                }
            })
            .collect();
        if before.is_none() {
            self.seen = None;
        }
        self.exact = vec![false; count];
    }
}

impl Placed {
    /// Keeps the heights layout noted this frame.
    fn note(&mut self, measured: &[Option<Pixels>], parts: &[Part], whole: bool) {
        let count = measured.len();
        if whole {
            self.heights = vec![px(0.); count];
            self.exact = vec![false; count];
        }
        for (ix, now) in measured.iter().enumerate() {
            if let Some(now) = now {
                self.heights[ix] = *now;
                self.exact[ix] = true;
            } else if matches!(parts[ix], Part::Laid { .. }) {
                // a block that did not note its height keeps its guess
                // rather than being measured each frame.
                self.exact[ix] = true;
            }
        }
    }
}

/// Lays out and prepaints `child` alone at `b`, a block in view that
/// layout stood in for.
fn lay_alone(
    child: AnyElement,
    b: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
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
    block
}

/// Measures blocks out of view whose heights are guesses, nearest the
/// view first, until `budget` of guessed height; keeps their old ranges so
/// correction can follow the reader's position if input arrives before layout.
#[allow(clippy::too_many_arguments)]
fn measure_far(
    far: &[(Pixels, usize, Range<Pixels>)],
    mut budget: Pixels,
    blocks: &mut Blocks,
    placed: &mut Placed,
    heights: &Rc<RefCell<Vec<Option<Pixels>>>>,
    width: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> Vec<(Range<Pixels>, Pixels)> {
    let mut changes = Vec::new();
    for (.., ix, range) in far {
        let ix = *ix;
        if budget <= px(0.) {
            break;
        }
        if placed.exact[ix] {
            continue;
        }
        let was = placed.heights[ix];
        budget -= was;
        let child = blocks.take(ix);
        let mut block = Measure {
            child,
            ix,
            width,
            heights: heights.clone(),
        }
        .into_any_element();
        block.layout_as_root(
            size(AvailableSpace::Definite(width), AvailableSpace::MinContent),
            window,
            cx,
        );
        // texts that place themselves as they are laid out, such as code
        // and table cells, were not drawn: keep them out of hit tests.
        blocks.unplace(ix);
        let now = heights.borrow()[ix].unwrap_or(was);
        placed.heights[ix] = now;
        placed.exact[ix] = true;
        if now != was {
            changes.push((range.clone(), now - was));
        }
    }
    changes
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
    /// Laid out whole, with no heights known before.
    whole: bool,
    /// Whether this frame may measure blocks out of view: not while the
    /// width moves, as when the reader drags a window's edge.
    measure: bool,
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

/// A block laid out alone, as wide as the column, only to note its
/// height as its slot in the column would.
struct Measure {
    child: AnyElement,
    ix: usize,
    width: Pixels,
    heights: Rc<RefCell<Vec<Option<Pixels>>>>,
}

impl IntoElement for Measure {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Measure {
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
        let child = self.child.request_layout(window, cx);
        let slot = slot(child, self.ix, &self.heights, window, cx);
        let mut style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            ..Style::default()
        };
        style.size.width = Length::Definite(self.width.into());
        (window.request_layout(style, [slot], cx), ())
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
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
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
        let count = self.blocks.len();
        let view = window.viewport_size().height;
        let (keep, lean, key) = (self.keep, self.lean, self.key);
        let estimate = self.estimate.as_deref();
        let plan = window.with_element_state(id, |placed: Option<Placed>, _| {
            let mut placed = placed.unwrap_or_default();
            let moving = placed.container_width != self.container_width;
            placed.container_width = self.container_width;
            let same = key.is_some()
                && placed.key == key
                && placed.scale.to_bits() == scale.to_bits()
                && placed.heights.len() == count;
            let plan = match (same, key, estimate) {
                (true, _, _) => Some((
                    placed.near(keep, lean, view),
                    placed.heights.clone(),
                    !moving,
                )),
                (false, Some(key), Some(estimate)) => {
                    placed.guess(key, estimate, count);
                    placed.key = Some(key);
                    placed.scale = scale;
                    Some((placed.near(keep, lean, view), placed.heights.clone(), false))
                }
                _ => None,
            };
            (plan, placed)
        });
        let whole = plan.is_none();
        let (near, known, measure) = plan.unwrap_or_else(|| (vec![true; count], Vec::new(), false));
        let heights = Rc::new(RefCell::new(vec![None; count]));
        let parts = window.with_text_style(Some(text_style()), |window| {
            (0..count)
                .map(|ix| {
                    if near[ix] {
                        let child = self.blocks.get(ix).request_layout(window, cx);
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
                measure,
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
        // blocks out of view not laid out, by their distance from it.
        let mut far = Vec::new();
        window.with_text_style(Some(text_style()), |window| {
            for (ix, part) in layout.parts.iter().enumerate() {
                match part {
                    Part::Laid { slot } => {
                        let b = window.layout_bounds(*slot);
                        self.blocks.get(ix).prepaint(window, cx);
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
                            let child = self.blocks.take(ix);
                            alone.push(lay_alone(child, b, window, cx));
                        } else {
                            self.blocks.unplace(ix);
                            let distance = (mask.top() - b.bottom()).max(b.top() - mask.bottom());
                            far.push((
                                distance,
                                ix,
                                (b.top() - mask.top())..(b.bottom() - mask.top()),
                            ));
                        }
                    }
                }
            }
        });
        let seen = (mask.top().max(bounds.top()) - bounds.top())
            ..(mask.bottom().min(bounds.bottom()) - bounds.top());
        let key = self.key;
        let scale = window.scale_factor();
        let (whole, measure) = (layout.whole, layout.measure);
        // a second prepaint must not mix another transition into pending geometry.
        let measure = measure
            && self
                .shift
                .as_ref()
                .is_none_or(|shift| shift.pending.borrow().is_none());
        let estimated = self.estimate.is_some();
        let heights = layout.heights.clone();
        let width = bounds.size.width;
        let blocks = &mut self.blocks;
        let (kept, unsure, changes) =
            window.with_element_state(id, |placed: Option<Placed>, window| {
                let mut placed = placed.unwrap_or_default();
                placed.note(&heights.borrow(), &layout.parts, whole);
                // a block that did not note its height leaves the column to be
                // laid out whole again.
                let noted = !whole || heights.borrow().iter().all(Option::is_some);
                let mut changes = Vec::new();
                if measure && !missed {
                    far.sort_by(|a, b| f32::from(a.0).total_cmp(&f32::from(b.0)));
                    let budget = mask.size.height * MEASURE;
                    window.with_text_style(Some(text_style()), |window| {
                        changes = measure_far(
                            &far,
                            budget,
                            blocks,
                            &mut placed,
                            &heights,
                            width,
                            window,
                            cx,
                        );
                    });
                }
                placed.key = key.filter(|_| noted);
                placed.scale = scale;
                placed.seen = Some((seen.clone(), mask.size.height));
                let unsure = estimated && placed.key.is_some() && placed.exact.contains(&false);
                ((placed.key.is_some(), unsure, changes), placed)
            });
        let reflowed = !changes.is_empty();
        if reflowed && let Some(shift) = &self.shift {
            shift.ask(changes);
        }
        if missed || (whole && kept) || unsure || reflowed {
            // the next frame lays out only the blocks near the view, and
            // frames that reuse it then carry no more than those; or it
            // measures more of the blocks out of view.
            // once: the view that holds the column draws again.
            let view = window.current_view();
            window.on_next_frame(move |_, cx| cx.notify(view));
            #[cfg(any(test, feature = "perf", feature = "test-support"))]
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
                if let Some(child) = self.blocks.built[ix].as_mut() {
                    child.paint(window, cx);
                }
            }
            for block in alone {
                block.paint(window, cx);
            }
        });
    }
}

#[cfg(any(test, feature = "perf", feature = "test-support"))]
thread_local! {
    static ASKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a column asked for another frame since the last call, for
/// perf cases, whose hidden windows draw only when told.
#[cfg(any(test, feature = "perf", feature = "test-support"))]
pub fn asked() -> bool {
    ASKED.replace(false)
}

/// Wraps a list, and notes its width for the rows it draws while it
/// lays them out.
pub struct Probe {
    pub child: AnyElement,
    pub width: Rc<Cell<Option<Pixels>>>,
    /// The list, and the move its columns asked of it, made before it
    /// lays out its rows.
    pub shift: Option<(ListState, Pending)>,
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
        if let Some((list, pending)) = &self.shift
            && let Some(shift) = pending.borrow_mut().take()
        {
            let top = list.logical_scroll_top();
            if top.item_ix == shift.row {
                list.scroll_to(ListOffset {
                    item_ix: shift.row,
                    offset_in_item: (top.offset_in_item + shift.correction(top.offset_in_item))
                        .max(px(0.)),
                });
            }
        }
        let navigation = self
            .shift
            .as_ref()
            .map(|(list, _)| list.autoscroll_generation());
        self.width.set(Some(bounds.size.width));
        self.child.prepaint(window, cx);
        self.width.set(None);
        if let Some((list, pending)) = &self.shift {
            let top = list.logical_scroll_top();
            let mut pending = pending.borrow_mut();
            if let Some(shift) = pending.as_mut() {
                if shift.row == top.item_ix && navigation == Some(list.autoscroll_generation()) {
                    // ranges are viewport-relative, so recording the laid-out offset
                    // avoids assuming that the column and row have the same origin.
                    shift.origin = top.offset_in_item;
                } else {
                    // explicit navigation during prepaint supersedes this correction;
                    // normal tail clamping still needs its measured-height compensation.
                    *pending = None;
                }
            }
        }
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
                shift: None,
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
                shift: None,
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

    /// A list of one long answer that follows its tail, its column
    /// guessing every height wrong at first, or laid out whole.
    struct Guessed {
        list: ListState,
        width: Rc<Cell<Option<Pixels>>>,
        guess: bool,
        capped: bool,
        built: Rc<Cell<usize>>,
        pending: super::Pending,
        texts: Rc<RefCell<Vec<Option<gpui::Bounds<Pixels>>>>>,
    }

    impl Render for Guessed {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let (width, guessed, texts) = (self.width.clone(), self.guess, self.texts.clone());
            let pending = self.pending.clone();
            let (capped, built) = (self.capped, self.built.clone());
            let list = gpui::list(self.list.clone(), move |ix, _, _| {
                built.set(0);
                *texts.borrow_mut() = vec![None; 80];
                let key = width
                    .get()
                    .map(|w| (1, if capped { w.min(px(720.)) } else { w }));
                let mut column =
                    Column::new("blocks".into(), key, None, None).container_width(width.get());
                if guessed {
                    let shift = super::Shift {
                        row: ix,
                        pending: pending.clone(),
                    };
                    column = column.guessed(
                        |_, _| px(40.),
                        if capped {
                            super::Lean::Head
                        } else {
                            super::Lean::Tail
                        },
                        Some(shift),
                    );
                }
                let factory: super::Build = Rc::new({
                    let texts = texts.clone();
                    let built = built.clone();
                    move |b| {
                        built.set(built.get() + 1);
                        let text = StyledText::new("word ".repeat(1 + b * 7 % 40));
                        let texts = texts.clone();
                        gpui::div()
                            .text_size(px(13.5))
                            .child(text)
                            .on_children_prepainted(move |bounds, _, _| {
                                texts.borrow_mut()[b] = bounds.first().copied();
                            })
                            .into_any_element()
                    }
                });
                for b in 0..80 {
                    if capped {
                        column.later(&factory, 0..0);
                    } else {
                        column.block(factory(b), 0..0);
                    }
                }
                if capped {
                    gpui::div().w(px(720.)).child(column).into_any_element()
                } else {
                    column.into_any_element()
                }
            })
            .size_full();
            let shift = guessed.then(|| (self.list.clone(), self.pending.clone()));
            gpui::div().size_full().child(Probe {
                child: list.into_any_element(),
                width: self.width.clone(),
                shift,
            })
        }
    }

    fn guessed_window(
        cx: &mut gpui::TestAppContext,
        guessed: bool,
    ) -> (ListState, Texts, gpui::AnyWindowHandle) {
        let texts = Rc::new(RefCell::new(Vec::new()));
        // the answer arrives once the window has its size.
        let list = ListState::new(0, ListAlignment::Top, px(200.));
        let view = Guessed {
            list: list.clone(),
            width: Rc::default(),
            guess: guessed,
            capped: false,
            built: Rc::default(),
            pending: Rc::default(),
            texts: texts.clone(),
        };
        let window = gpui::AnyWindowHandle::from(cx.add_window(|_, _| view));
        cx.simulate_window_resize(window, gpui::size(px(500.), px(400.)));
        draw(cx, window);
        list.reset(1);
        (list, texts, window)
    }

    fn draw(cx: &mut gpui::TestAppContext, window: gpui::AnyWindowHandle) {
        window
            .update(cx, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear();
            })
            .unwrap();
    }

    /// The blocks in view, top to bottom, by their bounds.
    fn in_view(list: &ListState, texts: &Texts) -> Vec<(usize, gpui::Bounds<Pixels>)> {
        let view = list.viewport_bounds();
        texts
            .borrow()
            .iter()
            .enumerate()
            .filter_map(|(b, at)| {
                let at = (*at)?;
                (at.bottom() > view.top() && at.top() < view.bottom()).then_some((b, at))
            })
            .collect()
    }

    /// The same blocks as `expected`, each within a device pixel of its
    /// place: before every height above is measured, rounding may put a
    /// block a device pixel off.
    fn near(
        shown: &[(usize, gpui::Bounds<Pixels>)],
        expected: &[(usize, gpui::Bounds<Pixels>)],
        at: &str,
    ) {
        let blocks =
            |v: &[(usize, gpui::Bounds<Pixels>)]| v.iter().map(|b| b.0).collect::<Vec<_>>();
        assert_eq!(blocks(shown), blocks(expected), "blocks in view at {at}");
        for ((b, s), (_, e)) in shown.iter().zip(expected) {
            let off = (s.top() - e.top())
                .abs()
                .max((s.bottom() - e.bottom()).abs());
            assert!(off <= px(0.5), "block {b} at {at}: {s:?} against {e:?}");
        }
    }

    /// Where each block's text was drawn this frame.
    type Texts = Rc<RefCell<Vec<Option<gpui::Bounds<Pixels>>>>>;

    struct ChangingHeights {
        list: ListState,
        width: Rc<Cell<Option<Pixels>>>,
        pending: super::Pending,
        changed: usize,
        navigate: Rc<Cell<bool>>,
    }

    impl Render for ChangingHeights {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let (width, pending, changed) =
                (self.width.clone(), self.pending.clone(), self.changed);
            let navigate = self.navigate.clone();
            let list = gpui::list(self.list.clone(), move |row, _, _| {
                let key = width.get().map(|w| (1, w));
                let mut column = Column::new("changing".into(), key, None, None).guessed(
                    |_, _| px(40.),
                    super::Lean::Tail,
                    Some(super::Shift {
                        row,
                        pending: pending.clone(),
                    }),
                );
                for ix in 0..20 {
                    column.block(
                        gpui::div()
                            .h(px(if ix == changed { 200. } else { 40. }))
                            .into_any_element(),
                        0..0,
                    );
                }
                let (pending, navigate) = (pending.clone(), navigate.clone());
                gpui::div()
                    .relative()
                    .pt(px(17.))
                    .child(column)
                    .child(
                        gpui::canvas(
                            move |_, window, _| {
                                if pending.borrow().is_some() && navigate.replace(false) {
                                    let mut wanted = window.content_mask().bounds;
                                    wanted.origin.y += px(50.);
                                    window.request_autoscroll(wanted);
                                }
                            },
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .into_any_element()
            })
            .size_full();
            gpui::div().size_full().child(Probe {
                child: list.into_any_element(),
                width: self.width.clone(),
                shift: Some((self.list.clone(), self.pending.clone())),
            })
        }
    }

    fn assert_measured_scroll(
        cx: &mut gpui::TestAppContext,
        changed: usize,
        start: f32,
        target: f32,
        expected: f32,
    ) {
        let list = ListState::new(0, ListAlignment::Top, px(0.));
        let pending: super::Pending = Rc::default();
        let window = gpui::AnyWindowHandle::from(cx.add_window(|_, _| ChangingHeights {
            list: list.clone(),
            width: Rc::default(),
            pending: pending.clone(),
            changed,
            navigate: Rc::default(),
        }));
        cx.simulate_window_resize(window, gpui::size(px(500.), px(100.)));
        list.reset(1);
        list.scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: px(start),
        });
        for _ in 0..12 {
            draw(cx, window);
            if pending.borrow().is_some() {
                break;
            }
        }
        assert!(
            pending.borrow().is_some(),
            "offscreen growth queues a correction"
        );
        // input arrives after measurement, before the frame applying its correction.
        list.scroll_by(px(target - start));
        draw(cx, window);
        assert_eq!(list.logical_scroll_top().offset_in_item, px(expected));
    }

    #[gpui::test]
    fn pending_height_growth_does_not_pull_a_reader_back_across_a_block(
        cx: &mut gpui::TestAppContext,
    ) {
        assert_measured_scroll(cx, 0, 200., 0., 0.);
    }

    #[gpui::test]
    fn pending_height_growth_preserves_a_reader_still_below_the_block(
        cx: &mut gpui::TestAppContext,
    ) {
        assert_measured_scroll(cx, 0, 200., 180., 340.);
    }

    #[gpui::test]
    fn pending_height_growth_accounts_for_a_block_the_reader_passed_downward(
        cx: &mut gpui::TestAppContext,
    ) {
        assert_measured_scroll(cx, 10, 200., 650., 810.);
    }

    #[gpui::test]
    fn pending_height_growth_survives_input_from_the_padded_row_head(
        cx: &mut gpui::TestAppContext,
    ) {
        assert_measured_scroll(cx, 10, 0., 650., 810.);
    }

    #[gpui::test]
    fn pending_height_growth_yields_to_same_frame_navigation(cx: &mut gpui::TestAppContext) {
        let list = ListState::new(0, ListAlignment::Top, px(0.));
        let navigate = Rc::new(Cell::new(true));
        let window = gpui::AnyWindowHandle::from(cx.add_window(|_, _| ChangingHeights {
            list: list.clone(),
            width: Rc::default(),
            pending: Rc::default(),
            changed: 0,
            navigate: navigate.clone(),
        }));
        cx.simulate_window_resize(window, gpui::size(px(500.), px(100.)));
        list.reset(1);
        list.scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: px(200.),
        });
        for _ in 0..12 {
            draw(cx, window);
            if !navigate.get() {
                break;
            }
        }
        assert!(!navigate.get(), "a measured frame requested navigation");
        let at = list.logical_scroll_top();
        assert_eq!(at.offset_in_item, px(250.));
        for _ in 0..3 {
            draw(cx, window);
            assert_eq!(list.logical_scroll_top().offset_in_item, at.offset_in_item);
        }
    }

    #[test]
    fn pending_height_changes_map_original_coordinates_independently() {
        let shift = super::PendingShift {
            row: 0,
            origin: px(200.),
            // measurement order need not be document order; growth cancels overall.
            changes: vec![(px(50.)..px(90.), px(-20.)), (px(-60.)..px(-40.), px(20.))],
        };
        for (at, expected) in [
            (100., 0.),
            (140., 0.),
            (160., 20.),
            (200., 20.),
            (250., 20.),
            (290., 0.),
        ] {
            assert_eq!(shift.correction(px(at)), px(expected), "at {at}");
        }
        let shift = super::PendingShift {
            row: 0,
            origin: px(0.),
            changes: vec![(px(0.)..px(20.), px(100.)), (px(75.)..px(95.), px(50.))],
        };
        assert_eq!(shift.correction(px(50.)), px(100.));
    }

    #[test]
    fn pending_height_changes_keep_local_distance_inside_changed_blocks() {
        for (by, at, expected) in [
            (100., 20., 0.),
            (100., 40., 0.),
            (100., 60., 100.),
            (-30., 20., 0.),
            (-30., 25., 0.),
            (-30., 55., -25.),
            (-30., 60., -30.),
        ] {
            let shift = super::PendingShift {
                row: 0,
                origin: px(0.),
                changes: vec![(px(20.)..px(60.), px(by))],
            };
            assert_eq!(
                shift.correction(px(at)),
                px(expected),
                "change {by} at {at}"
            );
        }
    }

    /// A long answer that lands at the tail of a list shows its end at
    /// once, laid out as the whole column lays it out, and keeps it in
    /// place over the frames that measure the blocks above it.
    #[gpui::test]
    fn an_answer_that_lands_keeps_its_end_in_place(cx: &mut gpui::TestAppContext) {
        let (whole_list, whole_texts, whole) = guessed_window(cx, false);
        whole_list.scroll_to(gpui::ListOffset {
            item_ix: 1,
            offset_in_item: px(0.),
        });
        draw(cx, whole);
        draw(cx, whole);
        let expected = in_view(&whole_list, &whole_texts);
        assert!(expected.len() > 3, "blocks in view: {expected:?}");

        let (list, texts, guessed) = guessed_window(cx, true);
        list.scroll_to(gpui::ListOffset {
            item_ix: 1,
            offset_in_item: px(0.),
        });
        super::asked();
        draw(cx, guessed);
        near(&in_view(&list, &texts), &expected, "the first frame");
        let drawn = texts.borrow().iter().flatten().count();
        assert!(
            drawn < 20,
            "the first frame draws only the end: {drawn} blocks"
        );
        let mut frames = 0;
        while super::asked() {
            draw(cx, guessed);
            near(
                &in_view(&list, &texts),
                &expected,
                &format!("frame {frames}"),
            );
            frames += 1;
            assert!(frames < 50, "the column settles");
        }
        assert!(frames > 1, "measured over frames: {frames}");
        // scrolled to the top, the blocks sit where the whole column puts
        // them: every height was measured.
        list.scroll_to(gpui::ListOffset::default());
        whole_list.scroll_to(gpui::ListOffset::default());
        for window in [guessed, whole] {
            draw(cx, window);
            draw(cx, window);
        }
        assert_eq!(in_view(&list, &texts), in_view(&whole_list, &whole_texts));
    }

    /// While the width moves, blocks in view are laid out at the new
    /// width as the whole column lays them out, and nothing out of view
    /// is measured; once it rests, the rest is.
    #[gpui::test]
    fn resizing_lays_out_the_blocks_in_view_exactly(cx: &mut gpui::TestAppContext) {
        let (whole_list, whole_texts, whole) = guessed_window(cx, false);
        let (list, texts, guessed) = guessed_window(cx, true);
        draw(cx, whole);
        draw(cx, guessed);
        while super::asked() {
            draw(cx, guessed);
        }
        for step in 1..8u8 {
            let width = px(500. - 20. * f32::from(step));
            for window in [whole, guessed] {
                cx.simulate_window_resize(window, gpui::size(width, px(400.)));
                draw(cx, window);
            }
            let sizes = |list: &ListState, texts: &Texts| {
                in_view(list, texts)
                    .into_iter()
                    .map(|(b, at)| (b, at.size))
                    .collect::<Vec<_>>()
            };
            let shown = sizes(&list, &texts);
            assert!(!shown.is_empty(), "blocks in view at step {step}");
            let exact = whole_texts.borrow();
            for (b, size) in shown {
                let whole = exact[b].expect("the whole column draws every block");
                assert_eq!(size, whole.size, "block {b} at step {step}");
            }
            drop(exact);
            let _ = sizes(&whole_list, &whole_texts);
        }
        let mut frames = 0;
        while super::asked() {
            draw(cx, guessed);
            frames += 1;
            assert!(frames < 50, "the column settles");
        }
        assert!(frames > 0, "measured once it rests");
    }

    /// A capped width reuses heights during a drag but leaves unknown
    /// offscreen blocks alone until the raw container width rests.
    #[gpui::test]
    fn capped_resize_defers_far_blocks_until_container_rests(cx: &mut gpui::TestAppContext) {
        let list = ListState::new(0, ListAlignment::Top, px(200.));
        let texts: Texts = Rc::default();
        let built = Rc::new(Cell::new(0));
        let window = gpui::AnyWindowHandle::from(cx.add_window(|_, _| Guessed {
            list: list.clone(),
            width: Rc::default(),
            guess: true,
            capped: true,
            built: built.clone(),
            pending: Rc::default(),
            texts: texts.clone(),
        }));
        cx.simulate_window_resize(window, gpui::size(px(900.), px(400.)));
        draw(cx, window);
        list.reset(1);
        draw(cx, window);
        let first = built.get();
        let expected = in_view(&list, &texts);
        assert_ne!(expected, [] as [(usize, gpui::Bounds<Pixels>); 0]);
        for width in [880., 860., 840.] {
            // resizing draws one frame; another draw would test a stable width.
            cx.simulate_window_resize(window, gpui::size(px(width), px(400.)));
            assert!(
                built.get() <= first,
                "drag built {} blocks, initial near blocks {first}",
                built.get()
            );
            near(&in_view(&list, &texts), &expected, "capped drag");
        }
        draw(cx, window);
        assert!(built.get() > first, "stable width resumes far measurement");
        for _ in 0..10 {
            draw(cx, window);
            near(&in_view(&list, &texts), &expected, "settling");
        }
    }

    /// A long answer of real blocks, whose code and table cells place
    /// their texts as they are laid out.
    struct Selectable {
        list: ListState,
        width: Rc<Cell<Option<Pixels>>>,
        pending: super::Pending,
        blocks: Vec<crate::markdown::Block>,
    }

    impl Render for Selectable {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let (width, blocks, pending) = (
                self.width.clone(),
                self.blocks.clone(),
                self.pending.clone(),
            );
            let list =
                gpui::list(self.list.clone(), move |ix, _, _| {
                    let (width, blocks, pending) = (width.clone(), blocks.clone(), pending.clone());
                    crate::selection::scope_as("answer".into(), move |selection| {
                        let key = width.get().map(|w| (1, w));
                        let shift = super::Shift { row: ix, pending };
                        let mut column =
                            Column::new("blocks".into(), key, Some(selection.clone()), None)
                                .guessed(|_, _| px(40.), super::Lean::Tail, Some(shift));
                        let diagrams =
                            crate::markdown::Diagrams::default().selectable(selection.clone());
                        for block in &blocks {
                            let from = selection.len();
                            let child = crate::markdown::render_block(block, &diagrams);
                            column.block(child, from..selection.len());
                        }
                        column.into_any_element()
                    })
                    .into_any_element()
                })
                .size_full();
            gpui::div().size_full().child(Probe {
                child: list.into_any_element(),
                width: self.width.clone(),
                shift: Some((self.list.clone(), self.pending.clone())),
            })
        }
    }

    /// A press over an answer while its column measures blocks out of
    /// view finds only texts laid out in view.
    #[gpui::test]
    fn a_press_while_measuring_hits_only_texts_in_view(cx: &mut gpui::TestAppContext) {
        let mut source = String::new();
        for p in 0..40 {
            source.push_str("| a | b |\n|---|---|\n| `x` | y |\n\n");
            source.push_str(&"word `code` ".repeat(10 + p % 20));
            source.push_str("\n\n");
        }
        let list = ListState::new(0, ListAlignment::Top, px(200.));
        let view = Selectable {
            list: list.clone(),
            width: Rc::default(),
            pending: Rc::default(),
            blocks: crate::markdown::parse(&source),
        };
        let (_, cx) = cx.add_window_view(|_, _| view);
        cx.simulate_resize(gpui::size(px(500.), px(400.)));
        list.reset(1);
        list.scroll_to(gpui::ListOffset {
            item_ix: 1,
            offset_in_item: px(0.),
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
        };
        draw(cx);
        // this frame measures blocks above the view.
        draw(cx);
        let at = gpui::point(px(100.), px(300.));
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, gpui::Modifiers::default());
    }
}
