//! The native window with another app in it, for `tests/linux_window.rs`.

use std::io;
use std::time::Duration;

use ev_draw::image::ImageStore;
use ev_draw::linux_egl::SdlEvent;
use ev_host::WindowId;
use ev_ui::{App, Context, Presentation, Presenter as _, Theme};

use super::live::{PreviewScript, frame, request_frame, surface_event};

/// Runs the passes of the preview's loop one at a time, without input.
pub struct NativeWindow<A: App> {
    script: PreviewScript<A>,
    window: WindowId,
    visible: bool,
}

impl<A: App> NativeWindow<A> {
    /// # Safety
    /// Call on the process's initial thread, before any SDL video or Xlib
    /// use. Nothing else in the process may use SDL video, its event queue
    /// or Xlib until this is dropped.
    #[allow(unsafe_code)]
    pub unsafe fn open(
        size: (u16, u16),
        app: impl FnOnce(&Context) -> (A, Theme),
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // SAFETY: the caller has the same contract.
        let (script, window) = unsafe { super::open(size, ImageStore::new(), app) }?;
        Ok(Self {
            script,
            window,
            visible: true,
        })
    }

    /// Waits up to 10 ms for a native event, handles it and draws if needed.
    /// A frame is always due, so this says nothing about pacing.
    pub fn turn(&mut self) -> io::Result<Option<SdlEvent>> {
        let event = self.script.handler().presenter().window_event(10)?;
        self.script.advance(Duration::from_millis(10));
        let event = event.map(|native| native.event);
        if let Some(event) = &event {
            self.handle(event)?;
        }
        self.script.wake_pending();
        frame(&mut self.script, self.window, self.visible, true)?;
        Ok(event)
    }

    /// Handles an event as if it came from the window.
    pub fn handle(&mut self, event: &SdlEvent) -> io::Result<()> {
        surface_event(&mut self.script, self.window, event, &mut self.visible)?;
        Ok(())
    }

    /// The last submitted frame, counted from 1.
    pub fn serial(&self) -> u64 {
        self.script.handler().presenter().serial()
    }

    /// `None` if the last frame was not submitted, because nothing changed.
    pub fn last_presentation(&self) -> Option<Presentation> {
        self.script.handler().last_presentation()
    }

    /// The submitted frames that [`reap`](Self::reap) has not collected. The
    /// worker may already be done with them.
    pub fn uncollected(&self) -> usize {
        self.script.handler().presenter().queued.get()
    }

    /// Collects finished frames. True if the newest has to be drawn again.
    pub fn reap(&self) -> io::Result<bool> {
        self.script.handler().presenter().reap()
    }

    /// Asks for a frame, for the next [`turn`](Self::turn) to build.
    pub fn request_frame(&mut self) {
        request_frame(&mut self.script, self.window);
    }

    /// Submits the current scene, whether or not it is needed.
    pub fn submit(&mut self) -> bool {
        self.script.handler_mut().force_present();
        self.request_frame();
        self.script.frame_now(self.window)
    }
}
