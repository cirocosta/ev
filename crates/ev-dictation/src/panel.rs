//! The window of the viewer's panel under the menu bar item. It takes the
//! keyboard without bringing the application forward, floats over full
//! screen applications, and is clear around what the viewer draws.
#![allow(unsafe_code)]

use crate::menu_bar::Place;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSApplication, NSBackingStoreType, NSColor,
    NSEvent, NSPanel, NSStatusWindowLevel, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, ns_string};
use std::{cell::Cell, rc::Rc};

/// Coming is quick enough to feel like a menu; going is quicker.
const IN: f64 = 0.10;
const OUT: f64 = 0.08;

// SAFETY: NSPanel has no subclassing requirements. A borderless window does
// not take the keyboard unless it says that it can.
define_class!(
    #[unsafe(super = NSPanel)]
    #[thread_kind = MainThreadOnly]
    struct KeyPanel;

    impl KeyPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool { true }
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool { false }
    }
);

#[allow(clippy::struct_field_names)] // the window is an NSPanel
pub struct Panel {
    panel: Retained<KeyPanel>,
    size: (f64, f64),
    /// Room at the left, the right and below that holds only the shadow.
    margin: f64,
    /// Counts the times it was shown or hidden: a fade that ends after the
    /// next one began does nothing.
    turn: Rc<Cell<u64>>,
    shown: Cell<bool>,
}

impl Panel {
    /// Moves the content of the window called `title`, and the delegate that
    /// hears its events, into a panel of `size`. The window itself is left
    /// empty and off the screen.
    pub fn adopt(
        mtm: MainThreadMarker,
        title: &str,
        (width, height): (f32, f32),
        margin: f32,
    ) -> Option<Self> {
        let title = NSString::from_str(title);
        let window = NSApplication::sharedApplication(mtm)
            .windows()
            .iter()
            .find(|window| window.title().isEqualToString(&title))?;
        window.orderOut(None);
        let view = window.contentView()?;
        let size = (f64::from(width), f64::from(height));
        // SAFETY: initialized with a nonactivating style and retained by the
        // value returned; releasedWhenClosed is disabled because no
        // controller owns it.
        let panel = unsafe {
            let panel: Retained<KeyPanel> = msg_send![KeyPanel::alloc(mtm),
                initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(size.0, size.1)),
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ];
            panel.setReleasedWhenClosed(false);
            panel
        };
        panel.setTitle(ns_string!("Assistant"));
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(false);
        panel.setHidesOnDeactivate(false);
        panel.setAcceptsMouseMovedEvents(true);
        panel.setLevel(NSStatusWindowLevel);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        let delegate = window.delegate();
        window.setDelegate(None);
        window.setContentView(None);
        if let Some(layer) = view.layer() {
            layer.setOpaque(false);
        }
        panel.setContentView(Some(&view));
        panel.setDelegate(delegate.as_deref());
        panel.makeFirstResponder(Some(&view));
        Some(Self {
            panel,
            size,
            margin: f64::from(margin),
            turn: Rc::default(),
            shown: Cell::new(false),
        })
    }

    /// Shows it under the item with the keyboard. The application in front
    /// stays in front.
    pub fn show(&self, place: &Place) {
        self.turn.set(self.turn.get() + 1);
        let frame = frame(place, self.size, self.margin);
        if !self.panel.isVisible() {
            self.panel.setAlphaValue(0.0);
        }
        self.panel.setFrame_display(frame, false);
        self.panel.makeKeyAndOrderFront(None);
        self.shown.set(true);
        self.fade(1.0, IN, None);
    }

    pub fn hide(&self) {
        if !self.shown.replace(false) {
            return;
        }
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        // the keyboard goes back at once, before the panel is gone
        let (now, panel) = (Rc::clone(&self.turn), self.panel.clone());
        self.fade(
            0.0,
            OUT,
            Some(Box::new(move || {
                if now.get() == turn {
                    panel.orderOut(None);
                }
            })),
        );
    }

    /// Whether it is on screen, or on its way there.
    pub fn is_shown(&self) -> bool {
        self.shown.get()
    }

    pub fn is_key(&self) -> bool {
        self.panel.isKeyWindow()
    }

    /// Takes the keyboard again: after a drop, the application the files
    /// came from has it.
    pub fn take_keyboard(&self) {
        self.panel.makeKeyWindow();
    }

    fn fade(&self, to: f64, seconds: f64, then: Option<Box<dyn Fn()>>) {
        let panel = self.panel.clone();
        let changes =
            block2::RcBlock::new(move |context: std::ptr::NonNull<NSAnimationContext>| {
                // SAFETY: AppKit passes the current context for the call.
                unsafe { context.as_ref() }.setDuration(seconds);
                panel.animator().setAlphaValue(to);
            });
        let done = then.map(block2::RcBlock::new);
        NSAnimationContext::runAnimationGroup_completionHandler(&changes, done.as_deref());
    }
}

/// The window centred under the item, its card kept on the item's screen.
fn frame(place: &Place, (width, height): (f64, f64), margin: f64) -> NSRect {
    const EDGE: f64 = 8.0;
    let (item, screen) = (place.item, place.screen);
    let height = height.min(item.origin.y - screen.origin.y);
    let least = screen.origin.x + EDGE - margin;
    let most = screen.origin.x + screen.size.width - EDGE + margin - width;
    let x = (item.origin.x + item.size.width / 2.0 - width / 2.0)
        .min(most)
        .max(least)
        .round();
    NSRect::new(
        NSPoint::new(x, item.origin.y - height),
        NSSize::new(width, height),
    )
}

/// Whether a mouse button is down anywhere: a click on another application
/// may be the start of a drag onto the panel.
pub fn mouse_down() -> bool {
    NSEvent::pressedMouseButtons() != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    #[test]
    fn it_hangs_under_the_item_and_its_card_stays_on_the_screen() {
        let screen = rect(0.0, 80.0, 1512.0, 868.0);
        let at = |x| Place {
            item: rect(x, 950.0, 32.0, 32.0),
            screen,
        };
        let size = (464.0, 694.0);
        let middle = frame(&at(700.0), size, 32.0);
        assert_eq!((middle.origin.x, middle.origin.y), (484.0, 256.0));
        // the card's right edge, not the shadow's, is 8 from the screen's
        let right = frame(&at(1470.0), size, 32.0);
        assert!((right.origin.x + 464.0 - 32.0 - (1512.0 - 8.0)).abs() < 0.5);
        let left = frame(&at(4.0), size, 32.0);
        assert!((left.origin.x + 32.0 - 8.0).abs() < 0.5);
        // a low screen cuts the window, not its place
        let low = Place {
            item: rect(700.0, 600.0, 32.0, 32.0),
            screen: rect(0.0, 0.0, 1024.0, 600.0),
        };
        assert_eq!(frame(&low, size, 32.0).size.height, 600.0);
    }
}
