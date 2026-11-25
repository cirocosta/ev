//! Experimental backends for the Linux capture trajectory.

use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::render::RenderStats;
use ev_host::{FrameTime, Window};
use ev_ui::Presenter;
use std::io;

use super::raster::Raster;

pub enum Backend {
    Cpu(Box<Raster>),
    #[cfg(feature = "linux-egl-capture")]
    Gl(Box<Direct>),
    #[cfg(feature = "linux-egl-capture")]
    Worker(Box<super::worker::Worker>),
}

#[cfg(feature = "linux-egl-capture")]
pub struct Direct {
    pub renderer: ev_draw::linux_egl::RetainedGl,
    pub width: usize,
    pub height: usize,
    pub measuring: bool,
    pub frames: Vec<ev_draw::linux_egl::TimedFrame>,
    pub allocations: [u64; 2],
    pub pipelined: bool,
    pub test_hold: u8,
    pub retry: bool,
    pub skipped: usize,
    pub high_water: usize,
    pub completions: Vec<std::time::Duration>,
    #[cfg(feature = "linux-sdl-capture")]
    pub live: Option<LiveStats>,
}

#[cfg(feature = "linux-sdl-capture")]
#[derive(Default)]
pub struct LiveStats {
    pub swaps: u64,
    pub swap_max: std::time::Duration,
    pub frames_saturated: u64,
    pub error: Option<String>,
    pub capture: Option<std::path::PathBuf>,
    pub timing: Option<super::metrics::Graphics>,
}

#[cfg(feature = "linux-sdl-capture")]
impl LiveStats {
    pub fn new(measure: bool) -> Self {
        Self {
            timing: measure.then(super::metrics::Graphics::default),
            ..Self::default()
        }
    }

    pub fn note_swap(&mut self, d: std::time::Duration) {
        self.swaps += 1;
        self.swap_max = self.swap_max.max(d);
        if let Some(metrics) = &mut self.timing {
            metrics.swap.record(d);
        }
    }
}

#[derive(Clone)]
pub struct Snapshot<'a> {
    pub rgba: std::borrow::Cow<'a, [u8]>,
    pub width: usize,
    pub height: usize,
    pub images_omitted: usize,
    pub reference_segments: Option<usize>,
}

