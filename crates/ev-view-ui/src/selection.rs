//! Focused, read-only selection within one answer or output panel.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, ClipboardItem, DispatchPhase, Element, ElementId, FocusHandle,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    SharedString, StyledText, TextAlign, TextLayout, Window, fill, point, px, size,
};
use unicode_segmentation::GraphemeCursor;
#[cfg(test)]
use unicode_segmentation::UnicodeSegmentation;

use crate::theme;

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    leaf: usize,
    byte: usize,
}

struct State {
    focus: FocusHandle,
    anchor: Position,
    end: Position,
    dragging: bool,
    dragged: bool,
    down: Point<Pixels>,
    source: Vec<SharedString>,
}

/// How a text joins the one before it in a copy: blocks with a blank
/// line, list items and table rows with a line break, table cells with a
/// tab. A list item's marker leads its text when the copy starts at or
/// before it. It also says how the text aligns, which hit testing needs
/// and which reading the window's text style for every text would cost.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
#[must_use]
pub struct Join {
    sep: Sep,
    item: Option<Item>,
    align: TextAlign,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
enum Sep {
    #[default]
    Block,
    Line,
    Cell,
}

/// A list item's marker: its number in an ordered list, at a depth.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Item {
    number: Option<u64>,
    depth: usize,
}

impl Join {
    pub const BLOCK: Join = Join {
        sep: Sep::Block,
        item: None,
        align: TextAlign::Left,
    };
    pub const LINE: Join = Join {
        sep: Sep::Line,
        item: None,
        align: TextAlign::Left,
    };
    pub const CELL: Join = Join {
        sep: Sep::Cell,
        item: None,
        align: TextAlign::Left,
    };

    /// This join for a text drawn with `align`.
    pub fn aligned(self, align: TextAlign) -> Self {
        Join { align, ..self }
    }

    /// The first text of a list item, numbered or bulleted, nested
    /// `depth` lists deep; the first item of a top list starts a block.
    pub fn item(number: Option<u64>, first: bool, depth: usize) -> Self {
        Join {
            sep: if first && depth == 0 {
                Sep::Block
            } else {
                Sep::Line
            },
            item: Some(Item { number, depth }),
            align: TextAlign::Left,
        }
    }

    fn push_sep(self, copy: &mut String) {
        copy.push_str(match self.sep {
            Sep::Block => "\n\n",
            Sep::Line => "\n",
            Sep::Cell => "\t",
        });
    }

    fn push_marker(self, copy: &mut String) {
        use std::fmt::Write as _;
        let Some(item) = self.item else {
            return;
        };
        for _ in 0..item.depth {
            copy.push_str("  ");
        }
        match item.number {
            Some(n) => _ = write!(copy, "{n}. "),
            None => copy.push_str("- "),
        }
    }
}

struct LeafLayout {
    text: SharedString,
    join: Join,
    /// The text's layout; a text that builds its element at layout, as
    /// code text does, holds its place in reading order until then.
    layout: TextLayout,
    placed: bool,
    row_offsets: Vec<Pixels>,
}

impl LeafLayout {
    /// Finds where each row of aligned text starts, once its layout is
    /// done; left-aligned text needs none.
    fn align(&mut self) {
        let align = self.join.align;
        if align == TextAlign::Left || !self.row_offsets.is_empty() {
            return;
        }
        let mut offset = 0;
        for logical in self.text.split_inclusive('\n') {
            let Some(line) = self.layout.line_layout_for_index(offset) else {
                break;
            };
            let mut left = px(0.);
            for right in line
                .wrap_boundaries
                .iter()
                .map(|boundary| {
                    line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix]
                        .position
                        .x
                })
                .chain([line.unwrapped_layout.width])
            {
                let extra = self.layout.bounds().size.width - (right - left);
                self.row_offsets.push(if align == gpui::TextAlign::Center {
                    extra / 2.
                } else {
                    extra
                });
                left = right;
            }
            offset += logical.len();
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // rows are nonnegative pixel offsets
    fn row_offset(&self, y: Pixels) -> Pixels {
        if self.row_offsets.is_empty() {
            return px(0.);
        }
        let row = (f32::from(y - self.layout.bounds().top()) / f32::from(self.layout.line_height()))
            .max(0.) as usize;
        self.row_offsets[row.min(self.row_offsets.len() - 1)]
    }

    fn visible_bytes(&self, mask: Bounds<Pixels>) -> Range<usize> {
        let bounds = self.layout.bounds();
        if !bounds.intersects(&mask) {
            return 0..0;
        }
        // include complete edge rows, including aligned and partially clipped glyphs.
        let start = self
            .layout
            .index_for_position(point(bounds.left(), mask.top().max(bounds.top())))
            .unwrap_or_else(|index| index);
        let end = self
            .layout
            .index_for_position(point(bounds.right(), mask.bottom().min(bounds.bottom())))
            .unwrap_or_else(|index| index);
        start..end.saturating_add(1).min(self.text.len())
    }

    fn search_rectangles(&mut self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        self.align();
        let mut rects = Vec::new();
        let Some(content) = self.text.get(range.clone()) else {
            return rects;
        };
        // unlike copy selection, a search hit is bounded to 4 KiB. Start at the
        // hit rather than walking an arbitrarily large paragraph's prefix.
        for (offset, ch) in content.char_indices() {
            let byte = range.start + offset;
            let Some(from) = self.layout.position_for_index(byte) else {
                continue;
            };
            let Some(to) = self.layout.position_for_index(byte + ch.len_utf8()) else {
                continue;
            };
            append_rectangle(&mut rects, &self.layout, from, to, ch == '\n');
        }
        for rect in &mut rects {
            rect.origin.x += self.row_offset(rect.top());
            rect.size.width = rect
                .size
                .width
                .min((self.layout.bounds().right() - rect.left()).max(px(0.)));
        }
        rects
    }

    fn rectangles(&mut self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        self.align();
        let mut rects = rectangles(&self.layout, &self.text, range);
        if !self.row_offsets.is_empty() {
            for rect in &mut rects {
                rect.origin.x += self.row_offset(rect.top());
                // newline highlights end at the text box, not beyond its aligned edge.
                rect.size.width = rect
                    .size
                    .width
                    .min((self.layout.bounds().right() - rect.left()).max(px(0.)));
            }
        }
        rects
    }
}

/// Explicit decoration for one document, sorted by logical leaf then byte.
#[derive(Clone)]
pub struct Search {
    pub ranges: Rc<[(usize, Range<usize>)]>,
    pub active: Option<(usize, Range<usize>)>,
    pub reveal: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
}

impl Search {
    fn leaf(&self, index: usize) -> &[(usize, Range<usize>)] {
        let from = self.ranges.partition_point(|(leaf, _)| *leaf < index);
        let to = self.ranges.partition_point(|(leaf, _)| *leaf <= index);
        &self.ranges[from..to]
    }

    fn visible(&self, index: usize, bytes: Range<usize>) -> &[(usize, Range<usize>)] {
        let ranges = self.leaf(index);
        // literal search hits are sorted and non-overlapping within a leaf.
        let from = ranges.partition_point(|(_, range)| range.end <= bytes.start);
        let to = ranges.partition_point(|(_, range)| range.start < bytes.end);
        &ranges[from..to.max(from)]
    }

    fn contains(&self, index: usize) -> bool {
        !self.leaf(index).is_empty() || self.active.as_ref().is_some_and(|(leaf, _)| *leaf == index)
    }
}

/// frame-local fold geometry shared by a clipped parent and its lazy descendants.
pub type ClipBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

struct Frame {
    clip: Option<Bounds<Pixels>>,
    pointer_clip: Option<Bounds<Pixels>>,
    /// The scope's id.
    id: ElementId,
    /// Whether this scope paints highlights: only its texts then get an
    /// element of their own, under which they paint.
    lit: bool,
    /// The view that drew this scope, which a change of its selection
    /// draws again: its texts are drawn there or in views within it.
    view: Option<gpui::EntityId>,
    state: Option<Rc<RefCell<State>>>,
    texts: Vec<LeafLayout>,
    backing: Option<Texts>,
    sparse: std::collections::BTreeMap<usize, LeafLayout>,
    /// How the next text built joins the copy, when not as a block.
    next: Option<Join>,
    /// While a block built after the others fills the texts reserved
    /// for it: where the next text goes, and where its texts end.
    refill: Option<Range<usize>>,
}

impl Frame {
    fn layout(&self, index: usize) -> Option<&LeafLayout> {
        if self.backing.is_some() {
            self.sparse.get(&index)
        } else {
            self.texts.get(index)
        }
    }

