//! Bounded renderer ownership and frame retirement experiment.
//! A surfaceless EGL or detached SDL/X11 context; retained glyphs and
//! image uploads are resolved by the graphics thread.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{
    RetainedBlocks, RetainedGl,
    surface::{Configure, Surface},
};
use crate::arena::Arena;
use crate::atlas::Atlas;
use crate::color::Palette;
use crate::frame::Frame;
use crate::image::ImageStore;

const SLOTS: usize = 2;

struct Packet {
    frame: Frame,
    palette: Palette,
    submitted: Instant,
    serial: u64,
    configure: Configure,
    capture: bool,
    hold: Duration,
    report: Option<Result<SubmissionReport, String>>,
}

impl Packet {
    fn new() -> Self {
        Self {
            frame: Frame::new(),
            palette: Palette::default(),
            submitted: Instant::now(),
            serial: 0,
            configure: Configure::default(),
            capture: false,
            hold: Duration::ZERO,
            report: None,
        }
    }
}

enum Work {
    Draw(Box<Packet>),
    Readback(mpsc::SyncSender<Result<Vec<u8>, String>>),
}

/// Report only after real GL completion. Not a compositor measurement.
pub struct SubmissionReport {
    pub serial: u64,
    /// Why an obsolete packet was not published.
    pub discarded: Option<DiscardCause>,
    pub pixel_size: (i32, i32),
    pub image_upload_pending: bool,
    pub image_upload_bytes: usize,
    pub retained_instance_bytes: usize,
    pub retained_index_bytes: usize,
    pub transform_bytes: usize,
    /// Transient instances plus their reference entries.
    pub transient_upload_bytes: usize,
    pub glyph_upload_bytes: usize,
    pub image_draws: u32,
    pub image_missing: u32,
    pub image_resident_bytes: usize,
    pub queue: Duration,
    pub issue: Duration,
    pub complete_from_admission: Duration,
    pub fence_wait: Duration,
    pub fence_only: bool,
    pub admitted_at: Instant,
    pub draw_at: Option<Instant>,
    pub draw_clock_ns: Option<u64>,
    /// CPU clock of the GL-calling thread, not Mesa helper threads.
    pub draw_thread_cpu: Option<Duration>,
    pub draw_cpu_wall: Option<Duration>,
    /// Worker CPU across the accepted packet, including issue and swap.
    pub packet_thread_cpu: Option<Duration>,
    pub fence_at: Option<Instant>,
    /// Native swap API duration, not presentation.
    pub swap: Option<Duration>,
    /// Worker monotonic clock at swap return, not display feedback.
    pub swap_ack: Option<Instant>,
    /// RGBA, bottom-up. Only allocated when capture is explicitly requested.
    pub pixels: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiscardCause {
    Atlas,
    Surface,
}

impl SubmissionReport {
    fn discarded(packet: &Packet, queue: Duration, reason: DiscardCause) -> Self {
        Self {
            serial: packet.serial,
            discarded: Some(reason),
            pixel_size: packet.configure.pixels().unwrap_or((0, 0)),
            image_upload_pending: false,
            image_upload_bytes: 0,
            retained_instance_bytes: 0,
            retained_index_bytes: 0,
            transform_bytes: 0,
            transient_upload_bytes: 0,
            glyph_upload_bytes: 0,
            image_draws: 0,
            image_missing: 0,
            image_resident_bytes: 0,
            queue,
            issue: Duration::ZERO,
            complete_from_admission: packet.submitted.elapsed(),
            fence_wait: Duration::ZERO,
            fence_only: false,
            admitted_at: packet.submitted,
            draw_at: None,
            draw_clock_ns: None,
            draw_thread_cpu: None,
            draw_cpu_wall: None,
            packet_thread_cpu: None,
            fence_at: None,
            swap: None,
            swap_ack: None,
            pixels: None,
        }
    }
}

/// Single producer and single exclusive rendering context. The two
/// reusable packets are either free, queued, rendering or returning. The
/// producer never waits for EGL and does not copy retained instances.
/// Shutdown joins the worker; it is not a frame-operation.
pub struct GraphicsWorker {
    arena: Arena,
    surface: Arc<Surface>,
    tx: Option<mpsc::SyncSender<Work>>,
    rx: mpsc::Receiver<Box<Packet>>,
    open: Option<JoinHandle<()>>,
    free: [Option<Box<Packet>>; SLOTS],
    hold_next: Duration,
    #[cfg(feature = "linux-preview")]
    native: Option<super::sdl::Sdl>,
}

#[derive(Clone)]
pub struct GraphicsConfig {
    pub blocks: Arc<RetainedBlocks>,
    pub arena: Arena,
    pub atlas: Atlas,
    pub pixel_size: (i32, i32),
    pub delay: Duration,
    pub images: Option<ImageStore>,
    pub native_swap_first: bool,
}

fn trace_thread_cpu(enabled: bool) -> Option<Duration> {
    #[cfg(feature = "linux-preview")]
    if enabled {
        return ev_gauge::cpu::thread_cpu_time();
    }
    let _ = enabled;
    None
}

fn pause(delay: Duration) {
    if !delay.is_zero() {
        std::thread::sleep(delay);
    }
}

impl GraphicsWorker {
    /// The same arena must not have another active renderer, since
    /// this worker is the sole producer of ordered completion evidence.
    pub fn start(
        config: GraphicsConfig,
        notify: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let GraphicsConfig {
            blocks,
            arena,
            atlas,
            pixel_size,
            delay,
            images,
            native_swap_first: _,
        } = config;
        let graphics_arena = arena.clone();
        Self::launch(
            arena,
            pixel_size,
            notify,
            move || pause(delay),
            (false, false),
            move || {
                let mut renderer =
                    RetainedGl::new(blocks, graphics_arena, atlas, pixel_size.0, pixel_size.1)?;
                if let Some(images) = images {
                    renderer = renderer.with_images(images);
                }
                Ok(renderer)
            },
        )
    }

