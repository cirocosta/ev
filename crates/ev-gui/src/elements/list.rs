//! A list element that can be used to render a large number of differently sized elements
//! efficiently. Clients of this API need to ensure that elements outside of the scrolled
//! area do not change their height for this element to function correctly. If your elements
//! do change height, notify the list element via [`ListState::splice`] or [`ListState::reset`].
//! In order to minimize re-renders, this element's state is stored intrusively
//! on your own views, so that your code can coordinate directly with the list element's cached state.
//!
//! If all of your elements are the same height, see [`crate::UniformList`] for a simpler API

use crate::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, DispatchPhase, Edges, Element, EntityId,
    FocusHandle, FocusId, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, IntoElement,
    Overflow, PaintIndex, Pixels, Point, PrepaintStateIndex, ScrollDelta, ScrollWheelEvent, Size,
    Style, StyleRefinement, Styled, Window, point, px, size,
};
use collections::{FxHashMap, FxHashSet, VecDeque};
use refineable::Refineable as _;
use smallvec::SmallVec;
use std::{cell::RefCell, ops::Range, rc::Rc};
use sum_tree::{Bias, Dimensions, SumTree};

type RenderItemFn = dyn FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static;
type RowKeyFn = dyn Fn(usize, &mut App) -> Option<u64> + 'static;

/// Construct a new list element
pub fn list(
    state: ListState,
    render_item: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> List {
    List {
        state,
        render_item: Box::new(render_item),
        row_key: None,
        style: StyleRefinement::default(),
        sizing_behavior: ListSizingBehavior::default(),
    }
}

/// A list element
pub struct List {
    state: ListState,
    render_item: Box<RenderItemFn>,
    row_key: Option<Box<RowKeyFn>>,
    style: StyleRefinement,
    sizing_behavior: ListSizingBehavior,
}

impl List {
    /// Lets the list reuse a row it drew in the last frame instead of
    /// rendering it again: `key` names each row's content, and a row whose
    /// key, position, and width are unchanged, and that nothing it read has
    /// changed since, is drawn as it was. The key must change whenever what
    /// the row shows does; a row returns `None` to always render.
    pub fn row_keys(mut self, key: impl Fn(usize, &mut App) -> Option<u64> + 'static) -> Self {
        self.row_key = Some(Box::new(key));
        self
    }

    /// Set the sizing behavior for the list.
    pub fn with_sizing_behavior(mut self, behavior: ListSizingBehavior) -> Self {
        self.sizing_behavior = behavior;
        self
    }
}

/// The list state that views must hold on behalf of the list element.
#[derive(Clone)]
pub struct ListState(Rc<RefCell<StateInner>>);

impl std::fmt::Debug for ListState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ListState")
    }
}

struct StateInner {
    last_layout_bounds: Option<Bounds<Pixels>>,
    last_padding: Option<Edges<Pixels>>,
    items: SumTree<ListItem>,
    logical_scroll_top: Option<ListOffset>,
    alignment: ListAlignment,
    overdraw: Pixels,
    reset: bool,
    #[allow(clippy::type_complexity)]
    scroll_handler: Option<Box<dyn FnMut(&ListScrollEvent, &mut Window, &mut App)>>,
    scrollbar_drag_start_height: Option<Pixels>,
    measuring_behavior: ListMeasuringBehavior,
    /// Rows drawn in the last frame that a later frame may reuse, by index.
    retained: FxHashMap<usize, RetainedRow>,
}

/// A row the last frame drew, and what reusing it needs: where it was,
/// the ranges of that frame it drew into, and what it read.
struct RetainedRow {
    key: u64,
    origin: Point<Pixels>,
    list_bounds: Bounds<Pixels>,
    size: Size<Pixels>,
    prepaint: Range<PrepaintStateIndex>,
    paint: Range<PaintIndex>,
    chunk: Rc<crate::SceneChunk>,
    /// Where the row was when it painted `chunk`.
    chunk_origin: Point<Pixels>,
    /// Whether a frame may reuse the row somewhere else: it drew all
    /// inside the list, and nothing it drew holds where it is.
    movable: bool,
    accessed: FxHashSet<EntityId>,
    focus: SmallVec<[FocusId; 2]>,
}

impl RetainedRow {
    /// Whether the row can show at `origin` as drawn: where it was, or,
    /// when it may move, moved by whole device pixels, so its glyphs keep
    /// their tiles, to where it shows whole and the mouse is not.
    fn fits(&self, origin: Point<Pixels>, list: Bounds<Pixels>, window: &Window) -> bool {
        if self.list_bounds != list {
            return false;
        }
        if self.origin == origin {
            return true;
        }
        let scale = window.scale_factor();
        let delta = (origin - self.origin).scale(scale);
        let whole = delta.x.0.fract() == 0. && delta.y.0.fract() == 0.;
        let shown = Bounds::new(origin, self.size);
        self.movable && whole && inside(shown, list) && !shown.contains(&window.mouse_position())
    }
}

fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    inner.left() >= outer.left()
        && inner.right() <= outer.right()
        && inner.top() >= outer.top()
        && inner.bottom() <= outer.bottom()
}

/// A keyed row in this frame: retained from the last one, or drawn anew
/// and recorded so the next frame may retain it.
struct RowFrame {
    key: u64,
    reused: bool,
    volatile: bool,
    origin: Point<Pixels>,
    /// For a reused row, how far it moved since the last frame.
    delta: Point<Pixels>,
    chunk_origin: Point<Pixels>,
    movable: bool,
    accessed: FxHashSet<EntityId>,
    focus: SmallVec<[FocusId; 2]>,
    prepaint: Range<PrepaintStateIndex>,
    paint: Range<PaintIndex>,
    chunk: Option<Rc<crate::SceneChunk>>,
}

impl RowFrame {
    fn new(key: u64) -> Self {
        RowFrame {
            key,
            reused: false,
            volatile: false,
            origin: Point::default(),
            delta: Point::default(),
            chunk_origin: Point::default(),
            movable: false,
            accessed: FxHashSet::default(),
            focus: SmallVec::new(),
            prepaint: PrepaintStateIndex::default()..PrepaintStateIndex::default(),
            paint: PaintIndex::default()..PaintIndex::default(),
            chunk: None,
        }
    }
}

/// Whether the list is scrolling from top to bottom or bottom to top.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ListAlignment {
    /// The list is scrolling from top to bottom, like most lists.
    Top,
    /// The list is scrolling from bottom to top, like a chat log.
    Bottom,
}

/// A scroll event that has been converted to be in terms of the list's items.
pub struct ListScrollEvent {
    /// The range of items currently visible in the list, after applying the scroll event.
    pub visible_range: Range<usize>,

    /// The number of items that are currently visible in the list, after applying the scroll event.
    pub count: usize,

    /// Whether the list has been scrolled.
    pub is_scrolled: bool,
}

/// The sizing behavior to apply during layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ListSizingBehavior {
    /// The list should calculate its size based on the size of its items.
    Infer,
    /// The list should not calculate a fixed size.
    #[default]
    Auto,
}

/// The measuring behavior to apply during layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ListMeasuringBehavior {
    /// Measure all items in the list.
    /// Note: This can be expensive for the first frame in a large list.
    Measure(bool),
    /// Only measure visible items
    #[default]
    Visible,
}

impl ListMeasuringBehavior {
    fn reset(&mut self) {
        match self {
            ListMeasuringBehavior::Measure(has_measured) => *has_measured = false,
            ListMeasuringBehavior::Visible => {}
        }
    }
}