    fn layout_mut(&mut self, index: usize) -> Option<&mut LeafLayout> {
        if self.backing.is_some() {
            self.sparse.get_mut(&index)
        } else {
            self.texts.get_mut(index)
        }
    }

    fn logical(&self, index: usize) -> (&SharedString, Join) {
        if let Some(backing) = &self.backing {
            (&backing[index].0, backing[index].1)
        } else {
            (&self.texts[index].text, self.texts[index].join)
        }
    }

    fn len(&self) -> usize {
        self.backing
            .as_ref()
            .map_or(self.texts.len(), |texts| texts.len())
    }
}

thread_local! {
    /// The scopes whose selections presses began last, latest first. A
    /// window focuses one selection at a time, so every other scope
    /// draws its texts as they are and only records them for hit tests
    /// and copies.
    static LIT: RefCell<Vec<ElementId>> = const { RefCell::new(Vec::new()) };
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// The texts each scope held when last drawn, and how they join.
    static DRAWN: RefCell<std::collections::HashMap<ElementId, Texts>> = RefCell::default();
}

/// The texts the scope `id` held when last drawn, for tests.
#[cfg(any(test, feature = "test-support"))]
pub fn drawn(id: &ElementId) -> Option<Texts> {
    DRAWN.with(|drawn| drawn.borrow().get(id).cloned())
}

/// How many scopes stay lit: one per window that holds a selection.
const LIT_SCOPES: usize = 8;

fn lit(id: &ElementId) -> bool {
    LIT.with(|lit| lit.borrow().contains(id))
}

/// Lights the scope `id` from the next frame on.
fn light(id: &ElementId) {
    LIT.with(|lit| {
        let mut lit = lit.borrow_mut();
        lit.retain(|other| other != id);
        lit.insert(0, id.clone());
        lit.truncate(LIT_SCOPES);
    });
}

thread_local! {
    /// The layout of every text reserved but not placed yet. No element
    /// lays it out, so they can share one, and reserving the texts of
    /// blocks left unbuilt allocates nothing per frame.
    static UNPLACED: TextLayout = TextLayout::default();
}

fn unplaced() -> TextLayout {
    UNPLACED.with(TextLayout::clone)
}

/// Texts of a selection, each with how it joins the copy.
pub type Texts = Rc<[(SharedString, Join)]>;

/// A text's place among a selection's texts.
pub struct Slot(usize);

/// The ordered text layouts belonging to a single selection boundary.
#[derive(Clone)]
pub struct Selection(Rc<RefCell<Frame>>, Option<Rc<Search>>);

impl Selection {
    /// a laid-out text position for pointer-driven tests, without changing focus.
    #[cfg(any(test, feature = "test-support"))]
    pub fn position_for_test(&self, leaf: usize, byte: usize) -> Option<Point<Pixels>> {
        let frame = self.0.borrow();
        let layout = &frame.layout(leaf)?.layout;
        Some(layout.position_for_index(byte)? + point(px(0.), layout.line_height() * 0.5))
    }

    /// Number of frame-local layouts, for virtualization tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn layout_count_for_test(&self) -> usize {
        let frame = self.0.borrow();
        if frame.backing.is_some() {
            frame.sparse.len()
        } else {
            frame.texts.len()
        }
    }

    /// whether this scope's own selection handle owns keyboard focus.
    pub fn is_focused(&self, window: &Window) -> bool {
        self.0
            .borrow()
            .state
            .as_ref()
            .is_some_and(|state| state.borrow().focus.is_focused(window))
    }

    pub fn searching(&self) -> bool {
        self.1.is_some()
    }

    pub fn text(
        &self,
        text: StyledText,
        content: impl Into<SharedString>,
        join: Join,
    ) -> AnyElement {
        let layout = text.layout().clone();
        self.styled(content.into(), text.into_any_element(), layout, join)
    }

    pub fn styled(
        &self,
        text: SharedString,
        child: AnyElement,
        layout: TextLayout,
        join: Join,
    ) -> AnyElement {
        let slot = self.reserve(text, join);
        self.place(slot, child, layout)
    }

    /// Holds the place of a text, in reading order, whose element is
    /// built later.
    pub fn reserve(&self, text: SharedString, join: Join) -> Slot {
        let mut frame = self.0.borrow_mut();
        let leaf = LeafLayout {
            text,
            join,
            layout: unplaced(),
            placed: false,
            row_offsets: Vec::new(),
        };
        if let Some(refill) = &mut frame.refill
            && refill.start < refill.end
        {
            let at = refill.start;
            refill.start += 1;
            if frame.backing.is_some() {
                frame.sparse.insert(at, leaf);
            } else {
                frame.texts[at] = leaf;
            }
            return Slot(at);
        }
        frame.texts.push(leaf);
        Slot(frame.texts.len() - 1)
    }

    /// Uses a full immutable text index with frame-local sparse layouts.
    pub fn reserve_shared(&self, texts: Texts) {
        let mut frame = self.0.borrow_mut();
        assert!(frame.texts.is_empty() && frame.backing.is_none());
        frame.backing = Some(texts);
    }

    /// Holds the places of `texts`, in reading order, for a block that
    /// is built later, if at all.
    pub fn reserve_all(&self, texts: &[(SharedString, Join)]) {
        let mut frame = self.0.borrow_mut();
        frame
            .texts
            .extend(texts.iter().map(|(text, join)| LeafLayout {
                text: text.clone(),
                join: *join,
                layout: unplaced(),
                placed: false,
                row_offsets: Vec::new(),
            }));
    }

    /// The texts at `range` and how each joins the copy: what building a
    /// block reserved, for `reserve_all` to hold again.
    pub fn texts(&self, range: Range<usize>) -> Texts {
        let frame = self.0.borrow();
        if let Some(backing) = &frame.backing {
            return backing[range].into();
        }
        frame.texts[range]
            .iter()
            .map(|leaf| (leaf.text.clone(), leaf.join))
            .collect()
    }

    /// The next reserved leaf during a bounded refill, if one remains.
    pub fn next_refill_index(&self) -> Option<usize> {
        let frame = self.0.borrow();
        frame
            .refill
            .as_ref()
            .filter(|r| r.start < r.end)
            .map(|r| r.start)
    }

    /// Whether a join waits for the next text built.
    pub fn joining(&self) -> bool {
        self.0.borrow().next.is_some()
    }

    /// Runs `build`, which builds a block whose texts `range` holds
    /// already, after the scope's other texts: its texts take those
    /// places instead of following the others.
    pub fn refill<R>(&self, range: Range<usize>, build: impl FnOnce() -> R) -> R {
        let next = {
            let mut frame = self.0.borrow_mut();
            frame.refill = Some(range);
            frame.next.take()
        };
        let out = build();
        let mut frame = self.0.borrow_mut();
        frame.refill = None;
        frame.next = next;
        out
    }

    /// The element of the text at `slot`, laid out as `layout`.
    pub fn place(&self, Slot(index): Slot, child: AnyElement, layout: TextLayout) -> AnyElement {
        let mut frame = self.0.borrow_mut();
        let text = frame.layout_mut(index).expect("reserved layout");
        text.layout = layout;
        text.placed = true;
        if !frame.lit && !self.1.as_ref().is_some_and(|search| search.contains(index)) {
            return child;
        }
        drop(frame);
        Leaf {
            selection: self.clone(),
            child,
            index,
        }
        .into_any_element()
    }