    #[cfg(test)]
    fn start_inner(
        blocks: Arc<RetainedBlocks>,
        arena: Arena,
        atlas: Atlas,
        pixel_size: (i32, i32),
        notify: impl Fn() + Send + 'static,
        before_draw: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let graphics_arena = arena.clone();
        Self::launch(
            arena,
            pixel_size,
            notify,
            before_draw,
            (false, false),
            move || RetainedGl::new(blocks, graphics_arena, atlas, pixel_size.0, pixel_size.1),
        )
    }

    /// SDL's native window and event owner remains on the calling
    /// thread. Only its detached X11 GL context binds to the worker.
    ///
    /// # Safety
    /// This must run on the process's initial thread before any Xlib or
    /// SDL video call. No outside code may change SDL's window or context
    /// while the worker owns the binding. This is a dedicated lab binary
    /// path, not a generic SDL or Wayland threading contract.
    #[cfg(feature = "linux-preview")]
    pub unsafe fn start_x11(
        config: GraphicsConfig,
        notify: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        // SAFETY: the caller provides the same native video contract.
        unsafe { Self::start_x11_with_title(config, super::sdl::DIAGNOSTIC_TITLE, notify) }
    }

    /// Creates the X11 window with the supplied title before showing it.
    ///
    /// # Safety
    /// The initial-thread and ownership requirements of [`Self::start_x11`] apply.
    #[cfg(feature = "linux-preview")]
    pub unsafe fn start_x11_with_title(
        config: GraphicsConfig,
        title: &std::ffi::CStr,
        notify: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let GraphicsConfig {
            blocks,
            arena,
            atlas,
            pixel_size,
            delay,
            images,
            native_swap_first,
        } = config;
        // SAFETY: caller provides the fresh-process native video contract above.
        let (window, checkout) =
            unsafe { super::sdl::Sdl::new_x11_checkout(pixel_size.0, pixel_size.1, title)? };
        let graphics_arena = arena.clone();
        let mut worker = Self::launch(
            arena,
            pixel_size,
            notify,
            move || pause(delay),
            (true, native_swap_first),
            move || {
                let mut renderer = RetainedGl::new_x11_worker(
                    checkout,
                    blocks,
                    graphics_arena,
                    atlas,
                    pixel_size.0,
                    pixel_size.1,
                )?;
                if let Some(images) = images {
                    renderer = renderer.with_images(images);
                }
                Ok(renderer)
            },
        )?;
        worker.native = Some(window);
        Ok(worker)
    }