/// The horizontal sizing behavior to apply during layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ListHorizontalSizingBehavior {
    /// List items' width can never exceed the width of the list.
    #[default]
    FitList,
    /// List items' width may go over the width of the list, if any item is wider.
    Unconstrained,
}

struct LayoutItemsResponse {
    max_item_width: Pixels,
    scroll_top: ListOffset,
    item_layouts: VecDeque<ItemLayout>,
}

struct ItemLayout {
    index: usize,
    /// None for a row to reuse from the last frame, if it is where it was.
    element: Option<AnyElement>,
    size: Size<Pixels>,
    row: Option<RowFrame>,
}

/// Frame state used by the [List] element after layout.
pub struct ListPrepaintState {
    hitbox: Hitbox,
    layout: LayoutItemsResponse,
}

#[derive(Clone)]
enum ListItem {
    Unmeasured {
        focus_handle: Option<FocusHandle>,
    },
    Measured {
        size: Size<Pixels>,
        focus_handle: Option<FocusHandle>,
    },
}

impl ListItem {
    fn size(&self) -> Option<Size<Pixels>> {
        if let ListItem::Measured { size, .. } = self {
            Some(*size)
        } else {
            None
        }
    }

    fn focus_handle(&self) -> Option<FocusHandle> {
        match self {
            ListItem::Unmeasured { focus_handle } | ListItem::Measured { focus_handle, .. } => {
                focus_handle.clone()
            }
        }
    }