    /// How many texts it holds so far.
    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }

    /// Whether it holds no texts.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Takes the texts at `range` out of hit tests: they were built but
    /// not laid out, as blocks out of view are not.
    pub fn unplace(&self, range: Range<usize>) {
        let mut frame = self.0.borrow_mut();
        if frame.backing.is_some() {
            for (_, text) in frame.sparse.range_mut(range) {
                text.placed = false;
            }
        } else {
            for text in &mut frame.texts[range] {
                text.placed = false;
            }
        }
    }

    /// Makes the next text built join the copy with `join`.
    pub fn join_next(&self, join: Join) {
        self.0.borrow_mut().next = Some(join);
    }

    /// How the text being built joins the copy; take it while building,
    /// in reading order, not at layout.
    pub fn join(&self) -> Join {
        self.0.borrow_mut().next.take().unwrap_or_default()
    }

    pub fn dragged(&self) -> bool {
        self.0
            .borrow()
            .state
            .as_ref()
            .is_some_and(|state| state.borrow().dragged)
    }

    fn range(&self, leaf: usize) -> Range<usize> {
        let frame = self.0.borrow();
        let Some(state) = &frame.state else {
            return 0..0;
        };
        let state = state.borrow();
        let (start, end) = ordered(state.anchor, state.end);
        if leaf < start.leaf || leaf > end.leaf {
            return 0..0;
        }
        let (text, _) = frame.logical(leaf);
        let len = text.len();
        let from = if leaf == start.leaf {
            start.byte.min(len)
        } else {
            0
        };
        let to = if leaf == end.leaf {
            end.byte.min(len)
        } else {
            len
        };
        if let Some(clip) = frame.clip {
            let Some(layout) = frame.layout(leaf) else {
                return 0..0;
            };
            let visible = layout.visible_bytes(clip);
            return from.max(boundary(text, visible.start))..to.min(boundary(text, visible.end));
        }
        from..to
    }

    fn copied(&self) -> String {
        let count = self.0.borrow().len();
        let mut copy = String::new();
        let mut first = true;
        for leaf in 0..count {
            let range = self.range(leaf);
            if range.is_empty() {
                continue;
            }
            let frame = self.0.borrow();
            let (text, join) = frame.logical(leaf);
            let Some(part) = text.get(range.clone()) else {
                continue;
            };
            if !first {
                join.push_sep(&mut copy);
            }
            if range.start == 0 {
                join.push_marker(&mut copy);
            }
            copy.push_str(part);
            first = false;
        }
        copy
    }

    fn position(&self, at: Point<Pixels>) -> Option<Position> {
        let mut frame = self.0.borrow_mut();
        let clip = frame.pointer_clip;
        if clip.is_some_and(|clip| clip.size.height <= px(0.) || clip.size.width <= px(0.)) {
            return None;
        }
        let at = clip.map_or(at, |clip| {
            point(
                at.x.clamp(clip.left(), clip.right()),
                at.y.clamp(clip.top(), clip.bottom() - px(0.5)),
            )
        });
        let candidate = if frame.backing.is_some() {
            frame
                .sparse
                .iter()
                .filter(|(_, text)| {
                    text.placed && clip.is_none_or(|clip| text.layout.bounds().intersects(&clip))
                })
                .min_by(|(_, a), (_, b)| {
                    distance(a.layout.bounds(), at).total_cmp(&distance(b.layout.bounds(), at))
                })
                .map(|(&index, _)| index)
        } else {
            frame
                .texts
                .iter()
                .enumerate()
                .filter(|(_, text)| {
                    text.placed && clip.is_none_or(|clip| text.layout.bounds().intersects(&clip))
                })
                .min_by(|(_, a), (_, b)| {
                    distance(a.layout.bounds(), at).total_cmp(&distance(b.layout.bounds(), at))
                })
                .map(|(index, _)| index)
        }?;
        let leaf = candidate;
        let text = frame.layout_mut(leaf).unwrap();
        text.align();
        let byte = text
            .layout
            .index_for_position(at - point(text.row_offset(at.y), px(0.)))
            .unwrap_or_else(|index| index);
        let byte = boundary(&text.text, byte);
        Some(Position { leaf, byte })
    }
}

fn ordered(a: Position, b: Position) -> (Position, Position) {
    if a <= b { (a, b) } else { (b, a) }
}

fn boundary(text: &str, byte: usize) -> usize {
    if byte >= text.len() {
        return text.len();
    }
    let mut at = byte;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    if cursor.is_boundary(text, 0).unwrap_or(false) {
        at
    } else {
        cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0)
    }
}

fn distance(bounds: Bounds<Pixels>, at: Point<Pixels>) -> f32 {
    let dx = (bounds.left() - at.x)
        .max(at.x - bounds.right())
        .max(px(0.));
    let dy = (bounds.top() - at.y)
        .max(at.y - bounds.bottom())
        .max(px(0.));
    f32::from(dx) * f32::from(dx) + f32::from(dy) * f32::from(dy)
}

impl Selection {
    fn listen(&self, hitbox: &Hitbox, window: &mut Window) {
        let selection = self.clone();
        let hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && hitbox.is_hovered(window)
                && selection.contains(event.position)
            {
                selection.begin(event.position, window, cx);
                // an ancestor that tracks focus, such as the session view,
                // would otherwise take focus back on this same press.
                window.prevent_default();
            }
        });
        let selection = self.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                if event.pressed_button == Some(MouseButton::Left) {
                    selection.extend(event.position, cx);
                } else {
                    selection
                        .0
                        .borrow()
                        .state
                        .as_ref()
                        .unwrap()
                        .borrow_mut()
                        .dragging = false;
                }
            }
        });
        let selection = self.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                selection.extend(event.position, cx);
                let frame = selection.0.borrow();
                // references must see release to clear their pending click state.
                frame.state.as_ref().unwrap().borrow_mut().dragging = false;
            }
        });
        let selection = self.clone();
        window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                selection.key(event, window, cx);
            }
        });
    }

    fn validate(&self) {
        let frame = self.0.borrow();
        let mut state = frame.state.as_ref().unwrap().borrow_mut();
        if !state.source.is_empty()
            && !(0..frame.len())
                .map(|index| frame.logical(index).0)
                .eq(state.source.iter())
        {
            let count = frame.len();
            let low = state.anchor.min(state.end).leaf;
            let high = state.anchor.max(state.end).leaf;
            let unchanged = frame.backing.is_some()
                && state.source.len() == count
                && high < count
                && (low..=high).all(|index| state.source[index] == *frame.logical(index).0);
            if unchanged {
                // preview slots stay stable when images change; only selected text must match.
                state.source = (0..count)
                    .map(|index| frame.logical(index).0.clone())
                    .collect();
            } else {
                state.anchor = Position::default();
                state.end = Position::default();
                state.source.clear();
            }
            state.dragging = false;
        }
    }

    fn contains(&self, at: Point<Pixels>) -> bool {
        let frame = self.0.borrow();
        let contains = |text: &LeafLayout| text.placed && text.layout.bounds().contains(&at);
        if frame.backing.is_some() {
            frame.sparse.values().any(contains)
        } else {
            frame.texts.iter().any(contains)
        }
    }

    /// Draws again the view that drew this scope: its texts read the
    /// selection as they paint, and lighting it changes what they build.
    fn redraw(&self, cx: &mut App) {
        if let Some(view) = self.0.borrow().view {
            cx.notify(view);
        }
    }

    fn begin(&self, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let Some(position) = self.position(at) else {
            return;
        };
        let frame = self.0.borrow();
        if !frame.lit {
            // the next frame, which this press draws, gives this scope's
            // texts the elements that paint highlights.
            light(&frame.id);
        }
        let mut state = frame.state.as_ref().unwrap().borrow_mut();
        window.focus(&state.focus);
        state.anchor = position;
        state.end = position;
        state.down = at;
        state.source = (0..frame.len())
            .map(|index| frame.logical(index).0.clone())
            .collect();
        state.dragged = false;
        state.dragging = true;
        drop(state);
        drop(frame);
        self.redraw(cx);
    }

    fn extend(&self, at: Point<Pixels>, cx: &mut App) {
        let frame = self.0.borrow();
        let mut state = frame.state.as_ref().unwrap().borrow_mut();
        if !state.dragging {
            return;
        }
        state.dragged |= (at.x - state.down.x).abs() + (at.y - state.down.y).abs() > px(3.);
        drop(state);
        drop(frame);
        let Some(position) = self.position(at) else {
            return;
        };
        let frame = self.0.borrow();
        let mut state = frame.state.as_ref().unwrap().borrow_mut();
        if state.end != position {
            state.end = position;
            drop(state);
            drop(frame);
            self.redraw(cx);
        }
    }

    fn key(&self, event: &KeyDownEvent, window: &mut Window, cx: &mut App) {
        let frame = self.0.borrow();
        let mut state = frame.state.as_ref().unwrap().borrow_mut();
        if !state.focus.is_focused(window) {
            return;
        }
        let key = &event.keystroke;
        if key.key == "escape" {
            state.end = state.anchor;
            state.dragging = false;
            drop(state);
            drop(frame);
            self.redraw(cx);
            cx.stop_propagation();
        } else if key.key == "c" && (key.modifiers.platform || key.modifiers.control) {
            drop(state);
            drop(frame);
            let text = self.copied();
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                window.prevent_default();
                cx.stop_propagation();
            }
        }
    }
}

