//! Real Desk frames through the bounded surfaceless graphics worker.
use ev_desk::app::Desk;
use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::linux_egl::{DiscardCause, GraphicsWorker, SubmissionReport};
use ev_draw::render::RenderStats;
use ev_host::{Host, Script, Window, WindowId};
use ev_ui::Driver;
use std::io;
use std::time::{Duration, Instant};

use super::presenter::{Backend, Snapshot};

// these flags track separate requests, modes, and packet state.
#[allow(clippy::struct_excessive_bools)]
pub struct Worker {
    renderer: GraphicsWorker,
    width: usize,
    height: usize,
    newest: u64,
    swapped: u64,
    swap_ack: Option<Instant>,
    has_current_packet: bool,
    retry: bool,
    queued: usize,
    pub measuring: bool,
    busy: usize,
    discards: [usize; 2],
    counts: [u64; 2],
    submit: Vec<Duration>,
    reports: Vec<SubmissionReport>,
    image_activity: [usize; 4],
    native: bool,
    capture: bool,
    capture_serial: Option<u64>,
    pixels: Option<Snapshot<'static>>,
    #[cfg(feature = "linux-sdl-capture")]
    pub live: Option<super::presenter::LiveStats>,
    #[cfg(feature = "linux-sdl-capture")]
    png: Option<super::capture_writer::Writer>,
    #[cfg(feature = "linux-sdl-capture")]
    trace: Option<super::timeline::Timeline>,
}

impl Worker {
    pub fn new(renderer: GraphicsWorker, width: usize, height: usize, native: bool) -> Self {
        Self {
            renderer,
            width,
            height,
            newest: 0,
            swapped: 0,
            swap_ack: None,
            has_current_packet: false,
            retry: false,
            queued: 0,
            measuring: false,
            busy: 0,
            discards: [0; 2],
            counts: [0; 2],
            submit: Vec::with_capacity(64),
            reports: Vec::with_capacity(32),
            image_activity: [0; 4],
            native,
            capture: false,
            capture_serial: None,
            pixels: None,
            #[cfg(feature = "linux-sdl-capture")]
            live: None,
            #[cfg(feature = "linux-sdl-capture")]
            png: None,
            #[cfg(feature = "linux-sdl-capture")]
            trace: None,
        }
    }

