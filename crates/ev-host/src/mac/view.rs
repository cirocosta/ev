//! `EvView`: the layer-hosting `NSView` that receives a window's input.
//!
//! Contract: the view turns `AppKit` callbacks into [`Event`]s and posts
//! them; it never calls the handler directly and keeps all state in
//! `WindowShared`. Positions are logical pixels from the top-left: the
//! view is flipped, so `AppKit` converts for us. Keys and text go through
//! `input`.

use std::path::PathBuf;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{
    NSAppearanceCustomization, NSDragOperation, NSDraggingDestination, NSDraggingInfo, NSEvent,
    NSEventPhase, NSPasteboard, NSPasteboardTypeFileURL, NSTextInputClient, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSViewLayerContentsPlacement, NSViewLayerContentsRedrawPolicy,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSAttributedStringKey, NSObjectProtocol, NSPoint, NSRange,
    NSRangePointer, NSRect, NSSize, NSString, NSUInteger, NSURL,
};
use objc2_quartz_core::CATransaction;

use super::host::appearance_of;
use super::window::WindowShared;
use super::{cursor, input};
use crate::{Button, Event, Pointer, PointerKind, Scroll, ScrollPhase, ScrollUnit};

define_class!(
    // SAFETY: NSView's subclassing requirements are met: the overrides below
    // call super where AppKit requires it, and the class has no Drop.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Rc<WindowShared>]
    #[name = "EvHostView"]
    pub(super) struct EvView;

    impl EvView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        // top-left origin, so view coordinates are the handler's.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: forwards to NSView's own implementation, same arguments.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.sync_layer();
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn did_change_backing(&self) {
            // SAFETY: forwards to NSView's own implementation.
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.sync_layer();
        }

        // presentsWithTransaction keeps the layer and the window edge in
        // step while AppKit tracks the resize in its own run loop mode.
        #[unsafe(method(viewWillStartLiveResize))]
        fn will_start_live_resize(&self) {
            // SAFETY: forwards to NSView's own implementation.
            let _: () = unsafe { msg_send![super(self), viewWillStartLiveResize] };
            self.ivars().layer.setPresentsWithTransaction(true);
        }

        #[unsafe(method(viewDidEndLiveResize))]
        fn did_end_live_resize(&self) {
            // SAFETY: forwards to NSView's own implementation.
            let _: () = unsafe { msg_send![super(self), viewDidEndLiveResize] };
            self.ivars().layer.setPresentsWithTransaction(false);
            self.ivars().request_frame(false);
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn did_change_appearance(&self) {
            let appearance = appearance_of(&self.effectiveAppearance());
            self.ivars().post(Event::Appearance(appearance));
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            let shape = cursor::ns_cursor(self.ivars().cursor.get());
            self.addCursorRect_cursor(self.bounds(), &shape);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.button(event, PointerKind::Down, Some(Button::Left));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.button(event, PointerKind::Up, Some(Button::Left));
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.button(event, PointerKind::Down, Some(Button::Right));
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.button(event, PointerKind::Up, Some(Button::Right));
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            self.button(event, PointerKind::Down, Some(other_button(event)));
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            self.button(event, PointerKind::Up, Some(other_button(event)));
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            self.pointer(event, PointerKind::Moved, None, 0);
        }

        // a drag is a move with the button held.
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.pointer(event, PointerKind::Moved, Some(Button::Left), 0);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.pointer(event, PointerKind::Moved, Some(Button::Right), 0);
        }

        #[unsafe(method(otherMouseDragged:))]
        fn other_mouse_dragged(&self, event: &NSEvent) {
            self.pointer(event, PointerKind::Moved, Some(other_button(event)), 0);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            let shared = self.ivars();
            if shared.cursor.get() == crate::Cursor::Hidden {
                cursor::apply(crate::Cursor::Hidden, &shared.cursor_hidden);
            }
            self.pointer(event, PointerKind::Entered, None, 0);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &NSEvent) {
            cursor::release(&self.ivars().cursor_hidden);
            self.pointer(event, PointerKind::Left, None, 0);
        }

        // every delta is delivered; nothing is coalesced here.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let precise = event.hasPreciseScrollingDeltas();
            let scroll = Scroll {
                delta: (to_f32(event.scrollingDeltaX()), to_f32(event.scrollingDeltaY())),
                unit: if precise { ScrollUnit::Pixels } else { ScrollUnit::Lines },
                phase: scroll_phase(event.phase(), event.momentumPhase()),
                position: self.position(event),
                modifiers: input::modifiers(event.modifierFlags()),
            };
            self.ivars().post(Event::Scroll(scroll));
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            input::key_down(self, event);
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            input::key_up(self.ivars(), event);
        }

        #[unsafe(method(flagsChanged:))]
        fn flags_changed(&self, event: &NSEvent) {
            input::flags_changed(self.ivars(), event);
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, event: &NSEvent) -> bool {
            input::key_equivalent(self, event)
        }
    }

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for EvView {}

    // SAFETY: the signatures match the NSTextInputClient ones.
    unsafe impl NSTextInputClient for EvView {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, string: &objc2::runtime::AnyObject, range: NSRange) {
            input::insert_text(self.ivars(), &input::string_of(string), range);
        }

        #[unsafe(method(doCommandBySelector:))]
        fn do_command_by_selector(&self, _selector: objc2::runtime::Sel) {
            // not consumed: the key then arrives as a `Key` event. Handling
            // it here keeps AppKit from beeping.
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked_text(
            &self,
            string: &objc2::runtime::AnyObject,
            selected: NSRange,
            _replacement: NSRange,
        ) {
            input::set_marked_text(self.ivars(), input::string_of(string), selected);
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            input::unmark_text(self.ivars());
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            input::selected_range(self.ivars())
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            input::marked_range(self.ivars())
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked_text(&self) -> bool {
            self.ivars().marked.borrow().is_some()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn attributed_substring(
            &self,
            range: NSRange,
            actual: NSRangePointer,
        ) -> Option<Retained<NSAttributedString>> {
            input::substring(self.ivars(), range, actual)
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect(&self, range: NSRange, actual: NSRangePointer) -> NSRect {
            input::caret_rect(self, range, actual)
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn character_index(&self, _point: NSPoint) -> NSUInteger {
            // the host does not lay out text; no index answers "not found".
            objc2_foundation::NSNotFound.cast_unsigned()
        }
    }

    // SAFETY: the signatures match the NSDraggingDestination ones.
    unsafe impl NSDraggingDestination for EvView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let has_files = !dropped_paths(&sender.draggingPasteboard()).is_empty();
            self.ivars().drag_has_files.set(has_files);
            self.hover(sender, has_files)
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            self.hover(sender, self.ivars().drag_has_files.get())
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            if self.ivars().drag_has_files.replace(false) {
                self.ivars().post(Event::FilesLeft);
            }
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            self.ivars().drag_has_files.set(false);
            let paths = dropped_paths(&sender.draggingPasteboard());
            let accepted = !paths.is_empty();
            if accepted {
                let position = self.window_point(sender.draggingLocation());
                self.ivars().post(Event::FilesDropped { position, paths });
            }
            accepted
        }
    }
);

impl EvView {
    pub(super) fn new(
        mtm: MainThreadMarker,
        shared: Rc<WindowShared>,
        frame: NSRect,
    ) -> Retained<Self> {
        let layer = shared.layer.clone();
        let this = Self::alloc(mtm).set_ivars(shared);
        // SAFETY: NSView's designated initializer has this signature.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        // layer-hosting: the layer goes in first, then wantsLayer, so that
        // AppKit keeps ours and never swaps in a backing layer.
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::DuringViewResize);
        view.setLayerContentsPlacement(NSViewLayerContentsPlacement::TopLeft);
        let options = NSTrackingAreaOptions::InVisibleRect
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::MouseEnteredAndExited;
        // SAFETY: the owner is the view itself, which implements the
        // mouse methods the area sends, and outlives the area.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                options,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        // SAFETY: NSPasteboardTypeFileURL is a constant that AppKit defines.
        let file_url = unsafe { NSPasteboardTypeFileURL };
        view.registerForDraggedTypes(&NSArray::from_slice(&[file_url]));
        view
    }

    /// Makes the layer match the view: frame, scale and drawable size, then
    /// tells the handler. Called on every resize and scale change, also
    /// during a live resize, where the frame request that follows draws
    /// the new size before the window edge moves again.
    pub(super) fn sync_layer(&self) {
        let shared = self.ivars();
        // before the view joins a window its scale is a guess; the sync
        // that follows the attach reports the real one.
        let Some(window) = self.window() else {
            return;
        };
        let bounds = self.bounds();
        let scale = window.backingScaleFactor();
        // implicit animations would make the layer trail the window edge.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        shared.layer.setFrame(bounds);
        shared.layer.setContentsScale(scale);
        shared.layer.setDrawableSize(NSSize::new(
            (bounds.size.width * scale).round(),
            (bounds.size.height * scale).round(),
        ));
        CATransaction::commit();
        let size = (to_f32(bounds.size.width), to_f32(bounds.size.height));
        let reported = (size, to_f32(scale));
        if shared.reported.replace(reported) != reported {
            shared.post(Event::Resized {
                size,
                scale: reported.1,
            });
            shared.request_frame(false);
        }
    }

    fn window_point(&self, point: NSPoint) -> (f32, f32) {
        let local = self.convertPoint_fromView(point, None);
        (to_f32(local.x), to_f32(local.y))
    }

    fn position(&self, event: &NSEvent) -> (f32, f32) {
        self.window_point(event.locationInWindow())
    }

    fn pointer(&self, event: &NSEvent, kind: PointerKind, button: Option<Button>, clicks: u8) {
        let pointer = Pointer {
            kind,
            position: self.position(event),
            button,
            clicks,
            modifiers: input::modifiers(event.modifierFlags()),
        };
        self.ivars().post(Event::Pointer(pointer));
    }

    fn button(&self, event: &NSEvent, kind: PointerKind, button: Option<Button>) {
        let clicks = u8::try_from(event.clickCount().max(0)).unwrap_or(u8::MAX);
        self.pointer(event, kind, button, clicks);
    }

    fn hover(
        &self,
        sender: &ProtocolObject<dyn NSDraggingInfo>,
        has_files: bool,
    ) -> NSDragOperation {
        if !has_files {
            return NSDragOperation::None;
        }
        let position = self.window_point(sender.draggingLocation());
        self.ivars().post(Event::FilesHover { position });
        NSDragOperation::Copy
    }
}