// walk each logical line's glyphs once, rather than searching the whole text
// layout twice per character. GPUI assigns a wrap boundary to the preceding row.
fn rectangles(layout: &TextLayout, text: &str, range: Range<usize>) -> Vec<Bounds<Pixels>> {
    let mut rectangles = Vec::new();
    if range.is_empty() || text.get(range.clone()).is_none() {
        return rectangles;
    }
    let mut offset = 0;
    let mut origin = layout.bounds().origin;
    for logical in text.split_inclusive('\n') {
        if offset >= range.end {
            break;
        }
        let Some(line) = layout.line_layout_for_index(offset) else {
            break;
        };
        if offset + logical.len() > range.start {
            append_line_rectangles(
                &mut rectangles,
                layout,
                &line,
                logical,
                origin,
                range.start.saturating_sub(offset)..range.end - offset,
            );
        }
        offset += logical.len();
        origin.y += line.size(layout.line_height()).height;
    }
    rectangles
}

fn append_line_rectangles(
    rectangles: &mut Vec<Bounds<Pixels>>,
    layout: &TextLayout,
    line: &gpui::WrappedLineLayout,
    logical: &str,
    origin: Point<Pixels>,
    range: Range<usize>,
) {
    let content = logical.strip_suffix('\n').unwrap_or(logical);
    let mut positions = line_positions(line, content, origin, layout.line_height());
    let mut from = positions.next().unwrap();
    for to in positions {
        if from.0 >= range.end {
            break;
        }
        if from.0 >= range.start {
            append_rectangle(rectangles, layout, from.1, to.1, false);
        }
        from = to;
    }
    if logical.ends_with('\n') && range.contains(&content.len()) {
        append_rectangle(rectangles, layout, from.1, from.1, true);
    }
}

fn line_positions<'a>(
    line: &'a gpui::WrappedLineLayout,
    text: &'a str,
    origin: Point<Pixels>,
    height: Pixels,
) -> impl Iterator<Item = (usize, Point<Pixels>)> + 'a {
    let mut glyphs = line.runs().iter().flat_map(|run| &run.glyphs).peekable();
    let mut wraps = line
        .wrap_boundaries
        .iter()
        .map(move |boundary| &line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix])
        .peekable();
    let mut row = origin;
    let mut left = px(0.);
    text.char_indices()
        .map(|(byte, _)| byte)
        .chain([text.len()])
        .map(move |byte| {
            while wraps.peek().is_some_and(|glyph| glyph.index < byte) {
                left = wraps.next().unwrap().position.x;
                row.y += height;
            }
            while glyphs.peek().is_some_and(|glyph| glyph.index < byte) {
                glyphs.next();
            }
            let x = glyphs
                .peek()
                .map_or(line.unwrapped_layout.width, |glyph| glyph.position.x);
            (byte, point(row.x + x - left, row.y))
        })
}

fn append_rectangle(
    rectangles: &mut Vec<Bounds<Pixels>>,
    layout: &TextLayout,
    from: Point<Pixels>,
    to: Point<Pixels>,
    newline: bool,
) {
    let (left, right, top) = if newline {
        (from.x, layout.bounds().right().max(from.x + px(4.)), from.y)
    } else if to.y > from.y {
        (layout.bounds().left(), to.x, to.y)
    } else {
        (from.x, to.x, from.y)
    };
    if let Some(last) = rectangles.last_mut().filter(|last| last.top() == top) {
        last.size.width = right.max(last.right()) - last.left();
    } else {
        rectangles.push(Bounds::new(
            point(left, top),
            size((right - left).max(px(0.)), layout.line_height()),
        ));
    }
}

pub struct Scope {
    id: ElementId,
    selection: Selection,
    child: AnyElement,
    clip_height: Option<Pixels>,
    clip_bounds: Option<ClipBounds>,
}

impl Scope {
    /// Restrict selection to an intentionally folded document, not a scroll viewport.
    #[must_use]
    pub fn clip_height(mut self, height: Option<Pixels>) -> Self {
        self.clip_height = height;
        self
    }

    /// use an ancestor's logical fold, published before descendant prepaint.
    /// this takes precedence over a local height; None leaves selection unrestricted.
    #[must_use]
    pub fn clip_bounds(mut self, bounds: ClipBounds) -> Self {
        self.clip_bounds = Some(bounds);
        self
    }
}

/// A selection over the texts `build` draws, its state kept under `id`;
/// an id unique among the scope's siblings, such as an item's key,
/// keeps the state of rows in a list apart without a wrapping element.
pub fn scope_as(id: ElementId, build: impl FnOnce(Selection) -> AnyElement) -> Scope {
    scope_as_search(id, None, build)
}

/// Builds a selection with document-local search decoration. No query is global.
pub fn scope_as_search(
    id: ElementId,
    search: Option<Search>,
    build: impl FnOnce(Selection) -> AnyElement,
) -> Scope {
    let selection = Selection(
        Rc::new(RefCell::new(Frame {
            clip: None,
            pointer_clip: None,
            lit: lit(&id),
            id: id.clone(),
            view: None,
            state: None,
            texts: Vec::new(),
            backing: None,
            sparse: std::collections::BTreeMap::new(),
            next: None,
            refill: None,
        })),
        search.map(Rc::new),
    );
    let child = build(selection.clone());
    Scope {
        id,
        selection,
        child,
        clip_height: None,
        clip_bounds: None,
    }
}

pub fn scope(build: impl FnOnce(Selection) -> AnyElement) -> Scope {
    scope_as("text-selection".into(), build)
}

pub fn plain(text: impl Into<SharedString>) -> AnyElement {
    let text = text.into();
    scope(|selection| selection.text(StyledText::new(text.clone()), text, Join::BLOCK))
        .into_any_element()
}