impl Backend {
    #[cfg(feature = "linux-sdl-capture")]
    pub fn enable_window_events(&mut self) -> io::Result<ev_draw::linux_egl::SdlWake> {
        match self {
            Self::Gl(d) => d.renderer.enable_window_events().map_err(io::Error::other),
            Self::Worker(w) => w.enable_window_events(),
            Self::Cpu(_) => Err(io::Error::other("SDL requires direct GL")),
        }
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn set_cursor(&self, cursor: ev_host::Cursor) {
        use ev_draw::linux_egl::SdlCursor as Sdl;
        use ev_host::Cursor;
        let cursor = match cursor {
            Cursor::Arrow => Sdl::Arrow,
            Cursor::IBeam => Sdl::IBeam,
            Cursor::Crosshair => Sdl::Crosshair,
            // SDL2 has no open- or closed-hand system cursor.
            Cursor::PointingHand | Cursor::OpenHand | Cursor::ClosedHand => Sdl::Hand,
            Cursor::ResizeHorizontal => Sdl::ResizeHorizontal,
            Cursor::ResizeVertical => Sdl::ResizeVertical,
            Cursor::Hidden => Sdl::Hidden,
        };
        match self {
            Self::Gl(direct) => direct.renderer.set_cursor(cursor),
            Self::Worker(worker) => worker.set_cursor(cursor),
            Self::Cpu(_) => {}
        }
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn publish_copy(&self, text: &str) -> io::Result<()> {
        match self {
            Self::Gl(direct) => direct.renderer.publish_copy(text).map_err(io::Error::other),
            Self::Worker(worker) => worker.publish_copy(text),
            Self::Cpu(_) => Err(io::Error::other("clipboard requires a native window")),
        }
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn window_event(
        &self,
        ms: i32,
        measure: bool,
    ) -> io::Result<Option<ev_draw::linux_egl::SdlStamped>> {
        match self {
            Self::Gl(d) => d
                .renderer
                .window_event(ms, measure)
                .map_err(io::Error::other),
            Self::Worker(w) => w.window_event(ms, measure),
            Self::Cpu(_) => Err(io::Error::other("SDL requires direct GL")),
        }
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn swap_window(&self) -> io::Result<()> {
        match self {
            Self::Gl(direct) => direct.renderer.swap_window().map_err(io::Error::other),
            Self::Worker(_) => Ok(()), // Worker has already swapped the proof frame.
            Self::Cpu(_) => Err(io::Error::other("SDL requires direct GL")),
        }
    }

    pub fn export(&self, out: impl io::Write) -> io::Result<()> {
        match self {
            Self::Cpu(raster) => raster.export(out),
            #[cfg(feature = "linux-egl-capture")]
            Self::Gl(_) | Self::Worker(_) => {
                Err(io::Error::other("only the CPU witness emits a packet"))
            }
        }
    }

    pub fn pipeline(&mut self, enabled: bool) {
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Gl(direct) = self {
            direct.pipelined = enabled;
        }
        #[cfg(not(feature = "linux-egl-capture"))]
        let _ = enabled;
    }

    pub fn start_measure(&mut self) {
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Worker(worker) = self {
            worker.start_measure();
        }
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Gl(direct) = self {
            direct
                .renderer
                .finish_pending()
                .expect("warmed diagnostic renderer");
            direct.measuring = true;
            direct.frames.clear();
            direct.allocations = [0; 2];
            direct.skipped = 0;
            direct.high_water = 0;
            direct.completions.clear();
        }
    }

    pub fn retry_pending(&self) -> bool {
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Gl(direct) = self {
            return direct.retry;
        }
        false
    }

    pub fn finish_pending(&mut self) -> io::Result<()> {
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Gl(direct) = self {
            if direct.retry {
                return Err(io::Error::other(
                    "cannot flush with newest redraw still pending",
                ));
            }
            let reports = direct.renderer.finish_pending().map_err(io::Error::other)?;
            direct.record(reports);
        }
        Ok(())
    }

    pub fn stop_measure(&mut self) {
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Worker(worker) = self {
            worker.measuring = false;
        }
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Gl(direct) = self {
            direct.measuring = false;
        }
    }

    pub fn hold_test_fences(&mut self) -> io::Result<()> {
        self.finish_pending()?;
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Gl(direct) = self {
            direct.test_hold = 3;
        }
        Ok(())
    }

    pub fn report_images(&self) {
        #[cfg(feature = "linux-egl-capture")]
        match self {
            Self::Gl(direct) => println!(
                "image GL resident bytes={}",
                direct.renderer.allocated_image_bytes()
            ),
            Self::Worker(w) => w.report_images(),
            Self::Cpu(_) => (),
        }
    }

    pub fn report(&self) {
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Worker(worker) = self {
            worker.report();
        }
        #[cfg(feature = "linux-egl-capture")]
        if let Self::Gl(direct) = self {
            let report =
                |name, select: fn(&ev_draw::linux_egl::TimedFrame) -> std::time::Duration| {
                    let mut us: Vec<_> = direct
                        .frames
                        .iter()
                        .map(|frame| select(frame).as_micros())
                        .collect();
                    us.sort_unstable();
                    if us.is_empty() {
                        return;
                    }
                    let p = |k: usize| us[(us.len() * k).div_ceil(100) - 1];
                    println!(
                        "{name} us n={} p50={} p95={} p99={} max={}",
                        us.len(),
                        p(50),
                        p(95),
                        p(99),
                        p(100)
                    );
                };
            report("GL retained issue", |f| f.issue);
            report("GL retained-page staging/upload", |f| f.retained_upload);
            report("GL atlas upload", |f| f.atlas_upload);
            report("GL frame-local upload", |f| f.frame_local_upload);
            report("GL draw/fence/flush", |f| f.draw_flush);
            if direct.pipelined {
                let mut t: Vec<_> = direct
                    .completions
                    .iter()
                    .map(std::time::Duration::as_micros)
                    .collect();
                t.sort_unstable();
                if !t.is_empty() {
                    let p = |k: usize| t[(t.len() * k).div_ceil(100) - 1];
                    println!(
                        "GL fence observed us n={} p50={} p95={} p99={} max={}",
                        t.len(),
                        p(50),
                        p(95),
                        p(99),
                        p(100)
                    );
                }
                println!(
                    "in-flight high-water={}; saturated attempts={} (including retry frames)",
                    direct.high_water, direct.skipped
                );
            } else {
                report("GL retained complete", |f| f.complete);
            }
            let counts = direct.frames.iter().fold([0; 5], |a, f| {
                [
                    a[0] + f.retained_bytes,
                    a[1] + f.atlas_bytes,
                    a[2] + f.references_bytes,
                    a[3] + f.scope_bytes,
                    a[4] + f.transient_bytes,
                ]
            });
            println!(
                "uploaded over {} frames: retained={} atlas={} refs={} scopes={} transient={}",
                direct.frames.len(),
                counts[0],
                counts[1],
                counts[2],
                counts[3],
                counts[4]
            );
            println!(
                "renderer Rust allocations={} requested bytes={}; driver-library allocations not counted",
                direct.allocations[0], direct.allocations[1]
            );
            let (buffers, mask) = direct.renderer.allocated_gl_bytes();
            println!("allocated GL buffers={buffers} mask={mask} bytes (not physical GPU usage)");
            if let Ok(status) = std::fs::read_to_string("/proc/self/status")
                && let Some(peak) = status.lines().find(|line| line.starts_with("VmHWM:"))
            {
                println!("process peak {peak} including Desk and llvmpipe");
            }
        }
    }

    pub fn snapshot(&self) -> io::Result<Snapshot<'_>> {
        match self {
            Self::Cpu(r) => Ok(Snapshot {
                rgba: std::borrow::Cow::Borrowed(&r.pixels),
                width: r.width,
                height: r.height,
                images_omitted: r.images_omitted,
                reference_segments: Some(r.segments_drawn),
            }),
            #[cfg(feature = "linux-egl-capture")]
            Self::Gl(d) => d.snapshot(),
            #[cfg(feature = "linux-egl-capture")]
            Self::Worker(d) => d.snapshot(),
        }
    }
}

#[cfg(feature = "linux-egl-capture")]
impl Direct {
    fn snapshot(&self) -> io::Result<Snapshot<'static>> {
        let stride = self.width * 4;
        let mut pixels = vec![0; stride * self.height];
        self.renderer
            .read_rgba(&mut pixels)
            .map_err(io::Error::other)?;
        Ok(Snapshot::from_gl(pixels, self.width, self.height))
    }

    fn record(&mut self, reports: [Option<ev_draw::linux_egl::FenceReport>; 2]) {
        if self.measuring {
            self.completions.extend(
                reports
                    .into_iter()
                    .flatten()
                    .map(|r| r.observed_after_issue_start),
            );
        }
    }
}

#[cfg(feature = "linux-egl-capture")]
impl Snapshot<'static> {
    pub fn from_gl(mut pixels: Vec<u8>, width: usize, height: usize) -> Self {
        let stride = width * 4;
        for y in 0..height / 2 {
            let split = (height - y - 1) * stride;
            let (first, last) = pixels.split_at_mut(split);
            first[y * stride..(y + 1) * stride].swap_with_slice(&mut last[..stride]);
        }
        Snapshot {
            rgba: std::borrow::Cow::Owned(pixels),
            width,
            height,
            images_omitted: 0,
            reference_segments: None,
        }
    }
}

impl Presenter for Backend {
    fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
        time: &FrameTime,
    ) -> RenderStats {
        match self {
            Self::Cpu(r) => r.present(frame, palette, window, time),
            #[cfg(feature = "linux-egl-capture")]
            Self::Worker(worker) => worker.present(frame, palette, window),
            #[cfg(feature = "linux-egl-capture")]
            Self::Gl(d) => {
                let before = d.measuring.then(ev_gauge::alloc::thread_counts);
                let outcome = if d.pipelined {
                    if !d.measuring || d.test_hold == 0 {
                        let completed = d.renderer.poll_fences().expect("polled EGL fences");
                        d.record(completed);
                    } else {
                        d.test_hold -= 1;
                    }
                    d.renderer.try_draw(frame, palette)
                } else {
                    d.renderer.draw(frame, palette).map(Some)
                }
                .expect("rendered real Desk frame");
                let Some((stats, measurement)) = outcome else {
                    d.retry = true;
                    if let Some(before) = before {
                        let after = ev_gauge::alloc::thread_counts();
                        d.allocations[0] += after.0 - before.0;
                        d.allocations[1] += after.1 - before.1;
                    }
                    if d.measuring {
                        d.skipped += 1;
                    }
                    #[cfg(feature = "linux-sdl-capture")]
                    if let Some(live) = &mut d.live {
                        live.frames_saturated += 1;
                    }
                    window.request_frame();
                    return RenderStats {
                        skipped: true,
                        ..RenderStats::default()
                    };
                };
                d.retry = measurement.image_upload_pending;
                if d.retry {
                    window.request_frame();
                }
                d.high_water = d.high_water.max(d.renderer.in_flight());
                if let Some(before) = before {
                    let after = ev_gauge::alloc::thread_counts();
                    d.allocations[0] += after.0 - before.0;
                    d.allocations[1] += after.1 - before.1;
                    d.frames.push(measurement);
                }
                #[cfg(feature = "linux-sdl-capture")]
                if let Some(path) = d.live.as_mut().and_then(|l| l.capture.take()) {
                    // An explicit proof capture synchronizes/readbacks, so
                    // it is never enabled in a timed scorer.
                    let result = d
                        .snapshot()
                        .and_then(|frame| super::write_png(&path, &frame));
                    if let Err(error) = result {
                        d.live.as_mut().expect("live capture").error = Some(error.to_string());
                    }
                }
                #[cfg(feature = "linux-sdl-capture")]
                if let Some(live) = &mut d.live {
                    let start = std::time::Instant::now();
                    match d.renderer.swap_window() {
                        Ok(()) => {
                            live.note_swap(start.elapsed());
                        }
                        Err(error) => live.error = Some(error),
                    }
                }
                stats
            }
        }
    }
}