    fn contains_focused(&self, window: &Window, cx: &App) -> bool {
        match self {
            ListItem::Unmeasured { focus_handle } | ListItem::Measured { focus_handle, .. } => {
                focus_handle
                    .as_ref()
                    .is_some_and(|handle| handle.contains_focused(window, cx))
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ListItemSummary {
    count: usize,
    rendered_count: usize,
    unrendered_count: usize,
    height: Pixels,
    has_focus_handles: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Count(usize);

#[derive(Clone, Debug, Default)]
struct Height(Pixels);

impl ListState {
    /// Construct a new list state, for storage on a view.
    ///
    /// The overdraw parameter controls how much extra space is rendered
    /// above and below the visible area. Elements within this area will
    /// be measured even though they are not visible. This can help ensure
    /// that the list doesn't flicker or pop in when scrolling.
    pub fn new(item_count: usize, alignment: ListAlignment, overdraw: Pixels) -> Self {
        let this = Self(Rc::new(RefCell::new(StateInner {
            last_layout_bounds: None,
            last_padding: None,
            items: SumTree::default(),
            logical_scroll_top: None,
            alignment,
            overdraw,
            scroll_handler: None,
            reset: false,
            scrollbar_drag_start_height: None,
            measuring_behavior: ListMeasuringBehavior::default(),
            retained: FxHashMap::default(),
        })));
        this.splice(0..0, item_count);
        this
    }

    /// Set the list to measure all items in the list in the first layout phase.
    ///
    /// This is useful for ensuring that the scrollbar size is correct instead of based on only rendered elements.
    pub fn measure_all(self) -> Self {
        self.0.borrow_mut().measuring_behavior = ListMeasuringBehavior::Measure(false);
        self
    }

    /// Reset this instantiation of the list state.
    ///
    /// Note that this will cause scroll events to be dropped until the next paint.
    pub fn reset(&self, element_count: usize) {
        let old_count = {
            let state = &mut *self.0.borrow_mut();
            state.reset = true;
            state.measuring_behavior.reset();
            state.logical_scroll_top = None;
            state.scrollbar_drag_start_height = None;
            state.items.summary().count
        };

        self.splice(0..old_count, element_count);
    }

    /// The number of items in this list.
    pub fn item_count(&self) -> usize {
        self.0.borrow().items.summary().count
    }

    /// Inform the list state that the items in `old_range` have been replaced
    /// by `count` new items that must be recalculated.
    pub fn splice(&self, old_range: Range<usize>, count: usize) {
        self.splice_focusable(old_range, (0..count).map(|_| None))
    }

    /// Register with the list state that the items in `old_range` have been replaced
    /// by new items. As opposed to [`Self::splice`], this method allows an iterator of optional focus handles
    /// to be supplied to properly integrate with items in the list that can be focused. If a focused item
    /// is scrolled out of view, the list will continue to render it to allow keyboard interaction.
    pub fn splice_focusable(
        &self,
        old_range: Range<usize>,
        focus_handles: impl IntoIterator<Item = Option<FocusHandle>>,
    ) {
        let state = &mut *self.0.borrow_mut();

        let mut old_items = state.items.cursor::<Count>(());
        let mut new_items = old_items.slice(&Count(old_range.start), Bias::Right);
        old_items.seek_forward(&Count(old_range.end), Bias::Right);

        let mut spliced_count = 0;
        new_items.extend(
            focus_handles.into_iter().map(|focus_handle| {
                spliced_count += 1;
                ListItem::Unmeasured { focus_handle }
            }),
            (),
        );
        new_items.append(old_items.suffix(), ());
        drop(old_items);
        state.items = new_items;

        if let Some(ListOffset {
            item_ix,
            offset_in_item,
        }) = state.logical_scroll_top.as_mut()
        {
            if old_range.contains(item_ix) {
                *item_ix = old_range.start;
                *offset_in_item = px(0.);
            } else if old_range.end <= *item_ix {
                *item_ix = *item_ix - (old_range.end - old_range.start) + spliced_count;
            }
        }
    }

    /// Set a handler that will be called when the list is scrolled.
    pub fn set_scroll_handler(
        &self,
        handler: impl FnMut(&ListScrollEvent, &mut Window, &mut App) + 'static,
    ) {
        self.0.borrow_mut().scroll_handler = Some(Box::new(handler))
    }

    /// Get the current scroll offset, in terms of the list's items.
    pub fn logical_scroll_top(&self) -> ListOffset {
        self.0.borrow().logical_scroll_top()
    }

    /// Scroll the list by the given offset
    pub fn scroll_by(&self, distance: Pixels) {
        if distance == px(0.) {
            return;
        }

        let current_offset = self.logical_scroll_top();
        let state = &mut *self.0.borrow_mut();
        let mut cursor = state.items.cursor::<ListItemSummary>(());
        cursor.seek(&Count(current_offset.item_ix), Bias::Right);

        let start_pixel_offset = cursor.start().height + current_offset.offset_in_item;
        let new_pixel_offset = (start_pixel_offset + distance).max(px(0.));
        if new_pixel_offset > start_pixel_offset {
            cursor.seek_forward(&Height(new_pixel_offset), Bias::Right);
        } else {
            cursor.seek(&Height(new_pixel_offset), Bias::Right);
        }

        state.logical_scroll_top = Some(ListOffset {
            item_ix: cursor.start().count,
            offset_in_item: new_pixel_offset - cursor.start().height,
        });
    }

    /// Scroll the list to the given offset
    pub fn scroll_to(&self, mut scroll_top: ListOffset) {
        let state = &mut *self.0.borrow_mut();
        let item_count = state.items.summary().count;
        if scroll_top.item_ix >= item_count {
            scroll_top.item_ix = item_count;
            scroll_top.offset_in_item = px(0.);
        }

        state.logical_scroll_top = Some(scroll_top);
    }

    /// Scroll the list to the given item, such that the item is fully visible.
    pub fn scroll_to_reveal_item(&self, ix: usize) {
        let state = &mut *self.0.borrow_mut();

        let mut scroll_top = state.logical_scroll_top();
        let height = state
            .last_layout_bounds
            .map_or(px(0.), |bounds| bounds.size.height);
        let padding = state.last_padding.unwrap_or_default();

        if ix <= scroll_top.item_ix {
            scroll_top.item_ix = ix;
            scroll_top.offset_in_item = px(0.);
        } else {
            let mut cursor = state.items.cursor::<ListItemSummary>(());
            cursor.seek(&Count(ix + 1), Bias::Right);
            let bottom = cursor.start().height + padding.top;
            let goal_top = px(0.).max(bottom - height + padding.bottom);

            cursor.seek(&Height(goal_top), Bias::Left);
            let start_ix = cursor.start().count;
            let start_item_top = cursor.start().height;

            if start_ix >= scroll_top.item_ix {
                scroll_top.item_ix = start_ix;
                scroll_top.offset_in_item = goal_top - start_item_top;
            }
        }

        state.logical_scroll_top = Some(scroll_top);
    }

    /// Get the bounds for the given item in window coordinates, if it's
    /// been rendered.
    pub fn bounds_for_item(&self, ix: usize) -> Option<Bounds<Pixels>> {
        let state = &*self.0.borrow();

        let bounds = state.last_layout_bounds.unwrap_or_default();
        let scroll_top = state.logical_scroll_top();
        if ix < scroll_top.item_ix {
            return None;
        }

        let mut cursor = state.items.cursor::<Dimensions<Count, Height>>(());
        cursor.seek(&Count(scroll_top.item_ix), Bias::Right);

        let scroll_top = cursor.start().1.0 + scroll_top.offset_in_item;

        cursor.seek_forward(&Count(ix), Bias::Right);
        if let Some(&ListItem::Measured { size, .. }) = cursor.item() {
            let &Dimensions(Count(count), Height(top), _) = cursor.start();
            if count == ix {
                let top = bounds.top() + top - scroll_top;
                return Some(Bounds::from_corners(
                    point(bounds.left(), top),
                    point(bounds.right(), top + size.height),
                ));
            }
        }
        None
    }

    /// Call this method when the user starts dragging the scrollbar.
    ///
    /// This will prevent the height reported to the scrollbar from changing during the drag
    /// as items in the overdraw get measured, and help offset scroll position changes accordingly.
    pub fn scrollbar_drag_started(&self) {
        let mut state = self.0.borrow_mut();
        state.scrollbar_drag_start_height = Some(state.items.summary().height);
    }

    /// Called when the user stops dragging the scrollbar.
    ///
    /// See `scrollbar_drag_started`.
    pub fn scrollbar_drag_ended(&self) {
        self.0.borrow_mut().scrollbar_drag_start_height.take();
    }

    /// Set the offset from the scrollbar
    pub fn set_offset_from_scrollbar(&self, point: Point<Pixels>) {
        self.0.borrow_mut().set_offset_from_scrollbar(point);
    }

    /// Returns the maximum scroll offset according to the items we have measured.
    /// This value remains constant while dragging to prevent the scrollbar from moving away unexpectedly.
    pub fn max_offset_for_scrollbar(&self) -> Size<Pixels> {
        let state = self.0.borrow();
        let bounds = state.last_layout_bounds.unwrap_or_default();

        let height = state
            .scrollbar_drag_start_height
            .unwrap_or_else(|| state.items.summary().height);

        Size::new(Pixels::ZERO, Pixels::ZERO.max(height - bounds.size.height))
    }

    /// Returns the current scroll offset adjusted for the scrollbar
    pub fn scroll_px_offset_for_scrollbar(&self) -> Point<Pixels> {
        let state = &self.0.borrow();
        let logical_scroll_top = state.logical_scroll_top();

        let mut cursor = state.items.cursor::<ListItemSummary>(());
        let summary: ListItemSummary =
            cursor.summary(&Count(logical_scroll_top.item_ix), Bias::Right);
        let content_height = state.items.summary().height;
        let drag_offset =
            // if dragging the scrollbar, we want to offset the point if the height changed
            content_height - state.scrollbar_drag_start_height.unwrap_or(content_height);
        let offset = summary.height + logical_scroll_top.offset_in_item - drag_offset;

        Point::new(px(0.), -offset)
    }

    /// Return the bounds of the viewport in pixels.
    pub fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().last_layout_bounds.unwrap_or_default()
    }
}

impl StateInner {
    fn visible_range(&self, height: Pixels, scroll_top: &ListOffset) -> Range<usize> {
        let mut cursor = self.items.cursor::<ListItemSummary>(());
        cursor.seek(&Count(scroll_top.item_ix), Bias::Right);
        let start_y = cursor.start().height + scroll_top.offset_in_item;
        cursor.seek_forward(&Height(start_y + height), Bias::Left);
        scroll_top.item_ix..cursor.start().count + 1
    }

    fn scroll(
        &mut self,
        scroll_top: &ListOffset,
        height: Pixels,
        delta: Point<Pixels>,
        current_view: EntityId,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Drop scroll events after a reset, since we can't calculate
        // the new logical scroll top without the item heights
        if self.reset {
            return;
        }

        let padding = self.last_padding.unwrap_or_default();
        let scroll_max =
            (self.items.summary().height + padding.top + padding.bottom - height).max(px(0.));
        let new_scroll_top = (self.scroll_top(scroll_top) - delta.y)
            .max(px(0.))
            .min(scroll_max);

        if self.alignment == ListAlignment::Bottom && new_scroll_top == scroll_max {
            self.logical_scroll_top = None;
        } else {
            let (start, ..) =
                self.items
                    .find::<ListItemSummary, _>((), &Height(new_scroll_top), Bias::Right);
            let item_ix = start.count;
            let offset_in_item = new_scroll_top - start.height;
            self.logical_scroll_top = Some(ListOffset {
                item_ix,
                offset_in_item,
            });
        }

        if self.scroll_handler.is_some() {
            let visible_range = self.visible_range(height, scroll_top);
            self.scroll_handler.as_mut().unwrap()(
                &ListScrollEvent {
                    visible_range,
                    count: self.items.summary().count,
                    is_scrolled: self.logical_scroll_top.is_some(),
                },
                window,
                cx,
            );
        }

        cx.notify(current_view);
    }

    fn logical_scroll_top(&self) -> ListOffset {
        self.logical_scroll_top
            .unwrap_or_else(|| match self.alignment {
                ListAlignment::Top => ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                },
                ListAlignment::Bottom => ListOffset {
                    item_ix: self.items.summary().count,
                    offset_in_item: px(0.),
                },
            })
    }

    fn scroll_top(&self, logical_scroll_top: &ListOffset) -> Pixels {
        let (start, ..) = self.items.find::<ListItemSummary, _>(
            (),
            &Count(logical_scroll_top.item_ix),
            Bias::Right,
        );
        start.height + logical_scroll_top.offset_in_item
    }

    fn layout_all_items(
        &mut self,
        available_width: Pixels,
        render_item: &mut RenderItemFn,
        window: &mut Window,
        cx: &mut App,
    ) {
        match &mut self.measuring_behavior {
            ListMeasuringBehavior::Visible => {
                return;
            }
            ListMeasuringBehavior::Measure(has_measured) => {
                if *has_measured {
                    return;
                }
                *has_measured = true;
            }
        }

        let mut cursor = self.items.cursor::<Count>(());
        let available_item_space = size(
            AvailableSpace::Definite(available_width),
            AvailableSpace::MinContent,
        );

        let mut measured_items = Vec::default();

        for (ix, item) in cursor.enumerate() {
            let size = item.size().unwrap_or_else(|| {
                let mut element = render_item(ix, window, cx);
                element.layout_as_root(available_item_space, window, cx)
            });

            measured_items.push(ListItem::Measured {
                size,
                focus_handle: item.focus_handle(),
            });
        }

        self.items = SumTree::from_iter(measured_items, ());
    }

    /// Whether the row at `ix`, keyed `key`, can be reused as the last
    /// frame drew it, as far as can be told before its position is known.
    fn reusable(&self, ix: usize, key: u64, window: &Window) -> bool {
        let Some(row) = self.retained.get(&ix) else {
            return false;
        };
        let focused = window.focus.is_some_and(|focus| row.focus.contains(&focus));
        // the row under the mouse may change with hover, presses, and
        // tooltips, which its view learns of but the list does not.
        let under_mouse = Bounds::new(row.origin, row.size).contains(&window.mouse_position());
        row.key == key
            && !window.refresh_requested
            && !focused
            && !under_mouse
            // what was notified, not every view marked dirty: a view is also
            // marked dirty for a notified view inside it.
            && !row
                .accessed
                .iter()
                .any(|entity| window.notified_entities.contains(entity))
    }

    fn layout_items(
        &mut self,
        available_width: Option<Pixels>,
        available_height: Pixels,
        padding: &Edges<Pixels>,
        render_item: &mut RenderItemFn,
        row_key: Option<&RowKeyFn>,
        window: &mut Window,
        cx: &mut App,
    ) -> LayoutItemsResponse {
        let old_items = self.items.clone();
        let mut measured_items = VecDeque::new();
        let mut item_layouts = VecDeque::new();
        let mut rendered_height = padding.top;
        let mut max_item_width = px(0.);
        let mut scroll_top = self.logical_scroll_top();
        let mut rendered_focused_item = false;

        let available_item_space = size(
            available_width.map_or(AvailableSpace::MinContent, |width| {
                AvailableSpace::Definite(width)
            }),
            AvailableSpace::MinContent,
        );

        let mut cursor = old_items.cursor::<Count>(());

        // Render items after the scroll top, including those in the trailing overdraw
        cursor.seek(&Count(scroll_top.item_ix), Bias::Right);
        for (ix, item) in cursor.by_ref().enumerate() {
            let visible_height = rendered_height - scroll_top.offset_in_item;
            if visible_height >= available_height + self.overdraw {
                break;
            }

            // Use the previously cached height and focus handle if available
            let mut size = item.size();

            let item_index = scroll_top.item_ix + ix;
            let visible = visible_height < available_height;
            let key = row_key
                .filter(|_| visible)
                .and_then(|row_key| row_key(item_index, cx));
            if let (Some(key), Some(retained_size)) = (key, size)
                && self.reusable(item_index, key, window)
            {
                // drawn as the last frame drew it, if prepaint finds it where it was.
                item_layouts.push_back(ItemLayout {
                    index: item_index,
                    element: None,
                    size: retained_size,
                    row: Some(RowFrame::new(key)),
                });
                if item.contains_focused(window, cx) {
                    rendered_focused_item = true;
                }
            } else if visible || size.is_none() {
                // If we're within the visible area or the height wasn't cached, render and measure the item's element
                let mut row = key.map(RowFrame::new);
                let (element, element_size) = record_row(row.as_mut(), window, cx, |window, cx| {
                    let mut element = render_item(item_index, window, cx);
                    let size = element.layout_as_root(available_item_space, window, cx);
                    (element, size)
                });
                size = Some(element_size);
                if visible {
                    item_layouts.push_back(ItemLayout {
                        index: item_index,
                        element: Some(element),
                        size: element_size,
                        row,
                    });
                    if item.contains_focused(window, cx) {
                        rendered_focused_item = true;
                    }
                }
            }

            let size = size.unwrap();
            rendered_height += size.height;
            max_item_width = max_item_width.max(size.width);
            measured_items.push_back(ListItem::Measured {
                size,
                focus_handle: item.focus_handle(),
            });
        }
        rendered_height += padding.bottom;

        // Prepare to start walking upward from the item at the scroll top.
        cursor.seek(&Count(scroll_top.item_ix), Bias::Right);

        // If the rendered items do not fill the visible region, then adjust
        // the scroll top upward.
        if rendered_height - scroll_top.offset_in_item < available_height {
            while rendered_height < available_height {
                cursor.prev();
                if let Some(item) = cursor.item() {
                    let item_index = cursor.start().0;
                    let mut element = render_item(item_index, window, cx);
                    let element_size = element.layout_as_root(available_item_space, window, cx);
                    let focus_handle = item.focus_handle();
                    rendered_height += element_size.height;
                    measured_items.push_front(ListItem::Measured {
                        size: element_size,
                        focus_handle,
                    });
                    item_layouts.push_front(ItemLayout {
                        index: item_index,
                        element: Some(element),
                        size: element_size,
                        row: None,
                    });
                    if item.contains_focused(window, cx) {
                        rendered_focused_item = true;
                    }
                } else {
                    break;
                }
            }

            scroll_top = ListOffset {
                item_ix: cursor.start().0,
                offset_in_item: rendered_height - available_height,
            };

            match self.alignment {
                ListAlignment::Top => {
                    scroll_top.offset_in_item = scroll_top.offset_in_item.max(px(0.));
                    self.logical_scroll_top = Some(scroll_top);
                }
                ListAlignment::Bottom => {
                    scroll_top = ListOffset {
                        item_ix: cursor.start().0,
                        offset_in_item: rendered_height - available_height,
                    };
                    self.logical_scroll_top = None;
                }
            };
        }

        // Measure items in the leading overdraw
        let mut leading_overdraw = scroll_top.offset_in_item;
        while leading_overdraw < self.overdraw {
            cursor.prev();
            if let Some(item) = cursor.item() {
                let size = if let ListItem::Measured { size, .. } = item {
                    *size
                } else {
                    let mut element = render_item(cursor.start().0, window, cx);
                    element.layout_as_root(available_item_space, window, cx)
                };

                leading_overdraw += size.height;
                measured_items.push_front(ListItem::Measured {
                    size,
                    focus_handle: item.focus_handle(),
                });
            } else {
                break;
            }
        }

        let measured_range = cursor.start().0..(cursor.start().0 + measured_items.len());
        let mut cursor = old_items.cursor::<Count>(());
        let mut new_items = cursor.slice(&Count(measured_range.start), Bias::Right);
        new_items.extend(measured_items, ());
        cursor.seek(&Count(measured_range.end), Bias::Right);
        new_items.append(cursor.suffix(), ());
        self.items = new_items;

        // If none of the visible items are focused, check if an off-screen item is focused
        // and include it to be rendered after the visible items so keyboard interaction continues
        // to work for it.
        if !rendered_focused_item {
            let mut cursor = self
                .items
                .filter::<_, Count>((), |summary| summary.has_focus_handles);
            cursor.next();
            while let Some(item) = cursor.item() {
                if item.contains_focused(window, cx) {
                    let item_index = cursor.start().0;
                    let mut element = render_item(cursor.start().0, window, cx);
                    let size = element.layout_as_root(available_item_space, window, cx);
                    item_layouts.push_back(ItemLayout {
                        index: item_index,
                        element: Some(element),
                        size,
                        row: None,
                    });
                    break;
                }
                cursor.next();
            }
        }

        LayoutItemsResponse {
            max_item_width,
            scroll_top,
            item_layouts,
        }
    }

    fn prepaint_items(
        &mut self,
        bounds: Bounds<Pixels>,
        padding: Edges<Pixels>,
        autoscroll: bool,
        render_item: &mut RenderItemFn,
        row_key: Option<&RowKeyFn>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<LayoutItemsResponse, ListOffset> {
        // a retry after an autoscroll request draws every row anew: the
        // first try took the last frame's state of the rows it reused.
        let row_key = row_key.filter(|_| autoscroll);
        window.transact(|window| {
            match self.measuring_behavior {
                ListMeasuringBehavior::Measure(has_measured) if !has_measured => {
                    self.layout_all_items(bounds.size.width, render_item, window, cx);
                }
                _ => {}
            }

            let mut layout_response = self.layout_items(
                Some(bounds.size.width),
                bounds.size.height,
                &padding,
                render_item,
                row_key,
                window,
                cx,
            );

            // Avoid honoring autoscroll requests from elements other than our children.
            window.take_autoscroll();

            // Only paint the visible items, if there is actually any space for them (taking padding into account)
            if bounds.size.height > padding.top + padding.bottom {
                let mut item_origin = bounds.origin + Point::new(px(0.), padding.top);
                item_origin.y -= layout_response.scroll_top.offset_in_item;
                let available_item_space = size(
                    AvailableSpace::Definite(bounds.size.width),
                    AvailableSpace::MinContent,
                );
                for item in &mut layout_response.item_layouts {
                    let retained = item
                        .element
                        .is_none()
                        .then(|| self.retained.get(&item.index))
                        .flatten()
                        .filter(|row| row.fits(item_origin, bounds, window));
                    if let (Some(retained), Some(row)) = (retained, item.row.as_mut()) {
                        let start = window.prepaint_index();
                        let delta = item_origin - retained.origin;
                        match delta == Point::default() {
                            true => window.reuse_prepaint(retained.prepaint.clone()),
                            false => window.reuse_prepaint_moved(
                                retained.prepaint.clone(),
                                delta,
                                Some(bounds),
                            ),
                        }
                        cx.entities.extend_accessed(&retained.accessed);
                        row.prepaint = start..window.prepaint_index();
                        row.reused = true;
                        row.delta = delta;
                        row.chunk_origin = retained.chunk_origin;
                        row.movable = retained.movable;
                        row.accessed.clone_from(&retained.accessed);
                        row.focus.clone_from(&retained.focus);
                    } else {
                        if item.element.is_none() {
                            // not where the last frame drew it: render it anew.
                            let index = item.index;
                            let (element, _) =
                                record_row(item.row.as_mut(), window, cx, |window, cx| {
                                    let mut element = render_item(index, window, cx);
                                    let size =
                                        element.layout_as_root(available_item_space, window, cx);
                                    (element, size)
                                });
                            item.element = Some(element);
                        }
                        let element = item.element.as_mut().unwrap();
                        let start = window.prepaint_index();
                        record_row(item.row.as_mut(), window, cx, |window, cx| {
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                element.prepaint_at(item_origin, window, cx);
                            });
                        });
                        if let Some(row) = item.row.as_mut() {
                            let end = window.prepaint_index();
                            row.focus.extend(
                                window
                                    .next_frame
                                    .dispatch_tree
                                    .focus_ids(start.dispatch_tree_index..end.dispatch_tree_index),
                            );
                            row.prepaint = start..end;
                        }
                    }
                    if let Some(row) = item.row.as_mut() {
                        row.origin = item_origin;
                    }

                    if let Some(autoscroll_bounds) = window.take_autoscroll()
                        && autoscroll
                    {
                        if autoscroll_bounds.top() < bounds.top() {
                            return Err(ListOffset {
                                item_ix: item.index,
                                offset_in_item: autoscroll_bounds.top() - item_origin.y,
                            });
                        } else if autoscroll_bounds.bottom() > bounds.bottom() - padding.bottom {
                            // match the padded viewport used by bottom alignment below.
                            // otherwise small requests inside bottom padding never scroll.
                            let mut cursor = self.items.cursor::<Count>(());
                            cursor.seek(&Count(item.index), Bias::Right);
                            let mut height = bounds.size.height - padding.top - padding.bottom;

                            // Account for the height of the element down until the autoscroll bottom.
                            height -= autoscroll_bounds.bottom() - item_origin.y;

                            // Keep decreasing the scroll top until we fill all the available space.
                            while height > Pixels::ZERO {
                                cursor.prev();
                                let Some(item) = cursor.item() else { break };

                                let size = item.size().unwrap_or_else(|| {
                                    let mut item = render_item(cursor.start().0, window, cx);
                                    let item_available_size =
                                        size(bounds.size.width.into(), AvailableSpace::MinContent);
                                    item.layout_as_root(item_available_size, window, cx)
                                });
                                height -= size.height;
                            }

                            return Err(ListOffset {
                                item_ix: cursor.start().0,
                                offset_in_item: if height < Pixels::ZERO {
                                    -height
                                } else {
                                    Pixels::ZERO
                                },
                            });
                        }
                    }

                    item_origin.y += item.size.height;
                }
            } else {
                layout_response.item_layouts.clear();
            }

            Ok(layout_response)
        })
    }

    // Scrollbar support

    fn set_offset_from_scrollbar(&mut self, point: Point<Pixels>) {
        let Some(bounds) = self.last_layout_bounds else {
            return;
        };
        let height = bounds.size.height;

        let padding = self.last_padding.unwrap_or_default();
        let content_height = self.items.summary().height;
        let scroll_max = (content_height + padding.top + padding.bottom - height).max(px(0.));
        let drag_offset =
            // if dragging the scrollbar, we want to offset the point if the height changed
            content_height - self.scrollbar_drag_start_height.unwrap_or(content_height);
        let new_scroll_top = (point.y - drag_offset).abs().max(px(0.)).min(scroll_max);

        if self.alignment == ListAlignment::Bottom && new_scroll_top == scroll_max {
            self.logical_scroll_top = None;
        } else {
            let (start, _, _) =
                self.items
                    .find::<ListItemSummary, _>((), &Height(new_scroll_top), Bias::Right);

            let item_ix = start.count;
            let offset_in_item = new_scroll_top - start.height;
            self.logical_scroll_top = Some(ListOffset {
                item_ix,
                offset_in_item,
            });
        }
    }
}

/// Runs `f` for a keyed row, recording what it reads and whether it asks
/// its view for later invalidation; an unkeyed row just runs.
fn record_row<R>(
    row: Option<&mut RowFrame>,
    window: &mut Window,
    cx: &mut App,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    let Some(row) = row else {
        return f(window, cx);
    };
    let host = window.hover_view();
    window.begin_row_recording();
    let (result, accessed) = cx.every_accessed_entity(|cx| f(window, cx));
    row.volatile |= window.end_row_recording();
    // the view the list is in renders every row; its own changes are what
    // the keys describe.
    row.accessed
        .extend(accessed.into_iter().filter(|entity| *entity != host));
    result
}

impl std::fmt::Debug for ListItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unmeasured { .. } => write!(f, "Unrendered"),
            Self::Measured { size, .. } => f.debug_struct("Rendered").field("size", size).finish(),
        }
    }
}

