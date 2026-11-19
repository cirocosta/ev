//! Presenters: what turns a [`Frame`] into pixels for a window.
//!
//! A [`Driver`](crate::Driver) hands each finished frame to a
//! [`Presenter`]. [`NullPresenter`] validates and counts (tests, headless
//! perf cases). `MetalPresenter` (macOS) draws into the window's layer, or
//! into an offscreen texture for screenshots and perf cases.
//!
//! Contract: `present` runs on the UI thread inside the frame callback and
//! never waits for the GPU, except for a `FrameKind::Resize` frame, which
//! must be presented inside the resize transaction. The optional methods
//! report what a platform presenter knows; the defaults say "unknown".

use std::time::Duration;

use ev_draw::color::Palette;
use ev_draw::frame::Frame;
#[cfg(feature = "native-measure")]
use ev_draw::render::RenderTiming;
use ev_draw::render::{NullRenderer, RenderStats, Renderer};
use ev_host::{FrameTime, Time, Window};

/// A frame's pixels, read back from the GPU.
pub struct Capture {
    /// Width in device pixels.
    pub width: u32,
    /// Height in device pixels.
    pub height: u32,
    /// `width * height` pixels, `BGRA` order, rows top to bottom.
    pub bgra: Vec<u8>,
}

/// Draws frames for a window.
pub trait Presenter {
    /// Draws one frame for a window. `time.kind` says how to present: a
    /// `Resize` frame must be presented inside the resize transaction.
    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
        time: &FrameTime,
    ) -> RenderStats;

    /// Draws one frame and reports render stages when the backend can time them.
    #[cfg(feature = "native-measure")]
    fn present_measured(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
        time: &FrameTime,
    ) -> (RenderStats, Option<RenderTiming>) {
        (self.present(frame, palette, window, time), None)
    }

    /// The serial of the frame the last `present` submitted, counting
    /// from 1; zero when the presenter does not track frames.
    fn serial(&self) -> u64 {
        0
    }

    /// When frame `serial` reached the screen, once it did and if the
    /// presenter tracks presentation.
    fn presented_at(&self, _serial: u64) -> Option<Time> {
        None
    }

    /// The GPU time of the newest completed frame, if known.
    fn gpu_time(&self) -> Option<Duration> {
        None
    }

    /// Renders `frame` again into an offscreen target of the window's
    /// size and reads the pixels back; waits for the GPU. `None` when the
    /// presenter cannot.
    fn capture(&mut self, _frame: &Frame, _palette: &Palette) -> Option<Capture> {
        None
    }

    /// Releases an assembled frame once presentation and capture are done.
    fn finish_frame(&mut self, _frame: &mut Frame) {}
}

/// Validates and counts, drawing nothing: for tests and headless cases.
pub struct NullPresenter(pub NullRenderer);

impl Presenter for NullPresenter {
    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        _window: &mut dyn Window,
        _time: &FrameTime,
    ) -> RenderStats {
        self.0.render(frame, palette)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::chunk::ChunkBuilder;
    use ev_draw::color::{Paint, Rgba};
    use ev_draw::frame::Slot;
    use ev_draw::geom::{Point, Rect};
    use ev_draw::instance::Instance;
    use ev_draw::text::FixedShaper;
    use ev_host::{Script, WindowOptions};

    use super::*;
    use crate::{App, Driver, PaintCx, Theme, Ui};

    struct Drawing(Arena);

    impl App for Drawing {
        fn build(&mut self, _: &mut Ui) {}

        fn paint(&mut self, cx: &mut PaintCx) {
            let frame = cx.frame();
            let mut builder = ChunkBuilder::new();
            builder.fore(Instance::quad(
                Rect::new(0.0, 0.0, 1.0, 1.0),
                Paint::Literal(Rgba::new(1, 2, 3, 255)),
            ));
            let chunk = builder.finish(frame.size(), &self.0);
            let slot = frame.slot(Slot::new(Point::default(), Rect::default(), 1.0));
            frame.draw(&chunk, slot);
            drop(chunk);
            cx.capture(1);
        }
    }

    struct Discarding {
        arena: Arena,
        captured: bool,
        finished: bool,
    }

    impl Presenter for Discarding {
        fn present(
            &mut self,
            _: &Frame,
            _: &Palette,
            _: &mut dyn Window,
            _: &FrameTime,
        ) -> RenderStats {
            RenderStats {
                skipped: true,
                ..RenderStats::default()
            }
        }

        fn capture(&mut self, frame: &Frame, _: &Palette) -> Option<Capture> {
            assert!(frame.layers().any(|layer| !layer.fore.is_empty()));
            assert_eq!(self.arena.stats().pending, 1);
            assert!(!self.finished);
            self.captured = true;
            None
        }

        fn finish_frame(&mut self, frame: &mut Frame) {
            assert!(self.captured);
            frame.begin(frame.size(), frame.scale(), frame.clear());
            self.finished = true;
        }
    }

    #[test]
    fn an_unsubmitted_frame_keeps_released_spans_until_after_capture() {
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 16);
        let shaper = Arc::new(FixedShaper);
        let theme = Theme::dark(&*shaper);
        let mut script = Script::new(Driver::new(
            Drawing(arena.clone()),
            Discarding {
                arena: arena.clone(),
                captured: false,
                finished: false,
            },
            shaper,
            Atlas::default(),
            arena,
            WindowOptions::default(),
            theme,
        ));
        assert!(script.frame(script.windows()[0]));
        assert!(script.handler().presenter().finished);
    }
}
