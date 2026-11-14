//! The frame clock: one `CAMetalDisplayLink` per window.
//!
//! Contract: the link runs in the common run loop modes, so menus,
//! sheets and a live resize do not stop it. It runs only while a frame is
//! requested: the callback that finds no request pauses it, so a window
//! that stops asking costs one more tick and then nothing. The link needs
//! the layer's device, which the renderer sets; it is created on the first
//! request for that reason. Each frame carries the drawable that the link
//! produced for it; read it with [`frame_drawable`].

use std::cell::Cell;
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::NSScreen;
use objc2_foundation::{NSObject, NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes};
use objc2_quartz_core::{
    CACurrentMediaTime, CAFrameRateRange, CAMetalDisplayLink, CAMetalDisplayLinkDelegate,
    CAMetalDisplayLinkUpdate, CAMetalDrawable,
};

use super::app::{Queued, post};
use super::host::media_time;
use super::window::WindowShared;
use crate::{Event, FrameTime};

/// The link and the delegate that keeps receiving its callbacks.
pub(super) struct Link {
    link: Retained<CAMetalDisplayLink>,
    // AppKit holds the delegate weakly: this field keeps it alive.
    _delegate: Retained<LinkDelegate>,
}

impl Link {
    /// Creates a paused link for the window's layer. The layer must have a
    /// device.
    pub(super) fn new(mtm: MainThreadMarker, shared: &Rc<WindowShared>) -> Self {
        let delegate = LinkDelegate::new(mtm, Rc::downgrade(shared));
        let link =
            CAMetalDisplayLink::initWithMetalLayer(CAMetalDisplayLink::alloc(), &shared.layer);
        link.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        link.setPreferredFrameLatency(1.0);
        let max = max_refresh_rate(mtm);
        // the low end lets ProMotion save power when the app is slow, but
        // 2/3 of the maximum keeps animation smooth.
        link.setPreferredFrameRateRange(CAFrameRateRange {
            minimum: (max * 2.0 / 3.0).floor(),
            maximum: max,
            preferred: max,
        });
        link.setPaused(true);
        // SAFETY: the main run loop and the common modes constant are
        // valid for the life of the process, and this runs on the main
        // thread, the loop's own thread.
        unsafe {
            link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);
        }
        Self {
            link,
            _delegate: delegate,
        }
    }

    /// Starts or stops the ticks.
    pub(super) fn set_paused(&self, paused: bool) {
        self.link.setPaused(paused);
    }

    /// Stops the link for good and drops its run loop registration.
    pub(super) fn invalidate(&self) {
        self.link.invalidate();
    }
}

/// The highest refresh rate of any screen, 120 when none reports one.
fn max_refresh_rate(mtm: MainThreadMarker) -> f32 {
    let best = NSScreen::screens(mtm)
        .iter()
        .map(|s| s.maximumFramesPerSecond())
        .max()
        .unwrap_or(0);
    // refresh rates are small integers, so the conversion is exact.
    #[allow(clippy::cast_precision_loss)]
    if best > 0 { best as f32 } else { 120.0 }
}

/// Per-window state of the delegate: a weak reference, so that the window
/// can go away while the link still exists.
struct LinkIvars {
    shared: Weak<WindowShared>,
    last_target: Cell<u64>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class has
    // no Drop.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = LinkIvars]
    struct LinkDelegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for LinkDelegate {}

    // SAFETY: the signature matches the protocol's.
    unsafe impl CAMetalDisplayLinkDelegate for LinkDelegate {
        #[unsafe(method(metalDisplayLink:needsUpdate:))]
        fn needs_update(&self, link: &CAMetalDisplayLink, update: &CAMetalDisplayLinkUpdate) {
            let Some(shared) = self.ivars().shared.upgrade() else {
                return;
            };
            if !shared.requested.replace(false) {
                // nothing asked for this tick: stop the clock.
                link.setPaused(true);
                return;
            }
            let now = media_time(CACurrentMediaTime());
            let target = media_time(update.targetPresentationTimestamp());
            let interval = self.interval(target.as_nanos());
            let deadline = media_time(update.targetTimestamp());
            let frame = FrameTime::new(now, target, interval)
                .with_deadline(deadline)
                .with_drawable(Rc::new(update.drawable()));
            post(Queued::Event(shared.id, Event::Frame(frame)));
        }
    }
);

/// A refresh interval that no real display exceeds (24 Hz), to tell a gap
/// in requests from a refresh.
const LONGEST_INTERVAL: u64 = 41_666_667;

impl LinkDelegate {
    fn new(mtm: MainThreadMarker, shared: Weak<WindowShared>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(LinkIvars {
            shared,
            last_target: Cell::new(0),
        });
        // SAFETY: NSObject's `init` has this signature.
        unsafe { msg_send![super(this), init] }
    }

    /// The refresh interval: the distance to the previous frame's target
    /// when frames are back to back, else a 120 Hz guess.
    fn interval(&self, target: u64) -> u64 {
        let previous = self.ivars().last_target.replace(target);
        match target.checked_sub(previous) {
            Some(gap) if gap > 0 && gap <= LONGEST_INTERVAL => gap,
            _ => 8_333_333,
        }
    }
}

/// The drawable the frame clock produced for this frame, for the renderer
/// to draw into and present. `None` for frames that carry none.
pub fn frame_drawable(frame: &FrameTime) -> Option<Retained<ProtocolObject<dyn CAMetalDrawable>>> {
    frame
        .drawable()?
        .downcast_ref::<Retained<ProtocolObject<dyn CAMetalDrawable>>>()
        .cloned()
}