/// An offset into the list's items, in terms of the item index and the number
/// of pixels off the top left of the item.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ListOffset {
    /// The index of an item in the list
    pub item_ix: usize,
    /// The number of pixels to offset from the item index.
    pub offset_in_item: Pixels,
}

impl Element for List {
    type RequestLayoutState = ();
    type PrepaintState = ListPrepaintState;

    fn id(&self) -> Option<crate::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (crate::LayoutId, Self::RequestLayoutState) {
        let layout_id = match self.sizing_behavior {
            ListSizingBehavior::Infer => {
                let mut style = Style::default();
                style.overflow.y = Overflow::Scroll;
                style.refine(&self.style);
                window.with_text_style(style.text_style().cloned(), |window| {
                    let state = &mut *self.state.0.borrow_mut();

                    let available_height = if let Some(last_bounds) = state.last_layout_bounds {
                        last_bounds.size.height
                    } else {
                        // If we don't have the last layout bounds (first render),
                        // we might just use the overdraw value as the available height to layout enough items.
                        state.overdraw
                    };
                    let padding = style.padding.to_pixels(
                        state.last_layout_bounds.unwrap_or_default().size.into(),
                        window.rem_size(),
                    );

                    let layout_response = state.layout_items(
                        None,
                        available_height,
                        &padding,
                        &mut self.render_item,
                        None,
                        window,
                        cx,
                    );
                    let max_element_width = layout_response.max_item_width;

                    let summary = state.items.summary();
                    let total_height = summary.height;

                    window.request_measured_layout(
                        style,
                        move |known_dimensions, available_space, _window, _cx| {
                            let width =
                                known_dimensions
                                    .width
                                    .unwrap_or(match available_space.width {
                                        AvailableSpace::Definite(x) => x,
                                        AvailableSpace::MinContent | AvailableSpace::MaxContent => {
                                            max_element_width
                                        }
                                    });
                            let height = match available_space.height {
                                AvailableSpace::Definite(height) => total_height.min(height),
                                AvailableSpace::MinContent | AvailableSpace::MaxContent => {
                                    total_height
                                }
                            };
                            size(width, height)
                        },
                    )
                })
            }
            ListSizingBehavior::Auto => {
                let mut style = Style::default();
                style.refine(&self.style);
                window.with_text_style(style.text_style().cloned(), |window| {
                    window.request_layout(style, None, cx)
                })
            }
        };
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> ListPrepaintState {
        let state = &mut *self.state.0.borrow_mut();
        state.reset = false;

        let mut style = Style::default();
        style.refine(&self.style);

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        // If the width of the list has changed, invalidate all cached item heights
        if state
            .last_layout_bounds
            .is_none_or(|last_bounds| last_bounds.size.width != bounds.size.width)
        {
            let new_items = SumTree::from_iter(
                state.items.iter().map(|item| ListItem::Unmeasured {
                    focus_handle: item.focus_handle(),
                }),
                (),
            );

            state.items = new_items;
        }

        let padding = style
            .padding
            .to_pixels(bounds.size.into(), window.rem_size());
        let layout = match state.prepaint_items(
            bounds,
            padding,
            true,
            &mut self.render_item,
            self.row_key.as_deref(),
            window,
            cx,
        ) {
            Ok(layout) => layout,
            Err(autoscroll_request) => {
                state.logical_scroll_top = Some(autoscroll_request);
                state
                    .prepaint_items(
                        bounds,
                        padding,
                        false,
                        &mut self.render_item,
                        self.row_key.as_deref(),
                        window,
                        cx,
                    )
                    .unwrap()
            }
        };

        state.last_layout_bounds = Some(bounds);
        state.last_padding = Some(padding);
        ListPrepaintState { hitbox, layout }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<crate::Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let current_view = window.hover_view();
        let mut state = self.state.0.borrow_mut();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for item in &mut prepaint.layout.item_layouts {
                let start = window.paint_index();
                match (item.row.as_mut(), item.element.as_mut()) {
                    (Some(row), _) if row.reused => {
                        let retained = &state.retained[&item.index];
                        let scale = window.scale_factor();
                        let offset = row.origin - row.chunk_origin;
                        let mut placed = crate::PlacedChunk::new(retained.chunk.clone());
                        if offset != Point::default() {
                            placed.offset = offset.scale(scale);
                            placed.clip = Some(bounds.scale(scale));
                            window
                                .next_frame
                                .moved_rows
                                .push((Bounds::new(row.origin, item.size), current_view));
                        }
                        window.reuse_paint_with_chunk(retained.paint.clone(), placed, row.delta);
                        row.paint = start..window.paint_index();
                        row.chunk = Some(retained.chunk.clone());
                    }
                    (Some(row), Some(element)) => {
                        window.begin_row_recording();
                        // a chunk of its own, so reusing it later is one insert.
                        let ((), chunk) = window.paint_chunk(|window| element.paint(window, cx));
                        row.volatile |= window.end_row_recording();
                        row.paint = start..window.paint_index();
                        row.chunk = chunk;
                        row.chunk_origin = row.origin;
                        row.movable = Window::can_move(&row.prepaint, &row.paint)
                            && inside(Bounds::new(row.origin, item.size), bounds);
                    }
                    (None, Some(element)) => element.paint(window, cx),
                    (_, None) => {}
                }
            }
        });
        // what the next frame may reuse: this frame's keyed rows, but not
        // those that asked their view for later invalidation.
        let mut retained = std::mem::take(&mut state.retained);
        retained.clear();
        for item in &mut prepaint.layout.item_layouts {
            let Some(row) = item.row.take() else { continue };
            // a row painted into an open layer has no chunk of its own.
            let Some(chunk) = row.chunk.filter(|_| !row.volatile) else {
                continue;
            };
            retained.insert(
                item.index,
                RetainedRow {
                    key: row.key,
                    origin: row.origin,
                    list_bounds: bounds,
                    size: item.size,
                    prepaint: row.prepaint,
                    paint: row.paint,
                    chunk,
                    chunk_origin: row.chunk_origin,
                    movable: row.movable,
                    accessed: row.accessed,
                    focus: row.focus,
                },
            );
        }
        state.retained = retained;
        drop(state);

