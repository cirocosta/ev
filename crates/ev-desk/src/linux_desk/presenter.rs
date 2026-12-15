use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::linux_egl::{GraphicsWorker, SdlCursor};
use ev_draw::render::RenderStats;
use ev_host::{Cursor, FrameTime, Window};
use ev_ui::Presenter;
use std::io;

pub(super) struct Preview {
    pub(super) graphics: GraphicsWorker,
    newest: Option<u64>,
    queued: usize,
    retry: bool,
}

impl Preview {
    pub(super) fn new(graphics: GraphicsWorker) -> Self {
        Self {
            graphics,
            newest: None,
            queued: 0,
            retry: false,
        }
    }

    // leave layout pending while both packets are in flight. The worker
    // wakes the loop on retirement, so a retry doesn't poll the GPU.
    pub(super) fn can_build(&self) -> bool {
        self.queued < 2
    }

    pub(super) fn reap(&mut self) -> io::Result<bool> {
        while let Some(report) = self.graphics.try_reap().map_err(io::Error::other)? {
            self.queued -= 1;
            if Some(report.serial) == self.newest
                && (report.discarded.is_some() || report.image_upload_pending)
            {
                self.retry = true;
            }
        }
        self.retry |= self.graphics.images_need_retry();
        Ok(self.retry && self.can_build())
    }

    pub(super) fn set_cursor(&self, cursor: Cursor) {
        self.graphics.set_cursor(match cursor {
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
    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        _window: &mut dyn Window,
        _time: &FrameTime,
    ) -> RenderStats {
        let submitted = self
            .graphics
            .try_submit(frame, palette)
            .expect("submitted frame layout");
        self.retry = submitted.is_none();
        if let Some(serial) = submitted {
            self.newest = Some(serial);
            self.queued += 1;
        }
        RenderStats {
            skipped: self.retry,
            ..RenderStats::default()
        }
    }
}