    #[cfg(feature = "linux-preview")]
    pub fn native_events(&mut self) -> Result<super::SdlWake, String> {
        self.native
            .as_mut()
            .ok_or("no worker window")?
            .enable_events()
    }

    #[cfg(feature = "linux-preview")]
    pub fn set_cursor(&self, cursor: super::SdlCursor) {
        if let Some(owner) = &self.native {
            owner.set_cursor(cursor);
        }
    }

    #[cfg(feature = "linux-preview")]
    pub fn publish_copy(&self, text: &str) -> Result<(), String> {
        self.native
            .as_ref()
            .ok_or("no worker window")?
            .publish_copy(text)
    }

    #[cfg(feature = "linux-preview")]
    pub fn window_event(
        &self,
        wait_ms: i32,
        measure: bool,
    ) -> Result<Option<super::SdlStamped>, String> {
        self.native
            .as_ref()
            .ok_or("no worker window")?
            .event(wait_ms, measure)
    }

    #[cfg(feature = "linux-preview")]
    pub fn native_dimensions(&self) -> Option<super::SdlSize> {
        self.native.as_ref().map(super::sdl::Sdl::dimensions)
    }

    #[cfg(feature = "linux-preview")]
    pub fn native_configure(&mut self, size: Option<(i32, i32)>) -> Result<bool, String> {
        self.native.as_ref().ok_or("no native worker window")?;
        self.surface.publish(size)
    }