        let list_state = self.state.clone();
        let height = bounds.size.height;
        let scroll_top = prepaint.layout.scroll_top;
        let hitbox_id = prepaint.hitbox.id;
        let mut accumulated_scroll_delta = ScrollDelta::default();
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox_id.should_handle_scroll(window) {
                accumulated_scroll_delta = accumulated_scroll_delta.coalesce(event.delta);
                let pixel_delta = accumulated_scroll_delta.pixel_delta(px(20.));
                list_state.0.borrow_mut().scroll(
                    &scroll_top,
                    height,
                    pixel_delta,
                    current_view,
                    window,
                    cx,
                )
            }
        });
    }
}

impl IntoElement for List {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for List {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl sum_tree::Item for ListItem {
    type Summary = ListItemSummary;

    fn summary(&self, _: ()) -> Self::Summary {
        match self {
            ListItem::Unmeasured { focus_handle } => ListItemSummary {
                count: 1,
                rendered_count: 0,
                unrendered_count: 1,
                height: px(0.),
                has_focus_handles: focus_handle.is_some(),
            },
            ListItem::Measured {
                size, focus_handle, ..
            } => ListItemSummary {
                count: 1,
                rendered_count: 1,
                unrendered_count: 0,
                height: size.height,
                has_focus_handles: focus_handle.is_some(),
            },
        }
    }
}

impl sum_tree::ContextLessSummary for ListItemSummary {
    fn zero() -> Self {
        Default::default()
    }

