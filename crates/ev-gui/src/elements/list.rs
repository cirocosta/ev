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
    FocusHandle, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, IntoElement,
    Overflow, Pixels, Point, ScrollWheelEvent, Size, Style, StyleRefinement, Styled, Window, point,
    px, size,
};
use collections::VecDeque;
use refineable::Refineable as _;
use std::{cell::RefCell, ops::Range, rc::Rc};
use sum_tree::{Bias, Dimensions, SumTree};

type RenderItemFn = dyn FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static;

/// Construct a new list element
pub fn list(
    state: ListState,
    render_item: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> List {
    List {
        state,
        render_item: Box::new(render_item),
        style: StyleRefinement::default(),
        sizing_behavior: ListSizingBehavior::default(),
    }
}

/// A list element
pub struct List {
    state: ListState,
    render_item: Box<RenderItemFn>,
    style: StyleRefinement,
    sizing_behavior: ListSizingBehavior,
}

impl List {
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
    autoscroll_generation: u64,
    item_anchor: Option<ItemAnchor>,
    alignment: ListAlignment,
    overdraw: Pixels,
    reset: bool,
    #[allow(clippy::type_complexity)]
    scroll_handler: Option<Box<dyn FnMut(&ListScrollEvent, &mut Window, &mut App)>>,
    scrollbar_drag_start_height: Option<Pixels>,
    measuring_behavior: ListMeasuringBehavior,
}

#[derive(Clone, Copy)]
struct ItemAnchor {
    item_ix: usize,
    top: Pixels,
    viewport: Bounds<Pixels>,
    max_rows: usize,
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
    element: AnyElement,
    size: Size<Pixels>,
}

/// Frame state used by the [List] element after layout.
pub struct ListPrepaintState {
    hitbox: Hitbox,
    layout: LayoutItemsResponse,
}

#[derive(Clone)]
enum ListItem {
    Unmeasured {
        estimated_height: Pixels,
        focus_handle: Option<FocusHandle>,
    },
    Measured {
        size: Size<Pixels>,
        focus_handle: Option<FocusHandle>,
    },
}

impl ListItem {
    fn height(&self) -> Pixels {
        match self {
            Self::Unmeasured {
                estimated_height, ..
            } => *estimated_height,
            Self::Measured { size, .. } => size.height,
        }
    }

    fn size(&self) -> Option<Size<Pixels>> {
        if let ListItem::Measured { size, .. } = self {
            Some(*size)
        } else {
            None
        }
    }

    fn focus_handle(&self) -> Option<FocusHandle> {
        match self {
            ListItem::Unmeasured { focus_handle, .. } | ListItem::Measured { focus_handle, .. } => {
                focus_handle.clone()
            }
        }
    }

    fn contains_focused(&self, window: &Window, cx: &App) -> bool {
        match self {
            ListItem::Unmeasured { focus_handle, .. } | ListItem::Measured { focus_handle, .. } => {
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
            autoscroll_generation: 0,
            item_anchor: None,
            alignment,
            overdraw,
            scroll_handler: None,
            reset: false,
            scrollbar_drag_start_height: None,
            measuring_behavior: ListMeasuringBehavior::default(),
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
            state.item_anchor = None;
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
        let focus_handles: Vec<_> = focus_handles.into_iter().collect();
        let count = focus_handles.len();
        let fallback = state.estimated_item_height();

        if state
            .item_anchor
            .is_some_and(|anchor| old_range.start <= anchor.item_ix)
        {
            // a splice at or above the anchor needs the caller's identity mapping.
            state.item_anchor = None;
        }
        let mut old_items = state.items.cursor::<Count>(());
        let mut new_items = old_items.slice(&Count(old_range.start), Bias::Right);
        let replaced = old_items.slice(&Count(old_range.end), Bias::Right);
        let estimate = if count > 0 && replaced.summary().height > px(0.) {
            replaced.summary().height / count as f32
        } else {
            fallback
        };
        let mut previous = replaced.iter();

        new_items.extend(
            focus_handles.into_iter().map(|focus_handle| {
                // invalidation forgets exact sizes, not the geometry used by pending input.
                let height = if old_range.len() == count {
                    previous.next().map_or(estimate, ListItem::height)
                } else {
                    estimate
                };
                ListItem::Unmeasured {
                    estimated_height: if height > px(0.) { height } else { fallback },
                    focus_handle,
                }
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
                *item_ix = *item_ix - old_range.len() + count;
            }
        }
    }

    /// The retained item awaiting a passive layout correction, if any.
    pub fn scroll_anchor_item(&self) -> Option<usize> {
        self.0.borrow().item_anchor.map(|anchor| anchor.item_ix)
    }

    /// Cancel a passive correction when input is handled by a nested element.
    pub fn cancel_scroll_anchor(&self) {
        self.0.borrow_mut().item_anchor = None;
    }

    /// Replace items while preserving a retained item's top on screen.
    ///
    /// The caller maps the same item from `old_item` to `new_item` and may restore
    /// a retained logical `top`. Only a previously visible item top is anchored;
    /// reading inside an item that fills the viewport keeps the ordinary offset.
    /// Use this for passive updates, never explicit disclosure or navigation.
    pub fn splice_preserving_item_top(
        &self,
        old_range: Range<usize>,
        count: usize,
        old_item: usize,
        new_item: usize,
        top: Option<ListOffset>,
    ) {
        let old_top = self.logical_scroll_top();
        let anchor = self
            .0
            .borrow()
            .item_anchor
            .filter(|a| a.item_ix == old_item)
            .or_else(|| {
                let bounds = self.bounds_for_item(old_item)?;
                let viewport = self.viewport_bounds();
                (bounds.top() >= viewport.top() && bounds.top() < viewport.bottom()).then_some(
                    ItemAnchor {
                        item_ix: old_item,
                        top: bounds.top(),
                        viewport,
                        max_rows: old_item.saturating_sub(old_top.item_ix),
                    },
                )
            });
        self.splice(old_range, count);
        if let Some(top) = top {
            self.scroll_to(top);
        }
        let new_top = self.logical_scroll_top();
        // an insertion must not turn a visible correction into an unbounded layout.
        self.0.borrow_mut().item_anchor = anchor
            .filter(|a| new_item >= new_top.item_ix && new_item - new_top.item_ix <= a.max_rows)
            .map(|anchor| ItemAnchor {
                item_ix: new_item,
                ..anchor
            });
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

    /// The number of descendant autoscroll requests honored during prepaint.
    /// Ordinary layout clamping does not advance this generation.
    pub fn autoscroll_generation(&self) -> u64 {
        self.0.borrow().autoscroll_generation
    }

    /// Scroll the list by the given offset
    pub fn scroll_by(&self, distance: Pixels) {
        if distance == px(0.) {
            return;
        }

        let current_offset = self.logical_scroll_top();
        let state = &mut *self.0.borrow_mut();
        state.item_anchor = None;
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
        state.item_anchor = None;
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

        state.item_anchor = None;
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
        state.item_anchor = None;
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
    fn estimated_item_height(&self) -> Pixels {
        let summary = self.items.summary();
        if summary.height > px(0.) {
            summary.height / summary.count as f32
        } else {
            // an empty list starts with one line per row until layout measures it.
            px(20.)
        }
    }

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
        if self.reset || delta.y == px(0.) {
            return;
        }

        let padding = self.last_padding.unwrap_or_default();
        let scroll_max =
            (self.items.summary().height + padding.top + padding.bottom - height).max(px(0.));
        let current_scroll_top = self.scroll_top(scroll_top).max(px(0.)).min(scroll_max);
        let new_scroll_top = (current_scroll_top - delta.y).max(px(0.)).min(scroll_max);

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

        let top = self.logical_scroll_top();
        self.item_anchor = self.item_anchor.and_then(|mut anchor| {
            anchor.top += current_scroll_top - new_scroll_top;
            (anchor.top >= anchor.viewport.top()
                && anchor.top < anchor.viewport.bottom()
                && anchor.item_ix >= top.item_ix
                && anchor.item_ix - top.item_ix <= anchor.max_rows)
                .then_some(anchor)
        });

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

    fn layout_items(
        &mut self,
        available_width: Option<Pixels>,
        available_height: Pixels,
        padding: &Edges<Pixels>,
        render_item: &mut RenderItemFn,
        window: &mut Window,
        cx: &mut App,
    ) -> LayoutItemsResponse {
        let old_items = self.items.clone();
        let mut measured_items = VecDeque::new();
        let mut measurements_changed = false;
        let mut item_layouts = VecDeque::new();
        let mut rendered_height = padding.top;
        let mut max_item_width = px(0.);
        let mut scroll_top = self.logical_scroll_top();
        let reading_anchor = self.item_anchor.take();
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
            let through_anchor =
                reading_anchor.is_some_and(|a| scroll_top.item_ix + ix <= a.item_ix);
            if visible_height >= available_height + self.overdraw && !through_anchor {
                break;
            }

            // Use the previously cached height and focus handle if available
            let mut size = item.size();

            // If we're within the visible area or the height wasn't cached, render and measure the item's element
            if visible_height < available_height || size.is_none() || through_anchor {
                let item_index = scroll_top.item_ix + ix;
                let mut element = render_item(item_index, window, cx);
                let element_size = element.layout_as_root(available_item_space, window, cx);
                size = Some(element_size);
                if visible_height < available_height || through_anchor {
                    item_layouts.push_back(ItemLayout {
                        index: item_index,
                        element,
                        size: element_size,
                    });
                    if item.contains_focused(window, cx) {
                        rendered_focused_item = true;
                    }
                }
            }

            let size = size.unwrap();
            if let Some(anchor) = reading_anchor.filter(|a| a.item_ix == scroll_top.item_ix + ix) {
                // account for all changed heights above this edge in the existing pass.
                scroll_top.offset_in_item =
                    (rendered_height - padding.top - (anchor.top - anchor.viewport.top()))
                        .max(px(0.));
                self.logical_scroll_top = Some(scroll_top);
            }
            rendered_height += size.height;
            max_item_width = max_item_width.max(size.width);
            measurements_changed |= item.size() != Some(size);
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
                    measurements_changed |= item.size() != Some(element_size);
                    measured_items.push_front(ListItem::Measured {
                        size: element_size,
                        focus_handle,
                    });
                    item_layouts.push_front(ItemLayout {
                        index: item_index,
                        element,
                        size: element_size,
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
                measurements_changed |= item.size() != Some(size);
                measured_items.push_front(ListItem::Measured {
                    size,
                    focus_handle: item.focus_handle(),
                });
            } else {
                break;
            }
        }

        // each replacement keeps its original focus handle; only size can change.
        if measurements_changed {
            let measured_range = cursor.start().0..(cursor.start().0 + measured_items.len());
            let mut cursor = old_items.cursor::<Count>(());
            let mut new_items = cursor.slice(&Count(measured_range.start), Bias::Right);
            new_items.extend(measured_items, ());
            cursor.seek(&Count(measured_range.end), Bias::Right);
            new_items.append(cursor.suffix(), ());
            self.items = new_items;
        }
        if reading_anchor.is_some() && self.logical_scroll_top.is_some() {
            let offset = self.scroll_top(&scroll_top);
            let (start, _, _) =
                self.items
                    .find::<ListItemSummary, _>((), &Height(offset), Bias::Right);
            self.logical_scroll_top = Some(ListOffset {
                item_ix: start.count,
                offset_in_item: offset - start.height,
            });
        }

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
                        element,
                        size,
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
        window: &mut Window,
        cx: &mut App,
    ) -> Result<LayoutItemsResponse, ListOffset> {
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
                window,
                cx,
            );

            // Avoid honoring autoscroll requests from elements other than our children.
            window.take_autoscroll();

            // Only paint the visible items, if there is actually any space for them (taking padding into account)
            if bounds.size.height > padding.top + padding.bottom {
                let mut item_origin = bounds.origin + Point::new(px(0.), padding.top);
                item_origin.y -= layout_response.scroll_top.offset_in_item;
                for item in &mut layout_response.item_layouts {
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        item.element.prepaint_at(item_origin, window, cx);
                    });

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
        self.item_anchor = None;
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
#[derive(Debug, Clone, Copy, Default)]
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
        if state
            .item_anchor
            .is_some_and(|anchor| anchor.viewport != bounds)
        {
            state.item_anchor = None;
        }

        let mut style = Style::default();
        style.refine(&self.style);

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        // If the width of the list has changed, invalidate all cached item heights
        if state
            .last_layout_bounds
            .is_none_or(|last_bounds| last_bounds.size.width != bounds.size.width)
        {
            let fallback = state.estimated_item_height();
            let new_items = SumTree::from_iter(
                state.items.iter().map(|item| ListItem::Unmeasured {
                    estimated_height: if item.height() > px(0.) {
                        item.height()
                    } else {
                        fallback
                    },
                    focus_handle: item.focus_handle(),
                }),
                (),
            );

            state.items = new_items;
        }

        let padding = style
            .padding
            .to_pixels(bounds.size.into(), window.rem_size());
        if state.last_padding.is_some_and(|old| old != padding) {
            state.item_anchor = None;
        }
        let layout =
            match state.prepaint_items(bounds, padding, true, &mut self.render_item, window, cx) {
                Ok(layout) => layout,
                Err(autoscroll_request) => {
                    state.autoscroll_generation = state.autoscroll_generation.wrapping_add(1);
                    state.logical_scroll_top = Some(autoscroll_request);
                    state
                        .prepaint_items(bounds, padding, false, &mut self.render_item, window, cx)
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
        let current_view = window.current_view();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for item in &mut prepaint.layout.item_layouts {
                item.element.paint(window, cx);
            }
        });

        let list_state = self.state.clone();
        let height = bounds.size.height;
        let hitbox_id = prepaint.hitbox.id;
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox_id.should_handle_scroll(window) {
                let state = &mut *list_state.0.borrow_mut();
                // input can reverse or hit a boundary between paints; keep every delta.
                let scroll_top = state.logical_scroll_top();
                state.scroll(
                    &scroll_top,
                    height,
                    event.delta.pixel_delta(px(20.)),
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
            ListItem::Unmeasured {
                estimated_height,
                focus_handle,
            } => ListItemSummary {
                count: 1,
                height: *estimated_height,
                has_focus_handles: focus_handle.is_some(),
            },
            ListItem::Measured {
                size, focus_handle, ..
            } => ListItemSummary {
                count: 1,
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

    use crate::{
        Context, InteractiveElement, IntoElement, Render, Styled, Window, div, list, point, px,
        size,
    };
    use std::{cell::Cell, rc::Rc};

    struct ResizingTop {
        list: crate::ListState,
        width: crate::Pixels,
        height: Rc<Cell<crate::Pixels>>,
        second: Rc<Cell<crate::Pixels>>,
        measurements: Rc<Cell<usize>>,
    }

    impl Render for ResizingTop {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let height = self.height.clone();
            let second = self.second.clone();
            let measurements = self.measurements.clone();
            list(self.list.clone(), move |ix, _, _| {
                if ix == 0 {
                    measurements.set(measurements.get() + 1);
                }
                div()
                    .h(match ix {
                        0 => height.get(),
                        1 => second.get(),
                        _ => px(20.),
                    })
                    .w_full()
                    .into_any_element()
            })
            .w(self.width)
            .h_full()
            .pt(px(5.))
        }
    }

    fn resizing_top(
        cx: &mut TestAppContext,
        height: f32,
    ) -> (crate::Entity<ResizingTop>, &mut crate::VisualTestContext) {
        let (view, cx) = cx.add_window_view(|_, _| ResizingTop {
            list: crate::ListState::new(20, crate::ListAlignment::Top, px(0.)),
            width: px(100.),
            height: Rc::new(Cell::new(px(height))),
            second: Rc::new(Cell::new(px(20.))),
            measurements: Rc::new(Cell::new(0)),
        });
        cx.simulate_resize(size(px(100.), px(100.)));
        view.update(cx, |v, _| {
            v.list.scroll_to(crate::ListOffset {
                item_ix: 0,
                offset_in_item: px(10.),
            })
        });
        cx.update(|window, cx| window.draw(cx).clear());
        (view, cx)
    }

    fn resize_top(
        view: &crate::Entity<ResizingTop>,
        cx: &mut crate::VisualTestContext,
        height: f32,
    ) {
        view.update(cx, |v, cx| {
            v.height.set(px(height));
            v.list
                .splice_preserving_item_top(0..1, 1, 1, 1, Some(v.list.logical_scroll_top()));
            cx.notify();
        });
    }

    struct MeasurementList {
        state: crate::ListState,
        changed_item: usize,
        height: Rc<Cell<crate::Pixels>>,
        renders: Rc<Cell<usize>>,
        focus: crate::FocusHandle,
        base_height: crate::Pixels,
        zero_every: Option<usize>,
    }

    impl Render for MeasurementList {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let changed_item = self.changed_item;
            let height = self.height.clone();
            let renders = self.renders.clone();
            let focus = self.focus.clone();
            let base_height = self.base_height;
            let zero_every = self.zero_every;
            list(self.state.clone(), move |ix, _, _| {
                renders.set(renders.get() + 1);
                let row = div()
                    .h(if ix == changed_item {
                        height.get()
                    } else if zero_every.is_some_and(|period| ix % period == 0) {
                        px(0.)
                    } else {
                        base_height
                    })
                    .w_full();
                if ix == changed_item {
                    row.track_focus(&focus).into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .size_full()
        }
    }

    fn assert_unchanged_measurements(alignment: crate::ListAlignment, cx: &mut TestAppContext) {
        let changed_item = if alignment == crate::ListAlignment::Top {
            5
        } else {
            19
        };
        let (view, cx) = cx.add_window_view(|_, cx| {
            let focus = cx.focus_handle();
            let state = crate::ListState::new(20, alignment, px(40.));
            state.splice_focusable(
                0..20,
                (0..20).map(|ix| (ix == changed_item).then(|| focus.clone())),
            );
            MeasurementList {
                state,
                changed_item,
                height: Rc::new(Cell::new(px(20.))),
                renders: Rc::new(Cell::new(0)),
                focus,
                base_height: px(20.),
                zero_every: None,
            }
        });
        cx.simulate_resize(size(px(100.), px(100.)));
        // the initial maximized-window draw can clamp the requested scroll top.
        if alignment == crate::ListAlignment::Top {
            view.update(cx, |v, _| {
                v.state.scroll_to(crate::ListOffset {
                    item_ix: 5,
                    offset_in_item: px(0.),
                });
            });
        }
        cx.update(|window, cx| {
            view.read_with(cx, |v, _| v.focus.focus(window));
            window.refresh();
            window.draw(cx).clear();

            let (state, before, renders, count) = view.read_with(cx, |v, _| {
                (
                    v.state.clone(),
                    v.state.0.borrow().items.clone(),
                    v.renders.clone(),
                    v.renders.get(),
                )
            });
            let scroll_top = state.logical_scroll_top();
            if alignment == crate::ListAlignment::Top {
                assert_eq!(scroll_top.item_ix, changed_item);
                let item = state.bounds_for_item(changed_item).unwrap();
                let viewport = state.viewport_bounds();
                assert!(item.top() < viewport.bottom() && item.bottom() > viewport.top());
            }
            window.refresh();
            window.draw(cx).clear();
            assert!(renders.get() > count, "visible rows still render fresh");
            assert!(std::ptr::eq(
                before.summary(),
                state.0.borrow().items.summary()
            ));
            let after = state.logical_scroll_top();
            assert_eq!(after.item_ix, scroll_top.item_ix);
            assert_eq!(after.offset_in_item, scroll_top.offset_in_item);
            view.read_with(cx, |v, _| assert!(v.focus.is_focused(window)));

            view.update(cx, |v, cx| {
                v.height.set(px(35.));
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear();
            let inner = state.0.borrow();
            let mut cursor = inner.items.cursor::<super::Count>(());
            cursor.seek(&super::Count(changed_item), sum_tree::Bias::Right);
            assert_eq!(
                cursor.item().unwrap().size().unwrap().height,
                px(35.),
                "{alignment:?}: scroll={:?}, requested={:?}, renders={}",
                inner.logical_scroll_top(),
                view.read_with(cx, |v, _| v.height.get()),
                renders.get(),
            );
            assert!(!std::ptr::eq(before.summary(), inner.items.summary()));
            assert!(
                cursor.item().unwrap().focus_handle()
                    == view.read_with(cx, |v, _| Some(v.focus.clone()))
            );
            view.read_with(cx, |v, _| assert!(v.focus.is_focused(window)));
        });
    }

    #[gpui::test]
    fn unchanged_measurements_keep_tree_and_render_visible_rows(cx: &mut TestAppContext) {
        assert_unchanged_measurements(crate::ListAlignment::Top, cx);
        assert_unchanged_measurements(crate::ListAlignment::Bottom, cx);
    }

    #[gpui::test]
    fn unchanged_fractional_and_zero_heights_keep_bounds_across_tree_nodes(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let focus = cx.focus_handle();
            let state =
                crate::ListState::new(1_000, crate::ListAlignment::Top, px(5.5)).measure_all();
            state.splice_focusable(
                0..1_000,
                (0..1_000).map(|ix| (ix == 501).then(|| focus.clone())),
            );
            MeasurementList {
                state,
                changed_item: 501,
                height: Rc::new(Cell::new(px(0.5))),
                renders: Rc::new(Cell::new(0)),
                focus,
                base_height: px(0.5),
                zero_every: Some(5),
            }
        });
        cx.simulate_resize(size(px(100.), px(37.5)));
        view.update(cx, |v, _| {
            v.state.0.borrow_mut().measuring_behavior.reset();
            v.state.scroll_to(crate::ListOffset {
                item_ix: 500,
                offset_in_item: px(0.25),
            });
        });
        cx.update(|window, cx| {
            view.read_with(cx, |v, _| v.focus.focus(window));
            window.refresh();
            window.draw(cx).clear();
            let (state, before, renders) = view.read_with(cx, |v, _| {
                (
                    v.state.clone(),
                    v.state.0.borrow().items.clone(),
                    v.renders.clone(),
                )
            });
            assert_eq!(before.summary().count, 1_000);
            assert_eq!(
                before.iter().filter(|item| item.size().is_some()).count(),
                1_000,
            );
            assert!(
                before
                    .iter()
                    .any(|item| item.size().unwrap().height == px(0.))
            );
            assert!(
                before
                    .iter()
                    .any(|item| item.size().unwrap().height == px(0.5))
            );
            let bounds: Vec<_> = (500..620).map(|ix| state.bounds_for_item(ix)).collect();
            let scroll = state.logical_scroll_top();
            assert_eq!(scroll.item_ix, 500);
            assert_eq!(scroll.offset_in_item, px(0.25));
            let target = state.bounds_for_item(501).unwrap();
            let viewport = state.viewport_bounds();
            assert!(target.top() < viewport.bottom() && target.bottom() > viewport.top());
            let scrollbar = state.scroll_px_offset_for_scrollbar();

            for _ in 0..3 {
                let count = renders.get();
                window.refresh();
                window.draw(cx).clear();
                assert!(renders.get() > count);
                assert!(std::ptr::eq(
                    before.summary(),
                    state.0.borrow().items.summary()
                ));
                assert_eq!(
                    (500..620)
                        .map(|ix| state.bounds_for_item(ix))
                        .collect::<Vec<_>>(),
                    bounds,
                );
                let after = state.logical_scroll_top();
                assert_eq!(after.item_ix, scroll.item_ix);
                assert_eq!(after.offset_in_item, scroll.offset_in_item);
                assert_eq!(state.scroll_px_offset_for_scrollbar(), scrollbar);
                view.read_with(cx, |v, _| assert!(v.focus.is_focused(window)));
            }

            let next_top = state.bounds_for_item(502).unwrap().top();
            view.update(cx, |v, cx| {
                v.height.set(px(1.5));
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear();
            assert!(!std::ptr::eq(
                before.summary(),
                state.0.borrow().items.summary()
            ));
            assert_eq!(state.bounds_for_item(501).unwrap().size.height, px(1.5));
            assert_eq!(state.bounds_for_item(502).unwrap().top(), next_top + px(1.));
            view.read_with(cx, |v, _| assert!(v.focus.is_focused(window)));
        });
    }

    #[gpui::test]
    fn passive_growth_coalesces_before_one_layout_pass(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 40.);
        cx.update(|window, cx| {
            let (state, count, before) = view.update(cx, |v, _| {
                let state = v.list.clone();
                let before = state.bounds_for_item(2).unwrap().top();
                v.height.set(px(60.));
                state.splice_preserving_item_top(0..1, 1, 2, 2, None);
                v.second.set(px(140.));
                state.splice_preserving_item_top(1..2, 1, 2, 2, None);
                state.splice(3..3, 1);
                (state, v.measurements.clone(), before)
            });
            let measurements = count.get();
            window.refresh();
            window.draw(cx).clear();
            assert_eq!(state.bounds_for_item(2).unwrap().top(), before);
            assert_eq!(
                count.get(),
                measurements + 1,
                "one measurement, not a corrective pass"
            );
            assert!(state.scroll_anchor_item().is_none());
        });
    }

    #[gpui::test]
    fn passive_anchor_drops_insertions_beyond_original_visible_span(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 40.);
        view.update(cx, |v, _| {
            v.list
                .splice_preserving_item_top(0..1, 10_000, 2, 10_001, None);
            assert!(v.list.scroll_anchor_item().is_none());
        });
    }

    #[gpui::test]
    fn passive_anchor_survives_another_splice_above_scroll_top(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 40.);
        cx.update(|window, cx| {
            let state = view.update(cx, |v, _| {
                v.list.scroll_to(crate::ListOffset {
                    item_ix: 1,
                    offset_in_item: px(5.),
                });
                v.list.clone()
            });
            window.refresh();
            window.draw(cx).clear();
            let before = state.bounds_for_item(2).unwrap().top();
            view.update(cx, |v, _| {
                v.second.set(px(60.));
                state.splice_preserving_item_top(1..2, 1, 2, 2, Some(state.logical_scroll_top()));
                v.height.set(px(80.));
                state.splice_preserving_item_top(0..1, 1, 2, 2, None);
            });
            window.refresh();
            window.draw(cx).clear();
            assert_eq!(state.bounds_for_item(2).unwrap().top(), before);
        });
    }

    #[gpui::test]
    fn passive_anchor_yields_to_changed_viewport(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 40.);
        view.update(cx, |v, cx| {
            v.height.set(px(80.));
            v.list
                .splice_preserving_item_top(0..1, 1, 1, 1, Some(v.list.logical_scroll_top()));
            v.width = px(120.);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        view.read_with(cx, |v, _| {
            assert!(v.list.scroll_anchor_item().is_none());
            assert_eq!(v.list.logical_scroll_top().offset_in_item, px(10.));
        });
    }

    #[gpui::test]
    fn passive_top_shrink_clamps_without_repeated_corrections(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 40.);
        resize_top(&view, cx, 20.);
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear());
        }
        view.read_with(cx, |v, _| {
            assert_eq!(v.list.logical_scroll_top().offset_in_item, px(0.));
            assert_eq!(v.list.bounds_for_item(1).unwrap().top(), px(20.));
            assert!(v.list.0.borrow().item_anchor.is_none());
        });
    }

    #[gpui::test]
    fn passive_growth_keeps_offset_inside_viewport_filling_item(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 140.);
        resize_top(&view, cx, 200.);
        cx.update(|window, cx| window.draw(cx).clear());
        view.read_with(cx, |v, _| {
            assert_eq!(v.list.logical_scroll_top().offset_in_item, px(10.))
        });
    }

    #[gpui::test]
    fn passive_top_correction_yields_to_navigation(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 40.);
        resize_top(&view, cx, 80.);
        view.update(cx, |v, _| {
            v.list.scroll_to(crate::ListOffset {
                item_ix: 0,
                offset_in_item: px(15.),
            })
        });
        cx.update(|window, cx| window.draw(cx).clear());
        view.read_with(cx, |v, _| {
            assert_eq!(v.list.logical_scroll_top().offset_in_item, px(15.))
        });
    }

    #[gpui::test]
    fn passive_top_correction_combines_with_wheel_before_paint(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 40.);
        let before = view.read_with(cx, |v, _| v.list.bounds_for_item(1).unwrap().top());
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.height.set(px(80.));
                v.list
                    .splice_preserving_item_top(0..1, 1, 1, 1, Some(v.list.logical_scroll_top()));
                cx.notify();
            });
            window.dispatch_event(
                crate::PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: point(px(1.), px(1.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-5.))),
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear();
        });
        view.read_with(cx, |v, _| {
            assert_eq!(v.list.bounds_for_item(1).unwrap().top(), before - px(5.));
        });
    }

    struct FixedRows(crate::ListState);

    impl Render for FixedRows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            list(self.0.clone(), |_, _, _| {
                div().h(px(100.)).w_full().into_any_element()
            })
            .size_full()
        }
    }

    fn fixed_rows(cx: &mut TestAppContext) -> (crate::ListState, &mut crate::VisualTestContext) {
        let state = crate::ListState::new(2, crate::ListAlignment::Top, px(400.));
        let (_, cx) = cx.add_window_view(|_, _| FixedRows(state.clone()));
        cx.simulate_resize(size(px(100.), px(100.)));
        state.scroll_to(crate::ListOffset {
            item_ix: 0,
            offset_in_item: px(50.),
        });
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        (state, cx)
    }

    #[gpui::test]
    fn wheel_after_invalidation_moves_only_by_its_delta(cx: &mut TestAppContext) {
        let (state, cx) = fixed_rows(cx);
        state.splice(1..2, 1);
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(50.), px(50.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(10.))),
            ..Default::default()
        });
        assert_eq!(state.logical_scroll_top().item_ix, 0);
        assert_eq!(state.logical_scroll_top().offset_in_item, px(40.));
    }

    #[gpui::test]
    fn horizontal_wheel_after_invalidation_keeps_vertical_position(cx: &mut TestAppContext) {
        let (state, cx) = fixed_rows(cx);
        state.splice(1..2, 1);
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(50.), px(50.)),
            delta: ScrollDelta::Pixels(point(px(10.), px(0.))),
            ..Default::default()
        });
        assert_eq!(state.logical_scroll_top().item_ix, 0);
        assert_eq!(state.logical_scroll_top().offset_in_item, px(50.));
    }

    #[gpui::test]
    fn wheel_does_not_skip_a_cold_inserted_row(cx: &mut TestAppContext) {
        let (state, cx) = fixed_rows(cx);
        state.splice(0..0, 1);
        state.scroll_to(crate::ListOffset::default());
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(50.), px(50.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-10.))),
            ..Default::default()
        });
        assert_eq!(state.logical_scroll_top().item_ix, 0);
        assert_eq!(state.logical_scroll_top().offset_in_item, px(10.));
    }

    #[gpui::test]
    fn count_changing_splice_retains_estimated_scroll_extent(cx: &mut TestAppContext) {
        let (state, cx) = fixed_rows(cx);
        state.splice(1..2, 3);
        assert!((state.0.borrow().items.summary().height - px(200.)).abs() < px(0.001));
        cx.simulate_events([crate::PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: point(px(50.), px(50.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(10.))),
            ..Default::default()
        })]);
        assert_eq!(state.logical_scroll_top().item_ix, 0);
        assert_eq!(state.logical_scroll_top().offset_in_item, px(40.));
    }

    #[gpui::test]
    fn invalidated_zero_height_row_receives_a_scrollable_estimate(cx: &mut TestAppContext) {
        let (view, cx) = resizing_top(cx, 0.);
        cx.update(|window, cx| {
            view.update(cx, |v, _| {
                assert_eq!(
                    v.list
                        .0
                        .borrow()
                        .items
                        .iter()
                        .next()
                        .unwrap()
                        .size()
                        .unwrap()
                        .height,
                    px(0.)
                );
                v.height.set(px(100.));
                v.list.splice(0..1, 1);
                v.list.scroll_to(crate::ListOffset::default());
            });
            window.dispatch_event(
                crate::PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: point(px(1.), px(1.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-10.))),
                    ..Default::default()
                }),
                cx,
            );
            view.read_with(cx, |v, _| {
                assert_eq!(v.list.logical_scroll_top().item_ix, 0);
                assert_eq!(v.list.logical_scroll_top().offset_in_item, px(10.));
            });
        });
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

    fn assert_wheel_burst(cx: &mut TestAppContext, deltas: &[f32], expected: f32) {
        assert_wheel_burst_with_alignment(cx, deltas, expected, crate::ListAlignment::Top);
    }

    fn assert_wheel_burst_with_alignment(
        cx: &mut TestAppContext,
        deltas: &[f32],
        expected: f32,
        alignment: crate::ListAlignment,
    ) {
        use crate::{
            AppContext, Context, IntoElement, ListState, Render, Styled, Window, div, list, point,
            px, size,
        };

        let cx = cx.add_empty_window();
        let state = ListState::new(100, alignment, px(10.)).measure_all();
        if alignment == crate::ListAlignment::Top {
            state.scroll_to(gpui::ListOffset {
                item_ix: 50,
                offset_in_item: px(0.),
            });
        }
        struct TestView(ListState);
        impl Render for TestView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                list(self.0.clone(), |_, _, _| {
                    div().h(px(20.)).w_full().into_any_element()
                })
                .size_full()
            }
        }
        cx.draw(point(px(0.), px(0.)), size(px(100.), px(100.)), |_, cx| {
            cx.new(|_| TestView(state.clone()))
        });
        cx.simulate_events(deltas.iter().map(|delta| {
            gpui::PlatformInput::ScrollWheel(ScrollWheelEvent {
                position: point(px(1.), px(1.)),
                delta: ScrollDelta::Pixels(point(px(0.), px(*delta))),
                ..Default::default()
            })
        }));
        let top = state.logical_scroll_top();
        assert_eq!(
            px(top.item_ix as f32 * 20.) + top.offset_in_item,
            px(expected)
        );
    }

    #[gpui::test]
    fn wheel_reversal_uses_current_position_before_repaint(cx: &mut TestAppContext) {
        assert_wheel_burst(cx, &[100., -10.], 910.);
        assert_wheel_burst(cx, &[-100., 10.], 1090.);
    }

    #[gpui::test]
    fn wheel_bursts_accumulate_same_direction_before_repaint(cx: &mut TestAppContext) {
        assert_wheel_burst(cx, &[30., 20.], 950.);
        assert_wheel_burst(cx, &[-30., -20.], 1050.);
    }

    #[gpui::test]
    fn wheel_reversal_uses_clamped_position_before_repaint(cx: &mut TestAppContext) {
        assert_wheel_burst(cx, &[10000., -10.], 10.);
        assert_wheel_burst(cx, &[-10000., 10.], 1890.);
    }

    #[gpui::test]
    fn wheel_leaves_bottom_alignment_before_repaint(cx: &mut TestAppContext) {
        assert_wheel_burst_with_alignment(cx, &[10.], 1890., crate::ListAlignment::Bottom);
        assert_wheel_burst_with_alignment(cx, &[-100., 10.], 1890., crate::ListAlignment::Bottom);
    }

    #[gpui::test]
    fn zero_wheel_delta_preserves_prior_movement_before_repaint(cx: &mut TestAppContext) {
        assert_wheel_burst(cx, &[100., 0.], 900.);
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
