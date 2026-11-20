//! Explicit, bounded captures of the currently visible fixture viewport.

use std::ptr;
use std::rc::Rc;
use std::sync::Arc;

use block2::RcBlock;
use objc2::{AnyThread, MainThreadOnly};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_foundation::{NSDictionary, NSError, NSNumber};
use objc2_web_kit::WKSnapshotConfiguration;

use super::super::guard::{guard, try_appkit};
use super::Tab;
use crate::{BrowserError, BrowserReply};

const PIXEL_EDGE: u32 = 720;
const PNG_LIMIT: usize = 2 * 1024 * 1024;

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

        let ticket = self
            .state
            .lease
            .borrow_mut()
            .begin(request, Some(document))?;
        let state = Rc::downgrade(&self.state);
        let done = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            guard(|| {
                let Some(state) = state.upgrade() else { return };
                if !state.lease.borrow_mut().finish(ticket) {
                    return;
                }
                // SAFETY: an optional WebKit image remains valid throughout
                // this callback. No pointer is stored in the posted result.
                let image = unsafe { image.as_ref() }.filter(|_| error.is_null());
                let result = image
                    .and_then(|image| try_appkit("browser screenshot pixels", || png(image)))
                    .flatten()
                    .ok_or(BrowserError::ExecutionFailed);
                state.notify_reply(ticket, result);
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

fn png(image: &NSImage) -> Option<BrowserReply> {
    // SAFETY: nil arguments request the image's natural bitmap.
    let cg = unsafe { image.CGImageForProposedRect_context_hints(ptr::null_mut(), None, None) }?;
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &cg);
    let width = u32::try_from(bitmap.pixelsWide()).ok()?;
    let height = u32::try_from(bitmap.pixelsHigh()).ok()?;
    if width == 0 || height == 0 || width > PIXEL_EDGE || height > PIXEL_EDGE {
        return None;
    }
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