    fn add_summary(&mut self, summary: &Self) {
        self.count += summary.count;
        self.rendered_count += summary.rendered_count;
        self.unrendered_count += summary.unrendered_count;
        self.height += summary.height;
        self.has_focus_handles |= summary.has_focus_handles;
    }
}

impl<'a> sum_tree::Dimension<'a, ListItemSummary> for Count {
    fn zero(_cx: ()) -> Self {
        Default::default()
    }

    fn add_summary(&mut self, summary: &'a ListItemSummary, _: ()) {
        self.0 += summary.count;
    }
}

impl<'a> sum_tree::Dimension<'a, ListItemSummary> for Height {
    fn zero(_cx: ()) -> Self {
        Default::default()
    }

    fn add_summary(&mut self, summary: &'a ListItemSummary, _: ()) {
        self.0 += summary.height;
    }
}

impl sum_tree::SeekTarget<'_, ListItemSummary, ListItemSummary> for Count {
    fn cmp(&self, other: &ListItemSummary, _: ()) -> std::cmp::Ordering {
        self.0.partial_cmp(&other.count).unwrap()
    }
}

impl sum_tree::SeekTarget<'_, ListItemSummary, ListItemSummary> for Height {
    fn cmp(&self, other: &ListItemSummary, _: ()) -> std::cmp::Ordering {
        self.0.partial_cmp(&other.height).unwrap()
    }
}