impl IntoElement for Scope {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Scope {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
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
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let clip = self.clip_bounds.as_ref().map_or_else(
            || {
                self.clip_height.map(|height| {
                    let mut clip = bounds;
                    clip.size.height = height.min(bounds.size.height);
                    clip
                })
            },
            |shared| shared.get(),
        );
        {
            let mut frame = self.selection.0.borrow_mut();
            frame.view = Some(window.current_view());
            frame.clip = clip;
            // scrolling restricts new pointer endpoints, never previously selected bytes.
            frame.pointer_clip = clip.map(|clip| clip.intersect(&window.content_mask().bounds));
        }
        let state = window.with_element_state(
            id.expect("selection scope has an id"),
            |state: Option<Rc<RefCell<State>>>, _| {
                let state = state.unwrap_or_else(|| {
                    Rc::new(RefCell::new(State {
                        focus: cx.focus_handle(),
                        anchor: Position::default(),
                        end: Position::default(),
                        dragging: false,
                        dragged: false,
                        down: Point::default(),
                        source: Vec::new(),
                    }))
                });
                (state.clone(), state)
            },
        );
        let focus = state.borrow().focus.clone();
        window.set_focus_handle(&focus, cx);
        if !self.selection.0.borrow().lit && focus.is_focused(window) {
            // focus came back without a press, as when a window that
            // held this selection is active again: draw its highlights.
            light(&self.id);
            // a notify during the draw asks for no frame; this view's next
            // frame builds the texts that paint highlights.
            crate::perf::next_frame(window, window.current_view());
        }
        self.selection.0.borrow_mut().state = Some(state);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        self.selection.validate();
        #[cfg(any(test, feature = "test-support"))]
        DRAWN.with(|drawn| {
            let texts = self.selection.texts(0..self.selection.len());
            drawn.borrow_mut().insert(self.id.clone(), texts);
        });
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.set_cursor_style(gpui::CursorStyle::IBeam, hitbox);
        self.selection.listen(hitbox, window);
        self.child.paint(window, cx);
    }
}

/// A text of a lit scope, which paints its highlights under it.
struct Leaf {
    selection: Selection,
    child: AnyElement,
    index: usize,
}

// matches may begin inside a combining sequence, but paint whole graphemes.
fn display_range(text: &str, range: Range<usize>) -> Range<usize> {
    if range.is_empty() || range.start >= text.len() {
        return 0..0;
    }
    let mut start_byte = range.start;
    while !text.is_char_boundary(start_byte) {
        start_byte -= 1;
    }
    let mut start = unicode_segmentation::GraphemeCursor::new(start_byte, text.len(), true);
    let from = if start.is_boundary(text, 0).unwrap_or(false) {
        start_byte
    } else {
        start.prev_boundary(text, 0).ok().flatten().unwrap_or(0)
    };
    let mut end = range.end.min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    let mut finish = unicode_segmentation::GraphemeCursor::new(end, text.len(), true);
    let to = if finish.is_boundary(text, 0).unwrap_or(false) {
        end
    } else {
        finish
            .next_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(text.len())
    };
    from..to
}

impl Leaf {
    fn paint_search(&self, window: &mut Window) {
        let mut frame = self.selection.0.borrow_mut();
        let Some(search) = &self.selection.1 else {
            return;
        };
        let text = frame.layout_mut(self.index).expect("placed layout");
        let mask = window.content_mask().bounds;
        let visible = text.visible_bytes(mask);
        for (_, range) in search.visible(self.index, visible) {
            let range = display_range(&text.text, range.clone());
            for bounds in text.search_rectangles(range) {
                if !bounds.intersects(&mask) {
                    continue;
                }
                window.paint_quad(fill(
                    bounds,
                    gpui::Hsla::from(theme::accent()).opacity(0.18),
                ));
            }
        }
        let Some((leaf, range)) = &search.active else {
            return;
        };
        if *leaf != self.index {
            return;
        }
        let range = display_range(&text.text, range.clone());
        let rects = text.search_rectangles(range);
        if let Some(reveal) = &search.reveal {
            // the first wrapped row is the reading target, not the enclosing paragraph.
            reveal.set(rects.first().copied());
        }
        for bounds in rects {
            if !bounds.intersects(&mask) {
                continue;
            }
            let mut quad = fill(bounds, gpui::Hsla::from(theme::accent()).opacity(0.34));
            quad.border_widths = px(1.).into();
            quad.border_color = gpui::Hsla::from(theme::accent()).opacity(0.85);
            window.paint_quad(quad);
        }
    }
}

impl IntoElement for Leaf {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Leaf {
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
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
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
        let focused = self
            .selection
            .0
            .borrow()
            .state
            .as_ref()
            .is_some_and(|state| state.borrow().focus.is_focused(window));
        self.paint_search(window);
        if focused {
            let range = self.selection.range(self.index);
            let rects = self
                .selection
                .0
                .borrow_mut()
                .layout_mut(self.index)
                .expect("placed layout")
                .rectangles(range);
            for bounds in rects {
                window.paint_quad(fill(bounds, theme::selected()));
            }
        }
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        Context, Entity, InteractiveElement, ParentElement, Render, Styled, TestAppContext,
        VisualTestContext, div,
    };

