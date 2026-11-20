//! Explicit, bounded captures of the currently visible fixture viewport.

use std::cell::Cell;
use std::ptr;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use block2::RcBlock;
use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2::rc::{Retained, autoreleasepool};
use objc2::{AnyThread, MainThreadOnly};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSDictionary, NSError, NSNumber};
use objc2_web_kit::WKSnapshotConfiguration;

use super::super::app::{Queued, post};
use super::super::guard::{guard, try_appkit};
use super::{Tab, Ticket};
use crate::{BrowserError, BrowserId, BrowserReply, WindowId};

const PIXEL_EDGE: u32 = 720;
const PNG_LIMIT: usize = 2 * 1024 * 1024;
const CAPTURE_LIMIT: u8 = 2;
static CAPTURES: AtomicU8 = AtomicU8::new(0);

struct CaptureSlot;

impl CaptureSlot {
    fn reserve() -> Option<Self> {
        CAPTURES
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < CAPTURE_LIMIT).then_some(count + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for CaptureSlot {
    fn drop(&mut self) {
        CAPTURES.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Tab {
    pub(super) fn screenshot(&self, request: u64, document: u64) -> Result<(), BrowserError> {
        self.require_ready()?;
        let window = self.view.window().ok_or(BrowserError::Hidden)?;
        let rect = self
            .view
            .convertRect_fromView(self.clip.bounds(), Some(&self.clip));
        let scale = window.backingScaleFactor().max(1.0);
        let cap = f64::from(PIXEL_EDGE - 1) / scale;
        let width = rect
            .size
            .width
            .min(cap)
            .min(cap * rect.size.width / rect.size.height);
        if !width.is_finite() || width <= 0.0 {
            return Err(BrowserError::ExecutionFailed);
        }

        let slot = Cell::new(Some(CaptureSlot::reserve().ok_or(BrowserError::Busy)?));
        let ticket = self
            .state
            .lease
            .borrow_mut()
            .begin(request, Some(document))?;
        let state = Rc::downgrade(&self.state);
        let done = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            guard(|| {
                let Some(slot) = slot.take() else { return };
                let Some(state) = state.upgrade() else { return };
                if !state.lease.borrow().pending_matches(ticket) {
                    return;
                }
                // SAFETY: the optional WebKit image is valid for this callback.
                let image = unsafe { image.as_ref() }.filter(|_| error.is_null());
                if let Some(image) = image.and_then(bitmap) {
                    encode(state.window, state.id, ticket, image, slot);
                } else {
                    let pending = state.lease.borrow_mut().finish(ticket);
                    if pending {
                        state.notify_reply(ticket, Err(BrowserError::ExecutionFailed));
                    }
                }
            });
        });

        let dispatched = try_appkit("browser screenshot", || {
            // SAFETY: rect is the clip viewport in WebKit view coordinates.
            // WebKit copies the completion block and invokes it on main.
            unsafe {
                let config = WKSnapshotConfiguration::new(self.view.mtm());
                config.setRect(rect);
                config.setSnapshotWidth(Some(&NSNumber::numberWithDouble(width)));
                self.view
                    .takeSnapshotWithConfiguration_completionHandler(Some(&config), &done);
            }
        })
        .is_some();
        if !dispatched {
            self.state.lease.borrow_mut().finish(ticket);
            return Err(BrowserError::ExecutionFailed);
        }
        Ok(())
    }
}

fn bitmap(image: &NSImage) -> Option<Retained<CGImage>> {
    try_appkit("browser screenshot pixels", || {
        // SAFETY: nil arguments request the image's natural immutable bitmap.
        unsafe { image.CGImageForProposedRect_context_hints(ptr::null_mut(), None, None) }
    })?
}

fn encode(
    window: WindowId,
    id: BrowserId,
    ticket: Ticket,
    cg: Retained<CGImage>,
    slot: CaptureSlot,
) {
    DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
        DispatchQoS::Utility,
    ))
    .exec_async(move || {
        let result = autoreleasepool(|_| {
            try_appkit("browser PNG encoding", || png(&cg))
                .flatten()
                .ok_or(BrowserError::ExecutionFailed)
        });
        DispatchQueue::main().exec_async(move || {
            post(Queued::BrowserReply {
                window,
                id,
                ticket,
                finish_pending: true,
                result,
            });
            drop(slot);
        });
    });
}

fn png(image: &CGImage) -> Option<BrowserReply> {
    let width = u32::try_from(CGImage::width(Some(image))).ok()?;
    let height = u32::try_from(CGImage::height(Some(image))).ok()?;
    if width == 0 || height == 0 || width > PIXEL_EDGE || height > PIXEL_EDGE {
        return None;
    }
    // only this worker creates and accesses its bitmap representation.
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
    // SAFETY: PNG encoding accepts an empty options dictionary.
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    (data.length() <= PNG_LIMIT).then(|| BrowserReply::Screenshot {
        png: Arc::from(data.to_vec()),
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_reject_excess_jobs_and_release_slots() {
        let first = CaptureSlot::reserve().unwrap();
        let second = CaptureSlot::reserve().unwrap();
        assert!(CaptureSlot::reserve().is_none());
        drop(first);
        let replacement = CaptureSlot::reserve().unwrap();
        assert!(CaptureSlot::reserve().is_none());
        drop((second, replacement));
        assert_eq!(CAPTURES.load(Ordering::Relaxed), 0);
    }
}