    #[allow(clippy::too_many_lines)] // keep worker boot, packet processing, and shutdown in one ownership scope
    fn launch(
        arena: Arena,
        pixel_size: (i32, i32),
        notify: impl Fn() + Send + 'static,
        before_draw: impl Fn() + Send + 'static,
        (native, swap_first): (bool, bool),
        init: impl FnOnce() -> Result<RetainedGl, String> + Send + 'static,
    ) -> Result<Self, String> {
        let surface = Arc::new(Surface::new(pixel_size)?);
        let published = surface.clone();
        let (tx, incoming) = mpsc::sync_channel::<Work>(SLOTS);
        let (outgoing, rx) = mpsc::sync_channel::<Box<Packet>>(SLOTS);
        let (boot, checked) = mpsc::sync_channel(1);
        let open = std::thread::Builder::new()
            .name("desk-linux-gl".to_owned())
            .spawn(move || {
                // The sole GL context is initialized or bound here. A
                // native window owner is kept alive until we detach and join.
                let (w, h) = pixel_size;
                let mut renderer = match init() {
                    Ok(renderer) => renderer,
                    Err(error) => {
                        let _ = boot.send(Err(error));
                        return;
                    }
                };
                let trace = native && std::env::var_os("EV_LINUX_SDL_TRACE").is_some();
                let trace_cpu =
                    trace && std::env::var_os("EV_LINUX_SDL_TRACE_THREAD_CPU").is_some();
                let fence_only = native && std::env::var_os("EV_LINUX_X11_FENCE_ONLY").is_some();

                if trace
                    && std::env::var_os("EV_LINUX_SDL_TRACE_GPU").is_some()
                    && let Err(error) = renderer.enable_draw_clock()
                {
                    let _ = boot.send(Err(error));
                    return;
                }
                if boot.send(Ok(())).is_err() {
                    return;
                }
                while let Ok(work) = incoming.recv() {
                    let mut packet = match work {
                        Work::Draw(packet) => packet,
                        Work::Readback(reply) => {
                            if native {
                                let _ = reply.try_send(Err(
                                    "native readback needs a drawn frame before swap".into(),
                                ));
                                continue;
                            }
                            #[allow(clippy::cast_sign_loss)]
                            // Surface::new validated the startup dimensions
                            let mut pixels = vec![0; w as usize * h as usize * 4];
                            let result = renderer.read_rgba(&mut pixels).map(|()| pixels);
                            let _ = reply.try_send(result);
                            continue;
                        }
                    };
                    let result = (|| {
                        let queue = packet.submitted.elapsed();
                        let packet_cpu_start = trace_thread_cpu(trace_cpu);
                        before_draw();
                        pause(packet.hold);
                        if published.current() != packet.configure {
                            renderer.discard_reserved(packet.serial);
                            return Ok(SubmissionReport::discarded(
                                &packet,
                                queue,
                                DiscardCause::Surface,
                            ));
                        }
                        if !renderer.checkout_reserved_atlas(&packet.frame) {
                            renderer.discard_reserved(packet.serial);
                            return Ok(SubmissionReport::discarded(
                                &packet,
                                queue,
                                DiscardCause::Atlas,
                            ));
                        }
                        let size = packet
                            .configure
                            .pixels()
                            .ok_or("admitted only with a drawable")?;
                        renderer.configure(size)?;
                        let draw_at = trace.then(Instant::now);
                        let draw_cpu_start = trace_thread_cpu(trace_cpu);
                        let (stats, timings) = renderer
                            .try_draw_reserved(&packet.frame, &packet.palette, Some(packet.serial))?
                            .ok_or("worker slot invariant")?;
                        let draw_thread_cpu = draw_cpu_start
                            .and_then(|start| trace_thread_cpu(trace_cpu)?.checked_sub(start));
                        let draw_cpu_wall =
                            draw_thread_cpu.and_then(|_| draw_at.map(|start| start.elapsed()));
                        // This A/B changes only the order of swap and GL
                        // completion observation. Capture always uses the
                        // pre-swap framebuffer. Resources remain reserved
                        // until the same fence retires in both variants.
                        #[cfg(feature = "linux-preview")]
                        let early = if native
                            && swap_first
                            && !packet.capture
                            && published.current() == packet.configure
                        {
                            let at = Instant::now();
                            renderer.swap_window()?;
                            let ack = Instant::now();
                            Some((ack - at, ack))
                        } else {
                            None
                        };
                        #[cfg(not(feature = "linux-preview"))]
                        let early: Option<(Duration, Instant)> = {
                            let _ = swap_first;
                            None
                        };
                        let wait_at = Instant::now();
                        let done = if fence_only {
                            renderer.wait_worker_fence()?
                        } else {
                            renderer.finish_pending()?[0].ok_or("unobserved graphics serial")?
                        };
                        let fence_wait = wait_at.elapsed();
                        if done.serial != packet.serial {
                            return Err("unexpected retirement serial".to_owned());
                        }
                        let complete_from_admission = packet.submitted.elapsed();
                        let pixels = if packet.capture && !timings.image_upload_pending {
                            // Renderer already validated these dimensions.
                            #[allow(clippy::cast_sign_loss)]
                            let mut pixels = vec![0; size.0 as usize * size.1 as usize * 4];
                            renderer.read_rgba(&mut pixels)?;
                            Some(pixels)
                        } else {
                            None
                        };
                        if early.is_none() && published.current() != packet.configure {
                            // Fence already observed; no obsolete window swap.
                            return Ok(SubmissionReport::discarded(
                                &packet,
                                queue,
                                DiscardCause::Surface,
                            ));
                        }
                        #[cfg(feature = "linux-preview")]
                        let (swap, swap_ack) = if let Some((duration, ack)) = early {
                            (Some(duration), Some(ack))
                        } else if native {
                            let at = Instant::now();
                            renderer.swap_window()?;
                            let ack = Instant::now();
                            (Some(ack - at), Some(ack))
                        } else {
                            (None, None)
                        };
                        #[cfg(not(feature = "linux-preview"))]
                        let (swap, swap_ack) = (None, None);
                        // Each transient instance has one eight-byte reference.
                        let transient_index = timings.transient_bytes
                            / size_of::<crate::instance::Instance>()
                            * size_of::<[u32; 2]>();
                        Ok(SubmissionReport {
                            serial: packet.serial,
                            discarded: None,
                            pixel_size: size,
                            image_upload_pending: timings.image_upload_pending,
                            image_upload_bytes: timings.image_upload_bytes,
                            retained_instance_bytes: timings.retained_bytes,
                            retained_index_bytes: timings.references_bytes - transient_index,
                            transform_bytes: timings.scope_bytes,
                            transient_upload_bytes: timings.transient_bytes + transient_index,
                            glyph_upload_bytes: timings.atlas_bytes,
                            image_draws: stats.images,
                            image_missing: stats.images_missing,
                            image_resident_bytes: renderer.allocated_image_bytes(),
                            queue,
                            issue: timings.issue,
                            complete_from_admission,
                            fence_wait,
                            fence_only,
                            admitted_at: packet.submitted,
                            draw_at,
                            draw_clock_ns: done.draw_clock_ns,
                            draw_thread_cpu,
                            draw_cpu_wall,
                            packet_thread_cpu: packet_cpu_start
                                .and_then(|start| trace_thread_cpu(trace_cpu)?.checked_sub(start)),
                            fence_at: trace.then_some(wait_at),
                            swap,
                            swap_ack,
                            pixels,
                        })
                    })();
                    let failed = result.is_err();
                    packet.report = Some(result);
                    // Only two packets exist, so the bounded return queue
                    // always has capacity for this one.
                    if outgoing.try_send(packet).is_err() {
                        break;
                    }
                    notify();
                    if failed {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        match checked.recv() {
            Ok(Ok(())) => Ok(Self {
                arena,
                surface,
                tx: Some(tx),
                rx,
                open: Some(open),
                free: std::array::from_fn(|_| Some(Box::new(Packet::new()))),
                hold_next: Duration::ZERO,
                #[cfg(feature = "linux-preview")]
                native: None,
            }),
            result => {
                let _ = open.join();
                result.unwrap_or_else(|_| Err("graphics worker did not start".into()))?;
                unreachable!("success handled above")
            }
        }
    }

    /// Fault injection for the next accepted lab packet only.
    pub fn hold_next(&mut self, duration: Duration) {
        self.hold_next = duration.min(Duration::from_secs(4));
    }

    /// Returns None when both slots are occupied. Leave the newest frame
    /// wanted in that case and retry on a completion wake. The caller
    /// must reap returned packets before retrying.
    pub fn try_submit(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        capture: bool,
    ) -> Result<Option<u64>, String> {
        let configure = self.surface.current();
        let Some((w, h)) = configure.pixels() else {
            return Ok(None);
        };
        let size = frame.size();
        let scale = frame.scale().0;
        #[allow(clippy::cast_precision_loss, clippy::float_cmp)]
        // require an exact match in rounded drawable pixels
        if (size.w * scale).round() != w as f32 || (size.h * scale).round() != h as f32 {
            return Ok(None);
        }
        let Some(slot) = self.free.iter_mut().find(|s| s.is_some()) else {
            return Ok(None);
        };
        let mut packet = slot.take().expect("checked free packet");
        // Reserve on the producer thread before transferring borrowed
        // frame metadata. Without the serial a worker could see a range
        // that the foreground already released and reused.
        let serial = self.arena.begin_frame();
        packet.submitted = Instant::now();
        packet.serial = serial;
        packet.configure = configure;
        packet.frame.copy_submission_from(frame);
        packet.palette.clone_from(palette);
        packet.capture = capture;
        packet.hold = std::mem::take(&mut self.hold_next);
        self.tx
            .as_ref()
            .expect("worker not shut down")
            .try_send(Work::Draw(packet))
            .map_err(|_| "graphics worker unavailable".to_owned())?;
        Ok(Some(serial))
    }

    /// Untimed proof only. Reads the already completed framebuffer.
    /// Requires all submissions to have been reaped; the producer may
    /// not call this from an event or present callback.
    pub fn readback_idle(&self) -> Result<Vec<u8>, String> {
        if self.free.iter().any(Option::is_none) {
            return Err("finish graphics work before readback".into());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx
            .as_ref()
            .expect("worker not shut down")
            .try_send(Work::Readback(tx))
            .map_err(|_| "graphics readback unavailable".to_owned())?;
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "graphics readback did not complete".to_owned())?
    }

    /// Returns an available report and puts its packet back into the free
    /// pool. Does not block waiting for the graphics worker.
    pub fn try_reap(&mut self) -> Result<Option<SubmissionReport>, String> {
        match self.rx.try_recv() {
            Ok(packet) => self.reclaim(packet).map(Some),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err("graphics worker disconnected".into()),
        }
    }

    fn reclaim(&mut self, mut packet: Box<Packet>) -> Result<SubmissionReport, String> {
        let report = packet.report.take().expect("completed packet");
        *self
            .free
            .iter_mut()
            .find(|s| s.is_none())
            .expect("a submitted slot") = Some(packet);
        report
    }
}

impl Drop for GraphicsWorker {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(worker) = self.open.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ChunkBuilder;
    use crate::color::Rgba;
    use crate::frame::Slot;
    use crate::geom::{Point, Rect, Scale, Size};
    use crate::instance::Instance;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn held_worker_does_not_block_admission_or_lose_the_last_frame() {
        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), 256);
        let (hold, entered) = mpsc::sync_channel(1);
        let (release, gate) = mpsc::sync_channel(1);
        let wakes = Arc::new(AtomicUsize::new(0));
        let calls = AtomicUsize::new(0);
        let mut worker = GraphicsWorker::start_inner(
            blocks,
            arena.clone(),
            Atlas::default(),
            (32, 24),
            {
                let wakes = wakes.clone();
                move || {
                    wakes.fetch_add(1, Ordering::Relaxed);
                }
            },
            move || {
                if calls.fetch_add(1, Ordering::Relaxed) == 0 && hold.send(()).is_ok() {
                    gate.recv_timeout(Duration::from_secs(3))
                        .expect("worker test release");
                }
            },
        )
        .unwrap();
        let mut f = Frame::new();
        let size = Size { w: 32.0, h: 24.0 };
        let color = |v| Rgba::hex(v);
        let black = color(0x0000_00ff);
        let p = Palette::default();
        f.begin(size, Scale(1.0), black);
        let slot = f.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        let mut chunk = ChunkBuilder::new();
        chunk.back(Instance::quad(
            Rect::new(0.0, 0.0, 32.0, 24.0),
            color(0x1100_00ff).into(),
        ));
        let chunk = chunk.finish(size, &arena);
        let queued_range = chunk.back();
        f.draw(&chunk, slot);
        let first = worker.try_submit(&f, &p, true);
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(chunk);
        let pressure = arena.upload(&[Instance::quad(
            Rect::new(0.0, 0.0, 32.0, 24.0),
            color(0xcdcd_cdff).into(),
        )]);
        f.begin(size, Scale(1.0), color(0x0022_00ff));
        let second = worker.try_submit(&f, &p, true);
        f.begin(size, Scale(1.0), color(0x0000_33ff));
        let saturated = worker.try_submit(&f, &p, true);
        // Always release the held renderer before ordinary assertions.
        release.send(()).unwrap();
        assert_ne!(queued_range, pressure.range(), "queued range was reusable");
        assert_eq!(first.unwrap(), Some(1));
        assert_eq!(second.unwrap(), Some(2));
        assert!(saturated.unwrap().is_none());
        for (serial, expected) in [(1, [0x11, 0, 0, 0xff]), (2, [0, 0x22, 0, 0xff])] {
            let packet = worker.rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let report = worker.reclaim(packet).unwrap();
            assert_eq!(report.serial, serial);
            assert!(
                report
                    .pixels
                    .unwrap()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| *p == expected)
            );
        }
        let reused = arena.upload(&[Instance::default()]);
        assert_eq!(reused.range(), queued_range, "old range was not retired");
        assert_eq!(worker.try_submit(&f, &p, true).unwrap(), Some(3));
        let packet = worker.rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let report = worker.reclaim(packet).unwrap();
        assert_eq!(report.serial, 3);
        assert!(
            report
                .pixels
                .unwrap()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0, 0, 0x33, 0xff])
        );
        drop(worker);
        assert_eq!(wakes.load(Ordering::Relaxed), 3);
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn reset_discards_queued_and_mixed_atlas_slots_but_fresh_frame_draws() {
        use crate::atlas::{GlyphKey, GlyphSlot};
        use crate::text::FontId;

        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), 256);
        let atlas = Atlas::with_page_limit(12, 1);
        let glyph = |id| {
            atlas.glyph(
                GlyphKey {
                    font: FontId(0),
                    glyph: id,
                    size_q: 16,
                    subpixel: 0,
                },
                &mut |b| {
                    b.width = 4;
                    b.height = 4;
                    b.data.resize(16, 255);
                },
            )
        };
        let old = glyph(1);
        let (hold, entered) = mpsc::sync_channel(1);
        let (release, gate) = mpsc::sync_channel(1);
        let calls = AtomicUsize::new(0);
        let mut worker = GraphicsWorker::start_inner(
            blocks,
            arena.clone(),
            atlas.clone(),
            (16, 16),
            || {},
            move || {
                if calls.fetch_add(1, Ordering::Relaxed) == 0 && hold.send(()).is_ok() {
                    gate.recv_timeout(Duration::from_secs(3))
                        .expect("test reset");
                }
            },
        )
        .unwrap();
        let mut f = Frame::new();
        let size = Size { w: 16.0, h: 16.0 };
        let black = Rgba::hex(0x0000_00ff);
        let red = Rgba::hex(0xff00_00ff);
        let paint = |g: GlyphSlot| Instance::glyph(Rect::new(4.0, 4.0, 4.0, 4.0), g, red.into());
        let p = Palette::default();
        f.begin(size, Scale(1.0), black);
        let slot = f.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        let mut old_spans = ChunkBuilder::new();
        old_spans.fore(paint(old));
        let old_spans = old_spans.finish(size, &arena);
        f.draw_spans(&old_spans, slot);
        let r = worker.try_submit(&f, &p, true);
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        let fresh = (2..128)
            .find_map(|id| {
                let g = glyph(id);
                (atlas.epoch() != 0).then_some(g)
            })
            .unwrap();
        // Ensure the retained glyph (fresh max) does not hide the
        // stale transient (old minimum) when checking the mixed packet.
        f.begin(size, Scale(1.0), black);
        let slot = f.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        f.over(paint(old), slot);
        let mut chunk = ChunkBuilder::new();
        chunk.fore(paint(fresh));
        let chunk = chunk.finish(size, &arena);
        f.draw(&chunk, slot);
        let mixed = worker.try_submit(&f, &p, true);
        release.send(()).unwrap();
        assert_eq!(r.unwrap(), Some(1));
        assert_eq!(mixed.unwrap(), Some(2));
        for serial in [1, 2] {
            let packet = worker.rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let report = worker.reclaim(packet).unwrap();
            assert_eq!(report.serial, serial);
            assert!(report.discarded == Some(DiscardCause::Atlas) && report.pixels.is_none());
        }
        f.begin(size, Scale(1.0), black);
        let slot = f.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        f.draw_spans(&chunk, slot);
        assert_eq!(worker.try_submit(&f, &p, true).unwrap(), Some(3));
        let packet = worker.rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let report = worker.reclaim(packet).unwrap();
        assert_eq!(report.discarded, None);
        let pixels = report.pixels.unwrap();
        let at = ((15 - 5) * 16 + 5) * 4;
        assert_eq!(&pixels[at..at + 4], &[255, 0, 0, 255]);
    }

    #[cfg(feature = "linux-preview")]
    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn queued_surface_serials_do_not_revive_after_resize_a_b_a() {
        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), 256);
        let (hold, entered) = mpsc::sync_channel(1);
        let (release, gate) = mpsc::sync_channel(1);
        let calls = AtomicUsize::new(0);
        let mut worker = GraphicsWorker::start_inner(
            blocks,
            arena,
            Atlas::default(),
            (16, 16),
            || {},
            move || {
                if calls.fetch_add(1, Ordering::Relaxed) == 0 && hold.send(()).is_ok() {
                    gate.recv_timeout(Duration::from_secs(3))
                        .expect("test configure");
                }
            },
        )
        .unwrap();
        let palette = Palette::default();
        let mut frame = Frame::new();
        frame.begin(
            Size { w: 16.0, h: 16.0 },
            Scale(1.0),
            Rgba::hex(0x7711_00ff),
        );
        let r = worker.try_submit(&frame, &palette, true);
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.surface.publish(Some((12, 10))).unwrap();
        let wrong_dimensions = worker.try_submit(&frame, &palette, true);
        worker.surface.publish(Some((16, 16))).unwrap();
        let replacement = worker.try_submit(&frame, &palette, true);
        release.send(()).unwrap();
        assert_eq!(r.unwrap(), Some(1));
        assert_eq!(
            wrong_dimensions.unwrap(),
            None,
            "old dimensions did not consume a serial"
        );
        assert_eq!(replacement.unwrap(), Some(2));
        let packet = worker.rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let report = worker.reclaim(packet).unwrap();
        assert_eq!(report.discarded, Some(DiscardCause::Surface));
        assert!(report.pixels.is_none());
        let packet = worker.rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let report = worker.reclaim(packet).unwrap();
        assert_eq!(
            (report.serial, report.pixel_size, report.discarded),
            (2, (16, 16), None)
        );
        assert!(
            report
                .pixels
                .unwrap()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| *p == [0x77, 0x11, 0, 0xff])
        );
    }
}