    struct Output {
        text: String,
        align: gpui::TextAlign,
        selection: Option<Selection>,
        focus: FocusHandle,
        search: Option<Search>,
    }
    impl Render for Output {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // the root tracks focus as the session view does, which takes
            // focus on any press that does not prevent it.
            div()
                .size_full()
                .track_focus(&self.focus)
                .child(scope_as_search(
                    "text-selection".into(),
                    self.search.clone(),
                    |selection| {
                        self.selection = Some(selection.clone());
                        div()
                            .flex()
                            .flex_col()
                            .w(px(100.))
                            .text_align(self.align)
                            .child(selection.text(
                                StyledText::new(self.text.clone()),
                                self.text.clone(),
                                Join::BLOCK.aligned(self.align),
                            ))
                            .child(selection.text(
                                StyledText::new("last paragraph"),
                                "last paragraph",
                                Join::BLOCK.aligned(self.align),
                            ))
                            .into_any_element()
                    },
                ))
        }
    }

    fn fixture(cx: &mut TestAppContext) -> (Entity<Output>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Output {
            text: "hello 世界\nsecond line".into(),
            align: gpui::TextAlign::Left,
            selection: None,
            search: None,
            focus: cx.focus_handle(),
        });
        cx.update(|window, cx| window.draw(cx).clear());
        (view, cx)
    }

    fn selection(view: &Entity<Output>, cx: &mut VisualTestContext) -> Selection {
        view.read_with(cx, |view, _| view.selection.clone().unwrap())
    }

    fn at(selection: &Selection, leaf: usize, byte: usize) -> Point<Pixels> {
        let frame = selection.0.borrow();
        let layout = &frame.texts[leaf].layout;
        layout.position_for_index(byte).unwrap() + point(px(0.), layout.line_height() * 0.5)
    }

    fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) {
        cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
    }

    fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    #[cfg(feature = "perf")]
    #[gpui::test]
    #[ignore = "manual headless performance comparison"]
    fn bench_workload_selection_rectangles(cx: &mut TestAppContext) {
        use crate::bench::{Timer, headless};
        use std::hint::black_box;
        for (name, text) in [
            ("small", "hello 世界".to_owned()),
            ("wrapped", "hello 世界 😀 ".repeat(1024)),
            ("lines", "hello 世界 😀\n".repeat(1024)),
        ] {
            let bytes = text.len();
            let (view, cx) = cx.add_window_view(|_, cx| Output {
                text,
                align: gpui::TextAlign::Left,
                selection: None,
                search: None,
                focus: cx.focus_handle(),
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let selection = selection(&view, cx);
            let mut frame = selection.0.borrow_mut();
            let leaf = &mut frame.texts[0];
            assert_eq!(leaf.text.len(), bytes);
            headless::measure(&format!("selection.rectangles.{name}"), bytes, || {
                let timer = Timer::start();
                for _ in 0..4 {
                    black_box(leaf.rectangles(black_box(0..bytes)));
                }
                (timer.stop(), 4)
            });
        }
    }

    #[gpui::test]
    fn dense_source_change_invalidates_unchanged_leaf_selection(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let selected = selection(&view, cx);
        drag(cx, at(&selected, 1, 0), at(&selected, 1, 4));
        view.update(cx, |view, cx| {
            view.text = "changed".into();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("cmd-c");
        assert_ne!(clipboard(cx).as_deref(), Some("last"));
    }

    #[test]
    fn preview_offscreen_tail_does_not_materialize_layouts() {
        for count in [10, 10_000] {
            let texts: Texts = (0..count).map(|_| ("text".into(), Join::BLOCK)).collect();
            let scope = scope_as("sparse-test".into(), |selection| {
                selection.reserve_shared(texts.clone());
                assert_eq!(selection.len(), count);
                assert_eq!(selection.texts(0..count), texts);
                selection.refill(0..2, || {
                    for _ in 0..2 {
                        let slot = selection.reserve("text".into(), Join::BLOCK);
                        selection.place(
                            slot,
                            gpui::div().into_any_element(),
                            TextLayout::default(),
                        );
                    }
                });
                assert_eq!(
                    selection.0.borrow().sparse.len(),
                    2,
                    "offscreen tail allocated layouts"
                );
                gpui::div().into_any_element()
            });
            drop(scope);
        }
    }

    #[test]
    fn search_visible_ranges_exclude_offscreen_hits_and_keep_crossing_hits() {
        let search = Search {
            ranges: Rc::new([(0, 0..3), (0, 5..9), (0, 12..16), (1, 0..3)]),
            active: Some((0, 0..3)),
            reveal: None,
        };
        assert_eq!(search.visible(0, 7..12), &[(0, 5..9)]);
        assert_eq!(search.visible(0, 3..5), &[]);
        assert_eq!(search.visible(0, 0..0), &[]);
        assert_eq!(search.active, Some((0, 0..3)));
    }

    #[test]
    fn search_display_ranges_expand_partial_graphemes() {
        assert_eq!(display_range("e\u{301}😀z", 1..3), 0..3);
        assert_eq!(display_range("e\u{301}😀z", 4..5), 3..7);
        assert_eq!(display_range("abc", 10..12), 0..0);
        assert_eq!(display_range("abc", 1..1), 0..0);
    }

    #[gpui::test]
    fn search_clips_large_leaf_but_reports_offscreen_active_geometry(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let reveal = Rc::new(Cell::new(None));
        view.update(cx, |view, cx| {
            view.text = "word ".repeat(2000);
            view.search = Some(Search {
                ranges: (0..2000).map(|at| (0, at * 5..at * 5 + 4)).collect(),
                active: Some((0, 9995..9999)),
                reveal: Some(reveal.clone()),
            });
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let selected = selection(&view, cx);
        let mask = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(40.)));
        let mut frame = selected.0.borrow_mut();
        let text = &mut frame.texts[0];
        let visible = text.visible_bytes(mask);
        let search = selected.1.as_ref().unwrap();
        let hits = search.visible(0, visible);
        assert_ne!(hits.len(), 0);
        assert!(hits.len() < 20, "only visible rows select hits");
        let expected = text.search_rectangles(9995..9999)[0];
        assert_eq!(reveal.get(), Some(expected));
        assert!(expected.top() > mask.bottom());
        assert_eq!(
            text.visible_bytes(Bounds::new(
                point(px(0.), px(-100.)),
                size(px(100.), px(10.)),
            )),
            0..0
        );
    }

    #[gpui::test]
    fn search_reveals_without_copy_focus_and_preserves_clipboard(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let reveal = Rc::new(Cell::new(None));
        view.update(cx, |view, cx| {
            view.text = "a long line that wraps twice e\u{301} 世界".into();
            view.search = Some(Search {
                ranges: Rc::new([(0, 0..30), (0, 31..33)]),
                active: Some((0, 31..33)),
                reveal: Some(reveal.clone()),
            });
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            reveal.get().is_some(),
            "active geometry does not need copy focus"
        );
        let selected = selection(&view, cx);
        let expected = {
            let mut frame = selected.0.borrow_mut();
            let text = &mut frame.texts[0];
            let range = display_range(&text.text, 31..33);
            text.rectangles(range)[0]
        };
        assert_eq!(reveal.get(), Some(expected));
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("sentinel".into()));
        drag(cx, at(&selected, 0, 0), at(&selected, 0, 1));
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("a".into()));
    }

    struct FoldedOutput {
        offset: f32,
        folded: bool,
        selection: Option<Selection>,
    }
    impl Render for FoldedOutput {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use std::fmt::Write as _;
            let text = (0..20).fold(String::new(), |mut text, i| {
                writeln!(text, "line {i:02}").unwrap();
                text
            });
            div().w(px(160.)).h(px(120.)).overflow_hidden().child(
                div().relative().top(px(-self.offset)).child(
                    scope_as("folded-copy".into(), |selection| {
                        self.selection = Some(selection.clone());
                        div()
                            .w(px(160.))
                            .text_size(px(12.))
                            .line_height(px(20.))
                            .child(selection.text(StyledText::new(text.clone()), text, Join::BLOCK))
                            .into_any_element()
                    })
                    .clip_height(self.folded.then(|| px(240.))),
                ),
            )
        }
    }

    #[gpui::test]
    fn folded_selection_copy_survives_viewport_scrolling(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| FoldedOutput {
            offset: 0.,
            folded: true,
            selection: None,
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let selected = view.read_with(cx, |v, _| v.selection.clone().unwrap());
        drag(cx, at(&selected, 0, 0), at(&selected, 0, 24));
        cx.simulate_keystrokes("cmd-c");
        let before = clipboard(cx).unwrap();
        assert!(before.starts_with("line 00"));
        view.update(cx, |v, cx| {
            v.offset = 40.;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            clipboard(cx),
            Some(before),
            "scrolling cannot edit the selection"
        );
    }

    #[gpui::test]
    fn folding_an_existing_selection_excludes_hidden_source(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| FoldedOutput {
            offset: 0.,
            folded: false,
            selection: None,
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let selected = view.read_with(cx, |v, _| v.selection.clone().unwrap());
        drag(cx, at(&selected, 0, 0), at(&selected, 0, 24));
        selected.0.borrow().state.as_ref().unwrap().borrow_mut().end =
            Position { leaf: 0, byte: 160 };
        assert!(selected.copied().contains("line 19"));
        view.update(cx, |v, cx| {
            v.folded = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let selected = view.read_with(cx, |v, _| v.selection.clone().unwrap());
        let copy = selected.copied();
        assert!(copy.starts_with("line 00"));
        assert!(
            copy.contains("line 10"),
            "offscreen but unfolded text stays selected"
        );
        assert!(!copy.contains("line 19"), "folded text is not copied");
    }

    #[gpui::test]
    fn explicit_fold_clip_limits_drag_and_copy_without_changing_source(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let selected = selection(&view, cx);
        let bounds = selected.0.borrow().texts[0].layout.bounds();
        let height = selected.0.borrow().texts[0].layout.line_height();
        selected.0.borrow_mut().clip =
            Some(Bounds::new(bounds.origin, size(bounds.size.width, height)));
        {
            let mut frame = selected.0.borrow_mut();
            frame.pointer_clip = frame.clip;
        }
        let bottom = selected.position(point(px(400.), px(400.))).unwrap();
        assert_eq!(
            bottom.leaf, 0,
            "drag cannot reach the hidden second paragraph"
        );
        let state = selected.0.borrow().state.clone().unwrap();
        state.borrow_mut().anchor = Position::default();
        state.borrow_mut().end = bottom;
        let copied = selected.copied();
        assert!(!copied.contains("last paragraph"));
        assert!(!copied.contains("second line"));
        assert_eq!(
            selected.texts(0..selected.len())[1].0.as_ref(),
            "last paragraph",
            "full source stays intact"
        );
        selected.0.borrow_mut().clip = None;
        selected.0.borrow_mut().pointer_clip = None;
        assert_eq!(
            selected.position(point(px(400.), px(400.))).unwrap().leaf,
            1,
            "normal scroll selection is unchanged"
        );
    }

    #[gpui::test]
    fn dragging_output_copies_display_text_across_leaves(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let selected = selection(&view, cx);
        drag(cx, at(&selected, 0, 0), point(px(400.), px(400.)));
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            clipboard(cx),
            Some("hello 世界\nsecond line\n\nlast paragraph".into())
        );
        // release outside the panel ends the drag even if the pointer returns.
        cx.simulate_mouse_move(at(&selected, 0, 0), None, gpui::Modifiers::default());
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            clipboard(cx),
            Some("hello 世界\nsecond line\n\nlast paragraph".into())
        );
    }

    #[gpui::test]
    fn reversed_drag_copies_only_the_selected_unicode_text(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let selected = selection(&view, cx);
        drag(cx, at(&selected, 0, 12), at(&selected, 0, 6));
        cx.simulate_keystrokes("ctrl-c");
        assert_eq!(clipboard(cx), Some("世界".into()));
        cx.simulate_keystrokes("escape");
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("sentinel".into()));
    }

    #[gpui::test]
    fn focus_query_is_false_before_scope_initialization(cx: &mut TestAppContext) {
        let (_, cx) = fixture(cx);
        let scope = scope_as("uninitialized".into(), |_| div().into_any_element());
        cx.update(|window, _| assert!(!scope.selection.is_focused(window)));
    }

    #[gpui::test]
    fn focus_query_tracks_exact_owner_not_selection_range(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let selected = selection(&view, cx);
        cx.update(|window, _| assert!(!selected.is_focused(window)));
        drag(cx, at(&selected, 0, 0), at(&selected, 0, 5));
        cx.update(|window, _| assert!(selected.is_focused(window)));
        cx.simulate_keystrokes("escape");
        assert_eq!(selected.copied(), "");
        cx.update(|window, _| assert!(selected.is_focused(window)));
        cx.update(|window, cx| window.focus(&view.read(cx).focus));
        cx.update(|window, _| assert!(!selected.is_focused(window)));
    }

    #[gpui::test]
    fn selection_does_not_capture_copy_from_another_focus(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let selected = selection(&view, cx);
        drag(cx, at(&selected, 0, 0), at(&selected, 0, 5));
        cx.update(|window, cx| window.focus(&cx.focus_handle()));
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("sentinel".into()));
    }

    #[gpui::test]
    fn highlights_cover_wrapped_text_and_blank_lines(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        view.update(cx, |view, cx| {
            view.text = "a long line that wraps twice\n\n😀 e\u{301}".into();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let selected = selection(&view, cx);
        let frame = selected.0.borrow();
        let text = &frame.texts[0];
        let rects = rectangles(&text.layout, &text.text, 0..text.text.len());
        assert!(
            rects.len() >= 5,
            "soft wraps and blank lines get highlights"
        );
        assert!(rects.iter().all(|rect| rect.size.width > px(0.)));
        assert!(rects.windows(2).all(|pair| pair[0].top() < pair[1].top()));
        let last = text.layout.position_for_index(text.text.len()).unwrap();
        assert_eq!(rects.last().unwrap().right(), last.x);
    }

    #[gpui::test]
    fn glyph_walk_matches_gpui_positions_for_unicode_and_wraps(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        view.update(cx, |view, cx| {
            view.text = "office 世界 😀 e\u{301} a long line that wraps\n\nnext\n".into();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let selected = selection(&view, cx);
        let frame = selected.0.borrow();
        let text = &frame.texts[0];
        let mut offset = 0;
        let mut origin = text.layout.bounds().origin;
        for logical in text.text.split_inclusive('\n') {
            let line = text.layout.line_layout_for_index(offset).unwrap();
            let content = logical.strip_suffix('\n').unwrap_or(logical);
            for (byte, position) in
                line_positions(&line, content, origin, text.layout.line_height())
            {
                assert_eq!(
                    Some(position),
                    text.layout.position_for_index(offset + byte)
                );
            }
            origin.y += line.size(text.layout.line_height()).height;
            offset += logical.len();
        }
    }

    #[gpui::test]
    fn large_expanded_output_highlight_timing(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        for lines in [100, 1000] {
            view.update(cx, |view, cx| {
                view.text = "expanded output: hello 世界 and more text\n".repeat(lines);
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let selected = selection(&view, cx);
            let frame = selected.0.borrow();
            let text = &frame.texts[0];
            let start = std::time::Instant::now();
            let rects = rectangles(&text.layout, &text.text, 0..text.text.len());
            eprintln!(
                "highlight {lines} lines, {} bytes: {:?}",
                text.text.len(),
                start.elapsed()
            );
            assert!(rects.len() >= lines);
        }
    }

    #[gpui::test]
    fn lost_release_cancels_drag_on_reentry(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let selected = selection(&view, cx);
        cx.simulate_mouse_down(
            at(&selected, 0, 0),
            MouseButton::Left,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_move(
            at(&selected, 0, 5),
            Some(MouseButton::Left),
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_move(at(&selected, 0, 12), None, gpui::Modifiers::default());
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("hello".into()));
        assert!(
            !selected
                .0
                .borrow()
                .state
                .as_ref()
                .unwrap()
                .borrow()
                .dragging
        );
    }

    fn aligned_wrap(cx: &mut TestAppContext, align: gpui::TextAlign) {
        let (view, cx) = fixture(cx);
        view.update(cx, |view, cx| {
            view.text = "abcdefghijxy".into();
            view.align = align;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let selected = selection(&view, cx);
        let (from, to, expected_left) = {
            let frame = selected.0.borrow();
            let text = &frame.texts[0];
            let line = text.layout.line_layout_for_index(0).unwrap();
            assert_eq!(line.wrap_boundaries.len(), 1);
            let boundary = &line.wrap_boundaries[0];
            let glyph = &line.runs()[boundary.run_ix].glyphs[boundary.glyph_ix];
            assert_eq!(glyph.index, 10);
            let width = line.unwrapped_layout.width - glyph.position.x;
            let extra = text.layout.bounds().size.width - width;
            let shift = if align == gpui::TextAlign::Center {
                extra / 2.
            } else {
                extra
            };
            let origin = text.layout.bounds().origin + point(shift, text.layout.line_height());
            let from = origin + point(px(0.), text.layout.line_height() * 0.5);
            let to = at(&selected, 0, text.text.len()) + point(shift, px(0.));
            (from, to, origin.x)
        };
        drag(cx, from, to);
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("xy".into()));
        let mut frame = selected.0.borrow_mut();
        let text = &mut frame.texts[0];
        let rects = text.rectangles(10..12);
        assert_eq!(rects[0].left(), expected_left);
        assert_eq!(rects.last().unwrap().right(), to.x);
    }

    #[gpui::test]
    fn aligned_newline_highlights_stop_at_text_box(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        for align in [gpui::TextAlign::Center, gpui::TextAlign::Right] {
            view.update(cx, |view, cx| {
                view.text = "abcdefghijxy\n\nz".into();
                view.align = align;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let selected = selection(&view, cx);
            let mut frame = selected.0.borrow_mut();
            let text = &mut frame.texts[0];
            let len = text.text.len();
            let rects = text.rectangles(0..len);
            assert_eq!(rects.len(), 4);
            assert_eq!(rects[1].right(), text.layout.bounds().right());
            assert_eq!(rects[2].right(), text.layout.bounds().right());
            assert!(
                rects
                    .iter()
                    .all(|rect| rect.right() <= text.layout.bounds().right())
            );
            let last = text.layout.line_layout_for_index(14).unwrap();
            let extra = text.layout.bounds().size.width - last.unwrapped_layout.width;
            let shift = if align == gpui::TextAlign::Center {
                extra / 2.
            } else {
                extra
            };
            assert_eq!(rects[3].left(), text.layout.bounds().left() + shift);
        }
    }

    #[gpui::test]
    fn centered_short_wrapped_row(cx: &mut TestAppContext) {
        aligned_wrap(cx, gpui::TextAlign::Center);
    }

    #[gpui::test]
    fn right_aligned_short_wrapped_row(cx: &mut TestAppContext) {
        aligned_wrap(cx, gpui::TextAlign::Right);
    }

    #[gpui::test]
    fn changed_output_clears_old_selection(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx);
        let selected = selection(&view, cx);
        drag(cx, at(&selected, 0, 0), at(&selected, 0, 5));
        view.update(cx, |view, cx| {
            view.text = "世".into();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("sentinel".into()));
    }

    struct Two {
        selections: Vec<Selection>,
        focus: FocusHandle,
    }

    impl Render for Two {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.selections.clear();
            div()
                .size_full()
                .track_focus(&self.focus)
                .children(["first", "second"].map(|name| {
                    scope_as(ElementId::Name(name.into()), |selection| {
                        self.selections.push(selection.clone());
                        selection.text(StyledText::new(name), name, Join::BLOCK)
                    })
                }))
        }
    }

    fn lit_scopes(view: &Entity<Two>, cx: &mut VisualTestContext) -> Vec<bool> {
        view.read_with(cx, |view, _| {
            view.selections.iter().map(|s| s.0.borrow().lit).collect()
        })
    }

    struct Held(Option<Selection>);

    impl Render for Held {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = "first second third";
            div()
                .size_full()
                .child(scope_as(ElementId::Name("held".into()), |selection| {
                    self.0 = Some(selection.clone());
                    selection.text(StyledText::new(text), text, Join::BLOCK)
                }))
        }
    }

    struct Beside(Rc<std::cell::Cell<usize>>);

    impl Render for Beside {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            div().size_full()
        }
    }

    struct Pair(Entity<Held>, Entity<Beside>);

    impl Render for Pair {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let cached = || gpui::StyleRefinement::default().w(px(400.)).h(px(50.));
            div()
                .flex()
                .size_full()
                .child(gpui::AnyView::from(self.0.clone()).cached(cached()))
                .child(gpui::AnyView::from(self.1.clone()).cached(cached()))
        }
    }

    /// Dragging a selection, and clearing it, draws again the view that
    /// holds it and reuses the cached view beside it.
    #[gpui::test]
    fn a_selection_drag_redraws_only_its_view(cx: &mut TestAppContext) {
        LIT.with(|lit| lit.borrow_mut().clear());
        let renders = Rc::new(std::cell::Cell::new(0));
        let (pair, cx) = cx.add_window_view(|_, cx| {
            use gpui::AppContext as _;
            Pair(cx.new(|_| Held(None)), cx.new(|_| Beside(renders.clone())))
        });
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear());
        draw(cx);
        let held = pair.read_with(cx, |pair, _| pair.0.clone());
        let selection = held.read_with(cx, |held, _| held.0.clone().unwrap());
        let points = [0, 3, 8, 12].map(|byte| at(&selection, 0, byte));
        let before = renders.get();
        cx.simulate_mouse_down(points[0], MouseButton::Left, gpui::Modifiers::default());
        draw(cx);
        for to in &points[1..] {
            cx.simulate_mouse_move(*to, Some(MouseButton::Left), gpui::Modifiers::default());
            draw(cx);
        }
        cx.simulate_mouse_up(points[3], MouseButton::Left, gpui::Modifiers::default());
        draw(cx);
        let lit = held.read_with(cx, |held, _| held.0.as_ref().unwrap().0.borrow().lit);
        assert!(lit, "the held scope paints its highlights");
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("first second".into()));
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!(renders.get(), before, "the view beside it is reused");
    }

    /// A cached view whose scope has focus but is no longer lit, as after
    /// other windows' selections pushed it out, lights it on its own next
    /// frame: lighting it in prepaint changes what its render builds.
    #[gpui::test]
    fn a_focused_scope_lights_again_in_its_next_frame(cx: &mut TestAppContext) {
        LIT.with(|lit| lit.borrow_mut().clear());
        let renders = Rc::new(std::cell::Cell::new(0));
        let (pair, cx) = cx.add_window_view(|_, cx| {
            use gpui::AppContext as _;
            Pair(cx.new(|_| Held(None)), cx.new(|_| Beside(renders.clone())))
        });
        let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear());
        draw(cx);
        let held = pair.read_with(cx, |pair, _| pair.0.clone());
        let selection = held.read_with(cx, |held, _| held.0.clone().unwrap());
        let (from, to) = (at(&selection, 0, 0), at(&selection, 0, 5));
        drag(cx, from, to);
        draw(cx);
        let lit = |cx: &mut VisualTestContext| {
            held.read_with(cx, |held, _| held.0.as_ref().unwrap().0.borrow().lit)
        };
        assert!(lit(cx));
        LIT.with(|lit| lit.borrow_mut().clear());
        // the window draws the notified view at once, unlit.
        held.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(!lit(cx), "drawn unlit, it lights for the next frame");
        cx.simulate_vsync();
        assert!(lit(cx), "the next frame draws its highlights");
    }

    /// Only the scope a press begins in gives its texts elements that
    /// paint highlights; a scope that gets focus back lights again.
    #[gpui::test]
    fn a_press_lights_only_its_scope(cx: &mut TestAppContext) {
        LIT.with(|lit| lit.borrow_mut().clear());
        let (view, cx) = cx.add_window_view(|_, cx| Two {
            selections: Vec::new(),
            focus: cx.focus_handle(),
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(lit_scopes(&view, cx), [false, false]);
        let first = view.read_with(cx, |view, _| view.selections[0].clone());
        drag(cx, at(&first, 0, 0), at(&first, 0, 3));
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(lit_scopes(&view, cx), [true, false]);
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(cx), Some("fir".into()));
        LIT.with(|lit| lit.borrow_mut().clear());
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        assert_eq!(lit_scopes(&view, cx), [false, false]);
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(lit_scopes(&view, cx), [true, false]);
    }

    struct References {
        opened: Rc<std::cell::Cell<usize>>,
        selection: Option<Selection>,
    }

    impl Render for References {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(scope(|selection| {
                self.selection = Some(selection.clone());
                let text = StyledText::new("first second");
                let layout = text.layout().clone();
                let selected = selection.clone();
                let opened = self.opened.clone();
                let child = gpui::InteractiveText::new("links", text).on_click(
                    vec![0..5, 6..12],
                    move |index, _, _| {
                        if !selected.dragged() {
                            opened.set(index + 1);
                        }
                    },
                );
                selection.styled(
                    "first second".into(),
                    child.into_any_element(),
                    layout,
                    Join::BLOCK,
                )
            }))
        }
    }

    #[gpui::test]
    fn dragging_a_reference_does_not_leave_other_references_pending(cx: &mut TestAppContext) {
        let opened = Rc::new(std::cell::Cell::new(0));
        let (view, cx) = cx.add_window_view(|_, _| References {
            opened: opened.clone(),
            selection: None,
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let selected = view.read_with(cx, |view, _| view.selection.clone().unwrap());
        drag(cx, at(&selected, 0, 0), at(&selected, 0, 4));
        assert_eq!(opened.get(), 0);
        let second = at(&selected, 0, 8);
        cx.simulate_mouse_down(second, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_up(second, MouseButton::Left, gpui::Modifiers::default());
        assert_eq!(
            opened.get(),
            2,
            "the first click on the other reference must open it"
        );
    }
}

#[cfg(all(test, feature = "perf"))]
mod workload_perf {
    use super::*;
    use crate::bench::{Timer, headless};
    use std::hint::black_box;

    #[test]
    #[ignore = "manual headless performance comparison"]
    fn bench_workload_selection_boundary() {
        for (name, text) in [
            ("small", "a😀e\u{301}".to_owned()),
            (
                "large",
                "a😀e\u{301}👩\u{200d}👩🇺🇸\u{600}a\r\n".repeat(8192),
            ),
        ] {
            headless::measure(&format!("selection.boundary.{name}"), text.len(), || {
                let timer = Timer::start();
                for _ in 0..32 {
                    black_box(boundary(black_box(&text), black_box(text.len() * 3 / 4)));
                }
                (timer.stop(), 32)
            });
        }
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn snapping_matches_complete_grapheme_boundaries() {
        for text in [
            "",
            "a😀e\u{301}",
            "🇺🇸🇫🇷🇩",
            "👩\u{200d}👩\u{200d}👧",
            "\u{600}a\u{301}b",
            "क्षि",
            "\r\n\r\r\n",
        ] {
            for byte in 0..=text.len() + 1 {
                let expected = if byte >= text.len() {
                    text.len()
                } else {
                    text.grapheme_indices(true)
                        .map(|(i, _)| i)
                        .take_while(|&i| i <= byte)
                        .last()
                        .unwrap_or(0)
                };
                assert_eq!(boundary(text, byte), expected, "{text:?}/{byte}");
            }
        }
    }
}