#[cfg(test)]
mod test {

    use gpui::{ScrollDelta, ScrollWheelEvent};

    use crate::{self as gpui, TestAppContext};

    mod retention {
        use crate::{
            self as gpui, AppContext as _, Context, DispatchPhase, Element as _, Entity,
            InteractiveElement as _, IntoElement, ListAlignment, ListState, MouseMoveEvent,
            ParentElement as _, Pixels, Point, Render, StatefulInteractiveElement as _, Styled,
            TestAppContext, VisualTestContext, Window, div, list, point, px,
        };
        use std::{cell::RefCell, rc::Rc};

        struct Counter(u64);

        /// Five 10px rows; row 3 shows `counter`. Records which rows render.
        struct Rows {
            state: ListState,
            keys: Rc<RefCell<Vec<Option<u64>>>>,
            rendered: Rc<RefCell<Vec<usize>>>,
            counter: Entity<Counter>,
        }

        impl Render for Rows {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (rendered, keys, counter) = (
                    self.rendered.clone(),
                    self.keys.clone(),
                    self.counter.clone(),
                );
                list(self.state.clone(), move |ix, _, cx| {
                    rendered.borrow_mut().push(ix);
                    let height = if ix == 3 {
                        10. + counter.read(cx).0 as f32 * 0.
                    } else {
                        10.
                    };
                    div().h(px(height)).w_full().into_any()
                })
                .row_keys(move |ix, _| keys.borrow().get(ix).copied().flatten())
                .w_full()
                .h_full()
            }
        }

        fn setup(
            cx: &mut TestAppContext,
        ) -> (
            &mut VisualTestContext,
            Rc<RefCell<Vec<Option<u64>>>>,
            Rc<RefCell<Vec<usize>>>,
            Entity<Counter>,
        ) {
            let keys = Rc::new(RefCell::new((1..=5).map(Some).collect::<Vec<_>>()));
            let rendered = Rc::new(RefCell::new(Vec::new()));
            let counter = cx.new(|_| Counter(0));
            let (_, cx) = cx.add_window_view({
                let (keys, rendered, counter) = (keys.clone(), rendered.clone(), counter.clone());
                move |_, _| Rows {
                    state: ListState::new(5, ListAlignment::Top, px(0.)),
                    keys,
                    rendered,
                    counter,
                }
            });
            // keep the mouse off the rows, whose hover the list cannot see.
            cx.simulate_mouse_move(point(px(500.), px(500.)), None, crate::Modifiers::none());
            (cx, keys, rendered, counter)
        }

        /// Draws, and returns every row rendered since the last call: an
        /// update that notifies may already have drawn the window.
        fn draw(cx: &mut VisualTestContext, rendered: &RefCell<Vec<usize>>) -> Vec<usize> {
            cx.update(|window, cx| window.draw(cx).clear());
            let mut rows = std::mem::take(&mut *rendered.borrow_mut());
            rows.sort_unstable();
            rows.dedup();
            rows
        }

        #[gpui::test]
        fn unchanged_rows_are_drawn_without_rendering(cx: &mut TestAppContext) {
            let (cx, keys, rendered, _) = setup(cx);
            // the window drew every row when it opened.
            assert_eq!(draw(cx, &rendered), [0, 1, 2, 3, 4]);
            assert_eq!(draw(cx, &rendered), Vec::<usize>::new());
            keys.borrow_mut()[2] = Some(99);
            assert_eq!(draw(cx, &rendered), [2]);
            // a row without a key always renders.
            keys.borrow_mut()[1] = None;
            assert_eq!(draw(cx, &rendered), [1]);
            assert_eq!(draw(cx, &rendered), [1]);
        }

        #[gpui::test]
        fn a_row_renders_again_when_what_it_read_changes(cx: &mut TestAppContext) {
            let (cx, _, rendered, counter) = setup(cx);
            draw(cx, &rendered);
            assert_eq!(draw(cx, &rendered), Vec::<usize>::new());
            counter.update(cx, |counter, cx| {
                counter.0 += 1;
                cx.notify();
            });
            assert_eq!(draw(cx, &rendered), [3]);
            assert_eq!(draw(cx, &rendered), Vec::<usize>::new());
        }

        #[gpui::test]
        fn the_row_under_the_mouse_renders_again(cx: &mut TestAppContext) {
            let (cx, _, rendered, _) = setup(cx);
            draw(cx, &rendered);
            cx.simulate_mouse_move(point(px(5.), px(25.)), None, crate::Modifiers::none());
            assert_eq!(draw(cx, &rendered), [2]);
        }

        /// Ten 10px colored rows in a 45px list. Each records which rows
        /// render, which rows are clicked, and where mouse moves land in
        /// the bounds it painted at.
        struct Moving {
            state: ListState,
            rendered: Rc<RefCell<Vec<usize>>>,
            clicked: Rc<RefCell<Vec<usize>>>,
            moves: Rc<RefCell<Vec<(usize, Point<Pixels>, Point<Pixels>)>>>,
        }

