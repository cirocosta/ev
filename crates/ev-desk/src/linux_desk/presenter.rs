use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::linux_egl::{GraphicsWorker, SdlCursor, SdlSize, SdlStamped};
use ev_draw::render::RenderStats;
use ev_host::{Cursor, FrameTime, Window};
use ev_ui::Presenter;
use std::cell::{Cell, RefCell};
use std::io;
use std::time::Duration;

/// Shared access is enough to collect finished frames. `Driver::presenter_mut`
/// makes the driver draw its next frame even if nothing changed.
pub(super) struct Preview {
    graphics: RefCell<GraphicsWorker>,
    /// the last submitted frame, counted from 1
    newest: Cell<u64>,
    /// submitted frames that are not collected yet
    pub(super) queued: Cell<usize>,
    retry: Cell<bool>,
}

impl Preview {
    pub(super) fn new(graphics: GraphicsWorker) -> Self {
        Self {
            graphics: RefCell::new(graphics),
            newest: Cell::new(0),
            queued: Cell::new(0),
            retry: Cell::new(false),
        }
    }

    pub(super) fn window_event(&self, wait_ms: i32) -> io::Result<Option<SdlStamped>> {
        let event = self.graphics.borrow().window_event(wait_ms);
        event.map_err(io::Error::other)
    }

    pub(super) fn dimensions(&self) -> SdlSize {
        self.graphics.borrow().native_dimensions()
    }

    /// The time between two frames of the display that shows the window.
    pub(super) fn refresh_interval(&self) -> Option<Duration> {
        self.graphics
            .borrow()
            .refresh_interval()
            .map(Duration::from_nanos)
    }

    pub(super) fn configure(&mut self, size: Option<(i32, i32)>) -> io::Result<bool> {
        let changed = self.graphics.get_mut().native_configure(size);
        changed.map_err(io::Error::other)
    }

    pub(super) fn publish_copy(&self, text: &str) -> Result<(), String> {
        self.graphics.borrow().publish_copy(text)
    }

    // leave layout pending while both packets are in flight. The worker
    // wakes the loop on retirement, so a retry doesn't poll the GPU.
    pub(super) fn can_build(&self) -> bool {
        self.queued.get() < 2
    }

    /// Collects finished frames. True if the newest frame has to be drawn
    /// again and there is room for it.
    pub(super) fn reap(&self) -> io::Result<bool> {
        let mut graphics = self.graphics.borrow_mut();
        while let Some(report) = graphics.try_reap().map_err(io::Error::other)? {
            self.queued.set(self.queued.get() - 1);
            if report.serial == self.newest.get()
                && (report.discarded.is_some() || report.image_upload_pending)
            {
                self.retry.set(true);
            }
        }
        if graphics.images_need_retry() {
            self.retry.set(true);
        }
        Ok(self.retry.get() && self.can_build())
    }

    pub(super) fn set_cursor(&self, cursor: Cursor) {
        self.graphics.borrow().set_cursor(match cursor {
            Cursor::Arrow => SdlCursor::Arrow,
            Cursor::IBeam => SdlCursor::IBeam,
            Cursor::Crosshair => SdlCursor::Crosshair,
            Cursor::PointingHand | Cursor::OpenHand | Cursor::ClosedHand => SdlCursor::Hand,
            Cursor::ResizeHorizontal => SdlCursor::ResizeHorizontal,
            Cursor::ResizeVertical => SdlCursor::ResizeVertical,
            Cursor::Hidden => SdlCursor::Hidden,
        });
    }
}

impl Presenter for Preview {
    // the window keeps its pixels between frames
    fn retains_output(&self) -> bool {
        true
    }

    fn reuse_frame(&mut self, frame: &mut Frame, _window: &mut dyn Window) -> bool {
        self.graphics.get_mut().reuse_frame(frame)
    }

    fn serial(&self) -> u64 {
        self.newest.get()
    }

    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        _window: &mut dyn Window,
        _time: &FrameTime,
    ) -> RenderStats {
        let submitted = self
            .graphics
            .get_mut()
            .try_submit(frame, palette)
            .expect("submitted frame layout");
        self.retry.set(submitted.is_none());
        if let Some(serial) = submitted {
            self.newest.set(serial);
            self.queued.set(self.queued.get() + 1);
        }
        RenderStats {
            skipped: submitted.is_none(),
            ..RenderStats::default()
        }
    }
}
