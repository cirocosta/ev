//! Bounded renderer ownership and frame retirement experiment.
//! This worker has a surfaceless EGL target, not a window. It rejects
//! glyphs/images until Frame can carry an immutable atlas/image epoch.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{RetainedBlocks, RetainedGl};
use crate::arena::Arena;
use crate::atlas::Atlas;
use crate::color::Palette;
use crate::frame::Frame;

const SLOTS: usize = 2;

struct Packet {
    frame: Frame,
    palette: Palette,
    submitted: Instant,
    serial: u64,
    capture: bool,
    report: Option<Result<SubmissionReport, String>>,
}

impl Packet {
    fn new() -> Self {
        Self {
            frame: Frame::new(),
            palette: Palette::default(),
            submitted: Instant::now(),
            serial: 0,
            capture: false,
            report: None,
        }
    }
}

/// Report only after real GL completion. Not a compositor measurement.
pub struct SubmissionReport {
    pub serial: u64,
    pub queue: Duration,
    pub issue: Duration,
    pub complete_from_admission: Duration,
    /// RGBA, bottom-up. Only allocated when capture is explicitly requested.
    pub pixels: Option<Vec<u8>>,
}

/// Single producer and single exclusive rendering context. The two
/// reusable packets are either free, queued, rendering or returning. The
/// producer never waits for EGL and does not copy retained instances.
/// Shutdown joins the worker; it is not a frame-operation.
pub struct GraphicsWorker {
    arena: Arena,
    tx: Option<mpsc::SyncSender<Box<Packet>>>,
    rx: mpsc::Receiver<Box<Packet>>,
    open: Option<JoinHandle<()>>,
    free: [Option<Box<Packet>>; SLOTS],
}

impl GraphicsWorker {
    /// The same arena must not have another active renderer, since
    /// this worker is the sole producer of ordered completion evidence.
    pub fn start(
        blocks: Arc<RetainedBlocks>,
        arena: Arena,
        pixel_size: (i32, i32),
        notify: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_inner(blocks, arena, pixel_size, notify, || {})
    }

    fn start_inner(
        blocks: Arc<RetainedBlocks>,
        arena: Arena,
        pixel_size: (i32, i32),
        notify: impl Fn() + Send + 'static,
        before_draw: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let (tx, incoming) = mpsc::sync_channel::<Box<Packet>>(SLOTS);
        let (outgoing, rx) = mpsc::sync_channel::<Box<Packet>>(SLOTS);
        let (boot, checked) = mpsc::sync_channel(1);
        let consuming_arena = arena.clone();
        let open = std::thread::Builder::new()
            .name("desk-linux-gl".to_owned())
            .spawn(move || {
                // Context, EGL calls, waits and final destruction are all
                // on this thread. No SDL or native surface object moves.
                let (w, h) = pixel_size;
                let mut renderer =
                    match RetainedGl::new(blocks, consuming_arena, Atlas::default(), w, h) {
                        Ok(renderer) => renderer,
                        Err(error) => {
                            let _ = boot.send(Err(error));
                            return;
                        }
                    };
                if boot.send(Ok(())).is_err() {
                    return;
                }
                while let Ok(mut packet) = incoming.recv() {
                    let result = (|| {
                        let queue = packet.submitted.elapsed();
                        before_draw();
                        let (_, timings) = renderer
                            .try_draw_reserved(&packet.frame, &packet.palette, Some(packet.serial))?
                            .ok_or("worker slot invariant")?;
                        let done = renderer.finish_pending()?;
                        if done[0].is_none_or(|report| report.serial != packet.serial) {
                            return Err("unexpected retirement serial".to_owned());
                        }
                        let complete_from_admission = packet.submitted.elapsed();
                        let pixels = if packet.capture {
                            // Renderer already validated these dimensions.
                            let mut pixels = vec![0; w as usize * h as usize * 4];
                            renderer.read_rgba(&mut pixels)?;
                            Some(pixels)
                        } else {
                            None
                        };
                        Ok(SubmissionReport {
                            serial: packet.serial,
                            queue,
                            issue: timings.issue,
                            complete_from_admission,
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
                tx: Some(tx),
                rx,
                open: Some(open),
                free: std::array::from_fn(|_| Some(Box::new(Packet::new()))),
            }),
            result => {
                let _ = open.join();
                result.unwrap_or_else(|_| Err("graphics worker did not start".into()))?;
                unreachable!("success handled above")
            }
        }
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
        if frame.atlas_slot_limit() != 0 || !frame.image_draws().is_empty() {
            return Err("worker proof is geometry-only".into());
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
        packet.frame.copy_submission_from(frame);
        packet.palette.clone_from(palette);
        packet.capture = capture;
        self.tx
            .as_ref()
            .expect("worker not shut down")
            .try_send(packet)
            .map_err(|_| "graphics worker unavailable".to_owned())?;
        Ok(Some(serial))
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
        let black = color(0x000000ff);
        let p = Palette::default();
        f.begin(size, Scale(1.0), black);
        let slot = f.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        let mut chunk = ChunkBuilder::new();
        chunk.back(Instance::quad(
            Rect::new(0.0, 0.0, 32.0, 24.0),
            color(0x110000ff).into(),
        ));
        let chunk = chunk.finish(size, &arena);
        let queued_range = chunk.back();
        f.draw(&chunk, slot);
        let first = worker.try_submit(&f, &p, true);
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(chunk);
        let pressure = arena.upload(&[Instance::quad(
            Rect::new(0.0, 0.0, 32.0, 24.0),
            color(0xcdcdcdff).into(),
        )]);
        f.begin(size, Scale(1.0), color(0x002200ff));
        let second = worker.try_submit(&f, &p, true);
        f.begin(size, Scale(1.0), color(0x000033ff));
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
                    .chunks_exact(4)
                    .all(|p| p == expected)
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
                .chunks_exact(4)
                .all(|p| p == [0, 0, 0x33, 0xff])
        );
        drop(worker);
        assert_eq!(wakes.load(Ordering::Relaxed), 3);
    }
}