/// An `NSEvent` coordinate or delta as the handler's `f32`.
#[allow(clippy::cast_possible_truncation)]
fn to_f32(value: f64) -> f32 {
    value as f32
}

fn other_button(event: &NSEvent) -> Button {
    Button::Other(u8::try_from(event.buttonNumber().max(0)).unwrap_or(u8::MAX))
}

/// Maps the two `AppKit` phases onto one. Momentum wins: a trackpad flick
/// reports an ended gesture phase while momentum phases carry on.
fn scroll_phase(phase: NSEventPhase, momentum: NSEventPhase) -> ScrollPhase {
    if momentum.contains(NSEventPhase::Began) {
        ScrollPhase::MomentumBegan
    } else if momentum.contains(NSEventPhase::Changed) {
        ScrollPhase::Momentum
    } else if momentum.contains(NSEventPhase::Ended) || momentum.contains(NSEventPhase::Cancelled) {
        ScrollPhase::MomentumEnded
    } else if phase.contains(NSEventPhase::Began) {
        ScrollPhase::Began
    } else if phase.contains(NSEventPhase::Changed) {
        ScrollPhase::Changed
    } else if phase.contains(NSEventPhase::Ended) || phase.contains(NSEventPhase::Cancelled) {
        ScrollPhase::Ended
    } else {
        ScrollPhase::None
    }
}