    pub fn start_measure(&mut self) {
        assert_eq!(self.queued, 0, "measurement starts after settling warm-up");
        self.measuring = true;
        self.busy = 0;
        self.discards = [0; 2];
        self.counts = [0; 2];
        self.submit.clear();
        self.reports.clear();
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn enable_window_events(&mut self) -> io::Result<ev_draw::linux_egl::SdlWake> {
        self.renderer.native_events().map_err(io::Error::other)
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn set_cursor(&self, cursor: ev_draw::linux_egl::SdlCursor) {
        self.renderer.set_cursor(cursor);
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn publish_copy(&self, text: &str) -> io::Result<()> {
        self.renderer.publish_copy(text).map_err(io::Error::other)
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn window_event(
        &self,
        ms: i32,
        measure: bool,
    ) -> io::Result<Option<ev_draw::linux_egl::SdlStamped>> {
        self.renderer
            .window_event(ms, measure)
            .map_err(io::Error::other)
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn hit_serials(&self) -> (u64, u64) {
        (self.swapped, self.newest)
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn new_gesture_is_current(&self, stamped: Option<Instant>) -> bool {
        self.has_current_packet
            && self.swapped == self.newest
            && self
                .swap_ack
                .zip(stamped)
                .is_some_and(|(ack, at)| ack <= at)
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn hold_probe(&mut self) {
        self.renderer.hold_next(Duration::from_secs(4));
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn native_dimensions(&self) -> Option<ev_draw::linux_egl::SdlSize> {
        self.renderer.native_dimensions()
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn native_configure(&mut self, size: Option<(i32, i32)>) -> io::Result<bool> {
        let changed = self
            .renderer
            .native_configure(size)
            .map_err(io::Error::other)?;
        if changed {
            self.has_current_packet = false;
        }
        Ok(changed)
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn request_capture(&mut self) {
        self.capture = true;
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn request_live_capture(&mut self, path: std::path::PathBuf) -> io::Result<bool> {
        if self.capture || self.capture_serial.is_some() {
            return Ok(false);
        }
        if self.png.is_none() {
            self.png = Some(super::capture_writer::Writer::new()?);
        }
        if self.png.as_mut().expect("PNG writer created").pending()? {
            return Ok(false);
        }
        self.live
            .as_mut()
            .ok_or_else(|| io::Error::other("not a live capture"))?
            .capture = Some(path);
        self.request_capture();
        Ok(true)
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn finish_live(&mut self) -> io::Result<super::presenter::LiveStats> {
        self.reap()?;
        // The live loop is already stopped. If F12 had been admitted,
        // give the worker a bounded chance to return that diagnostic.
        let deadline = Instant::now() + Duration::from_secs(3);
        while self.capture_serial.is_some() || (self.trace.is_some() && self.queued > 0) {
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "diagnostic capture/trace did not complete before shutdown",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
            self.reap()?;
        }
        if self.capture {
            return Err(io::Error::other(
                "window closed before diagnostic capture could be drawn",
            ));
        }
        if let Some(png) = self.png.take() {
            png.finish()?;
        }
        if let Some(trace) = self.trace.take() {
            trace.write()?;
        }
        Ok(self.live.take().unwrap_or_default())
    }

    pub fn reap(&mut self) -> io::Result<()> {
        while let Some(mut report) = self.renderer.try_reap().map_err(io::Error::other)? {
            self.queued -= 1;
            #[cfg(feature = "linux-sdl-capture")]
            if let Some(trace) = &mut self.trace {
                trace.result(&report);
            }
            if let Some(ack) = report.swap_ack {
                self.swapped = report.serial;
                self.swap_ack = Some(ack);
            }
            if self.capture_serial == Some(report.serial) {
                self.capture_serial = None;
                if report.discarded.is_some() || report.image_upload_pending {
                    self.capture = true;
                    self.retry = true;
                }
            }
            if let Some(pixels) = report.pixels.take() {
                let (w, h) = report.pixel_size;
                // a pixel readback carries nonnegative surface dimensions.
                #[allow(clippy::cast_sign_loss)]
                let (w, h) = (w as usize, h as usize);
                #[cfg(feature = "linux-sdl-capture")]
                if let Some(path) = self.live.as_mut().and_then(|live| live.capture.take()) {
                    self.png
                        .as_mut()
                        .expect("diagnostic writer requested")
                        .submit(path, pixels, (w, h))?;
                } else {
                    self.pixels = Some(Snapshot::from_gl(pixels, w, h));
                }
                #[cfg(not(feature = "linux-sdl-capture"))]
                {
                    self.pixels = Some(Snapshot::from_gl(pixels, w, h));
                }
            }
            #[cfg(feature = "linux-sdl-capture")]
            if let Some(live) = &mut self.live
                && let Some(swap) = report.swap
            {
                live.note_swap(swap);
                if let Some(metrics) = &mut live.timing {
                    metrics.worker.queue.record(report.queue);
                    metrics.worker.issue.record(report.issue);
                    metrics.worker.fence.record(report.fence_wait);
                    if let Some(ack) = report.swap_ack {
                        metrics.worker.note_ack(ack);
                    }
                    metrics.worker.retire.record(report.complete_from_admission);
                }
            }
            if report.image_upload_pending && report.serial == self.newest {
                self.retry = true;
            }
            self.image_activity[0] += report.image_upload_bytes;
            self.image_activity[1] += usize::from(report.image_upload_bytes > 0);
            self.image_activity[2] += report.image_draws as usize;
            self.image_activity[3] = self.image_activity[3].max(report.image_resident_bytes);
            if let Some(reason) = report.discarded {
                if report.serial == self.newest {
                    self.retry = true;
                }
                if self.measuring {
                    self.discards[match reason {
                        DiscardCause::Atlas => 0,
                        DiscardCause::Surface => 1,
                    }] += 1;
                }
            }
            if self.measuring {
                self.reports.push(report);
            }
        }
        Ok(())
    }

    pub fn present(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        window: &mut dyn Window,
    ) -> RenderStats {
        let start = Instant::now();
        let before = self.measuring.then(ev_gauge::alloc::thread_counts);
        self.reap().expect("healthy graphics worker");
        let skipped = if let Some(serial) = self
            .renderer
            .try_submit(frame, palette, self.capture)
            .expect("submitted frame layout")
        {
            self.newest = serial;
            self.has_current_packet = true;
            self.queued += 1;
            if std::mem::take(&mut self.capture) {
                self.capture_serial = Some(serial);
            }
            self.retry = false;
            false
        } else {
            self.has_current_packet = false;
            self.retry = true;
            if self.measuring {
                self.busy += 1;
            }
            #[cfg(feature = "linux-sdl-capture")]
            if let Some(live) = &mut self.live {
                live.frames_saturated += 1;
            }
            if !self.native {
                window.request_frame();
            }
            true
        };
        if let Some(before) = before {
            let after = ev_gauge::alloc::thread_counts();
            self.counts[0] += after.0 - before.0;
            self.counts[1] += after.1 - before.1;
            self.submit.push(start.elapsed());
        }
        RenderStats {
            skipped,
            ..RenderStats::default()
        }
    }

    pub fn report_images(&self) {
        println!(
            "image GL upload={} bytes in {} frames; drew {} images, peak requested GL image storage={}",
            self.image_activity[0],
            self.image_activity[1],
            self.image_activity[2],
            self.image_activity[3]
        );
    }

    pub fn report(&self) {
        let done = self.reports.iter().filter(|r| r.discarded.is_none());
        print_latency("worker foreground admission", self.submit.iter().copied());
        print_latency("worker queued", done.clone().map(|r| r.queue));
        print_latency("worker GL issue", done.clone().map(|r| r.issue));
        print_latency(
            "worker accepted-to-completed",
            done.map(|r| r.complete_from_admission),
        );
        println!(
            "worker completed={} atlas-discarded={} surface-discarded={} busy attempts={}; foreground admission Rust allocations={} bytes={}; not presented frames",
            self.reports.len() - self.discards.iter().sum::<usize>(),
            self.discards[0],
            self.discards[1],
            self.busy,
            self.counts[0],
            self.counts[1]
        );
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn start_live(&mut self, measure: bool, trace: Option<std::path::PathBuf>) {
        self.trace = trace.map(super::timeline::Timeline::new);
        self.measuring = false;
        self.pixels = None;
        self.live = Some(super::presenter::LiveStats::new(measure));
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn trace_input(&mut self, sequence: u64, demanded: bool, at: Instant, span: Duration) {
        if let Some(trace) = &mut self.trace {
            trace.input(sequence, demanded, at, span);
        }
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn trace_admission(
        &mut self,
        serial: u64,
        at: Instant,
        span: Duration,
        inputs: super::timeline::InputDemand,
        cpu: Option<Duration>,
    ) {
        if let Some(trace) = &mut self.trace {
            trace.admission(serial, at, span, inputs, cpu);
        }
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn trace_pending(&mut self, inputs: super::timeline::InputDemand) {
        if let Some(trace) = &mut self.trace {
            trace.pending(inputs);
        }
    }

    /// A frame callback builds layout and advances hit geometry; leave it
    /// pending while every GPU packet is occupied rather than knowingly
    /// running that whole callback only for its submit to fail.
    #[cfg(feature = "linux-sdl-capture")]
    pub fn can_admit_live_frame(&self) -> bool {
        self.queued < 2
    }

    #[cfg(feature = "linux-sdl-capture")]
    pub fn live_tick(&mut self) -> io::Result<bool> {
        self.reap()?;
        Ok(self.retry && self.queued < 2)
    }

    pub fn snapshot(&self) -> io::Result<Snapshot<'static>> {
        if self.native {
            return self
                .pixels
                .clone()
                .ok_or_else(|| io::Error::other("native proof requires a pre-swap capture"));
        }
        let rgba = self.renderer.readback_idle().map_err(io::Error::other)?;
        Ok(Snapshot::from_gl(rgba, self.width, self.height))
    }
}

fn print_latency(label: &str, values: impl Iterator<Item = Duration>) {
    let mut micros: Vec<_> = values.map(|d| d.as_micros()).collect();
    if micros.is_empty() {
        return;
    }
    micros.sort_unstable();
    let rank = |p: usize| micros[(p * micros.len()).div_ceil(100) - 1];
    println!(
        "{label} us n={} p50={} p95={} p99={} max={}",
        micros.len(),
        rank(50),
        rank(95),
        rank(99),
        rank(100)
    );
}

/// Offline proof/scorer only: wait outside UI and draw calls for the last
/// model state (which may have saturated), without injecting more input.
pub fn settle(script: &mut Script<Driver<Desk, Backend>>, id: WindowId) -> io::Result<()> {
    let start = Instant::now();
    loop {
        let (queued, retry) = match script.handler_mut().presenter_mut() {
            Backend::Worker(worker) => {
                worker.reap()?;
                (worker.queued, worker.retry)
            }
            _ => return Ok(()),
        };
        if !retry && queued == 0 {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(4) {
            return Err(io::Error::other(
                "graphics worker did not settle the newest frame",
            ));
        }
        if retry && queued < 2 {
            if let Some(window) = script.host_mut().window(id) {
                window.request_frame();
            }
            script.wake_pending();
            script.frame_now(id);
        } else {
            std::thread::sleep(Duration::from_micros(250));
        }
    }
}