        impl Render for Moving {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (rendered, clicked, moves) = (
                    self.rendered.clone(),
                    self.clicked.clone(),
                    self.moves.clone(),
                );
                let rows = list(self.state.clone(), move |ix, _, _| {
                    rendered.borrow_mut().push(ix);
                    let (clicked, moves) = (clicked.clone(), moves.clone());
                    div()
                        .id(ix)
                        .h(px(10.))
                        .w_full()
                        .bg(crate::red())
                        .on_click(move |_, _, _| clicked.borrow_mut().push(ix))
                        .child(
                            crate::canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| {
                                    window.on_mouse_event(
                                        move |event: &MouseMoveEvent, phase, window, _| {
                                            if phase == DispatchPhase::Bubble {
                                                moves.borrow_mut().push((
                                                    ix,
                                                    event.position - bounds.origin,
                                                    window.mouse_position() - bounds.origin,
                                                ));
                                            }
                                        },
                                    );
                                },
                            )
                            .size_full(),
                        )
                        .into_any()
                })
                .row_keys(|ix, _| Some(ix as u64))
                .w_full()
                .h_full();
                div().w(px(100.)).h(px(45.)).child(rows)
            }
        }

        type MovingCx<'a> = (
            &'a mut VisualTestContext,
            ListState,
            Rc<RefCell<Vec<usize>>>,
            Rc<RefCell<Vec<usize>>>,
            Rc<RefCell<Vec<(usize, Point<Pixels>, Point<Pixels>)>>>,
        );

        /// Opens the list, draws it, and scrolls it down by one row.
        fn scrolled(cx: &mut TestAppContext) -> MovingCx<'_> {
            let state = ListState::new(10, ListAlignment::Top, px(0.));
            let (rendered, clicked, moves) = Default::default();
            let (_, cx) = cx.add_window_view({
                let (state, rendered, clicked, moves) = (
                    state.clone(),
                    Rc::clone(&rendered),
                    Rc::clone(&clicked),
                    Rc::clone(&moves),
                );
                move |_, _| Moving {
                    state,
                    rendered,
                    clicked,
                    moves,
                }
            });
            cx.simulate_mouse_move(point(px(500.), px(500.)), None, crate::Modifiers::none());
            draw(cx, &rendered);
            state.scroll_by(px(10.));
            (cx, state, rendered, clicked, moves)
        }

        #[gpui::test]
        fn rows_that_only_moved_are_drawn_without_rendering(cx: &mut TestAppContext) {
            let (cx, _, rendered, _, _) = scrolled(cx);
            // rows 1 to 3 moved up a row; row 4 was cut off, and row 5 is new.
            assert_eq!(draw(cx, &rendered), [4, 5]);
            let tops = cx.update(|window, _| {
                let scale = window.scale_factor();
                let mut tops: Vec<f32> = window
                    .rendered_frame
                    .scene
                    .quads
                    .iter()
                    .map(|quad| quad.bounds.origin.y.0 / scale)
                    .collect();
                tops.sort_by(f32::total_cmp);
                tops
            });
            assert_eq!(tops, [0., 10., 20., 30., 40.]);
        }

        #[gpui::test]
        fn a_moved_row_sees_the_mouse_where_it_shows(cx: &mut TestAppContext) {
            let (cx, _, rendered, _, moves) = scrolled(cx);
            draw(cx, &rendered);
            moves.borrow_mut().clear();
            // past the rows' right edge, so no row is drawn again for it.
            cx.simulate_mouse_move(point(px(150.), px(13.)), None, crate::Modifiers::none());
            let moves = moves.borrow();
            // row 2 shows at y 10, where row 3 was painted.
            let row = moves
                .iter()
                .find(|(ix, _, _)| *ix == 2)
                .expect("row 2 saw the move");
            assert_eq!(row.1, point(px(150.), px(3.)));
            assert_eq!(row.2, point(px(150.), px(3.)));
        }

        #[gpui::test]
        fn a_click_on_a_moved_row_reaches_it(cx: &mut TestAppContext) {
            let (cx, _, rendered, clicked, _) = scrolled(cx);
            draw(cx, &rendered);
            cx.simulate_click(point(px(5.), px(15.)), crate::Modifiers::none());
            assert_eq!(*clicked.borrow(), [2]);
        }

        /// A list of colored rows inside a cached view, as a transcript
        /// sits in its pane.
        /// Its rows read the view the pane is in, as transcript rows read
        /// their session view.
        struct Pane {
            state: ListState,
            rendered: Rc<RefCell<Vec<usize>>>,
            host: Rc<RefCell<Option<Entity<Host>>>>,
        }

        impl Render for Pane {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (rendered, host) = (self.rendered.clone(), self.host.clone());
                list(self.state.clone(), move |ix, _, cx| {
                    rendered.borrow_mut().push(ix);
                    if let Some(host) = &*host.borrow() {
                        host.read(cx);
                    }
                    div().h(px(10.)).w_full().bg(crate::red()).into_any()
                })
                .row_keys(|ix, _| Some(ix as u64))
                .w_full()
                .h_full()
            }
        }

        struct Host(Entity<Pane>);

        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let mut style = crate::StyleRefinement::default();
                style.size.width = Some(crate::relative(1.).into());
                style.size.height = Some(crate::relative(1.).into());
                div()
                    .size_full()
                    .child(crate::AnyView::from(self.0.clone()).cached(style))
            }
        }

        #[gpui::test]
        fn reused_rows_still_draw_inside_a_repainted_view(cx: &mut TestAppContext) {
            let rendered = Rc::new(RefCell::new(Vec::new()));
            let host = Rc::new(RefCell::new(None));
            let pane = cx.new(|_| Pane {
                state: ListState::new(5, ListAlignment::Top, px(0.)),
                rendered: rendered.clone(),
                host: host.clone(),
            });
            let (root, cx) = cx.add_window_view({
                let pane = pane.clone();
                move |_, _| Host(pane)
            });
            *host.borrow_mut() = Some(root);
            cx.simulate_mouse_move(point(px(500.), px(500.)), None, crate::Modifiers::none());
            let quads = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    window.draw(cx).clear();
                    window.rendered_frame.scene.quads.len()
                })
            };
            // the rows render again, now reading the host.
            cx.update(|window, _| window.refresh());
            let drawn = quads(cx);
            assert!(drawn >= 5, "{drawn} quads for five rows");
            rendered.borrow_mut().clear();
            // the pane renders again, and reuses all five rows: notifying it
            // marks the view it is in dirty too, which the rows read.
            pane.update(cx, |_, cx| cx.notify());
            assert_eq!(quads(cx), drawn);
            assert!(rendered.borrow().is_empty(), "{:?}", rendered.borrow());
            assert_eq!(quads(cx), drawn);
        }

        #[gpui::test]
        fn a_refresh_renders_every_row(cx: &mut TestAppContext) {
            let (cx, _, rendered, _) = setup(cx);
            draw(cx, &rendered);
            cx.update(|window, _| window.refresh());
            assert_eq!(draw(cx, &rendered), [0, 1, 2, 3, 4]);
        }
    }

    #[gpui::test]
    fn test_reset_after_paint_before_scroll(cx: &mut TestAppContext) {
        use crate::{
            AppContext, Context, Element, IntoElement, ListState, Render, Styled, Window, div,
            list, point, px, size,
        };

        let cx = cx.add_empty_window();

        let state = ListState::new(5, crate::ListAlignment::Top, px(10.));

        // Ensure that the list is scrolled to the top
        state.scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });

        struct TestView(ListState);
        impl Render for TestView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                list(self.0.clone(), |_, _, _| {
                    div().h(px(10.)).w_full().into_any()
                })
                .w_full()
                .h_full()
            }
        }

        // Paint
        cx.draw(point(px(0.), px(0.)), size(px(100.), px(20.)), |_, cx| {
            cx.new(|_| TestView(state.clone()))
        });

        // Reset
        state.reset(5);

        // And then receive a scroll event _before_ the next paint
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(1.), px(1.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-500.))),
            ..Default::default()
        });

        // Scroll position should stay at the top of the list
        assert_eq!(state.logical_scroll_top().item_ix, 0);
        assert_eq!(state.logical_scroll_top().offset_in_item, px(0.));
    }

    #[gpui::test]
    fn test_scroll_by_positive_and_negative_distance(cx: &mut TestAppContext) {
        use crate::{
            AppContext, Context, Element, IntoElement, ListState, Render, Styled, Window, div,
            list, point, px, size,
        };

        let cx = cx.add_empty_window();

        let state = ListState::new(5, crate::ListAlignment::Top, px(10.));

        struct TestView(ListState);
        impl Render for TestView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                list(self.0.clone(), |_, _, _| {
                    div().h(px(20.)).w_full().into_any()
                })
                .w_full()
                .h_full()
            }
        }

        // Paint
        cx.draw(point(px(0.), px(0.)), size(px(100.), px(100.)), |_, cx| {
            cx.new(|_| TestView(state.clone()))
        });

        // Test positive distance: start at item 1, move down 30px
        state.scroll_by(px(30.));

        // Should move to item 2
        let offset = state.logical_scroll_top();
        assert_eq!(offset.item_ix, 1);
        assert_eq!(offset.offset_in_item, px(10.));

        // Test negative distance: start at item 2, move up 30px
        state.scroll_by(px(-30.));

        // Should move back to item 1
        let offset = state.logical_scroll_top();
        assert_eq!(offset.item_ix, 0);
        assert_eq!(offset.offset_in_item, px(0.));

        // Test zero distance
        state.scroll_by(px(0.));
        let offset = state.logical_scroll_top();
        assert_eq!(offset.item_ix, 0);
        assert_eq!(offset.offset_in_item, px(0.));
    }
}