/// The file paths on a dragging pasteboard.
fn dropped_paths(board: &NSPasteboard) -> Vec<PathBuf> {
    let Some(items) = board.pasteboardItems() else {
        return Vec::new();
    };
    // SAFETY: NSPasteboardTypeFileURL is a constant that AppKit defines.
    let kind = unsafe { NSPasteboardTypeFileURL };
    items
        .iter()
        .filter_map(|item| item.stringForType(kind))
        .filter_map(|s| NSURL::URLWithString(&NSString::from_str(&s.to_string())))
        .filter_map(|url| url.path())
        .map(|p| PathBuf::from(p.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn momentum_phases_win_over_gesture_phases() {
        let none = NSEventPhase::None;
        assert_eq!(scroll_phase(none, none), ScrollPhase::None);
        assert_eq!(scroll_phase(NSEventPhase::Began, none), ScrollPhase::Began);
        assert_eq!(
            scroll_phase(NSEventPhase::Changed, none),
            ScrollPhase::Changed
        );
        assert_eq!(scroll_phase(NSEventPhase::Ended, none), ScrollPhase::Ended);
        assert_eq!(
            scroll_phase(NSEventPhase::Cancelled, none),
            ScrollPhase::Ended
        );
        assert_eq!(
            scroll_phase(none, NSEventPhase::Began),
            ScrollPhase::MomentumBegan
        );
        assert_eq!(
            scroll_phase(none, NSEventPhase::Changed),
            ScrollPhase::Momentum
        );
        assert_eq!(
            scroll_phase(none, NSEventPhase::Ended),
            ScrollPhase::MomentumEnded
        );
        // MayBegin is a hint with no delta: not a gesture start.
        assert_eq!(
            scroll_phase(NSEventPhase::MayBegin, none),
            ScrollPhase::None
        );
    }
}
