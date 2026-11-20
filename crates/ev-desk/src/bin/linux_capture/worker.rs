//! Real Desk frames through the bounded surfaceless graphics worker.
use ev_desk::app::Desk;
use ev_draw::color::Palette;
use ev_draw::frame::Frame;
use ev_draw::linux_egl::{GraphicsWorker, SubmissionReport};
use ev_draw::render::RenderStats;
use ev_host::{Host, Script, Window, WindowId};
use ev_ui::Driver;
use std::io;
use std::time::{Duration, Instant};

use super::presenter::{Backend, Snapshot};

pub struct Worker {
    renderer: GraphicsWorker,
    width: usize,
    height: usize,
    newest: u64,
    retry: bool,
    queued: usize,
    pub measuring: bool,
    busy: usize,
    discarded: usize,
    counts: [u64; 2],
    submit: Vec<Duration>,
    reports: Vec<SubmissionReport>,
}

impl Worker {
    pub fn new(renderer: GraphicsWorker, width: usize, height: usize) -> Self {
        Self {
            renderer,
            width,
            height,
            newest: 0,
            retry: false,
            queued: 0,
            measuring: false,
            busy: 0,
            discarded: 0,
            counts: [0; 2],
            submit: Vec::with_capacity(64),
            reports: Vec::with_capacity(32),
        }
    }

    pub fn start_measure(&mut self) {
        assert_eq!(self.queued, 0, "measurement starts after settling warm-up");
        self.measuring = true;
        self.busy = 0;
        self.discarded = 0;
        self.counts = [0; 2];
        self.submit.clear();
        self.reports.clear();
    }

    fn reap(&mut self) -> io::Result<()> {
        while let Some(report) = self.renderer.try_reap().map_err(io::Error::other)? {
            self.queued -= 1;
            if report.discarded {
                if report.serial == self.newest {
                    self.retry = true;
                }
                if self.measuring {
                    self.discarded += 1;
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
        let skipped = match self
            .renderer
            .try_submit(frame, palette, false)
            .expect("submitted frame layout")
        {
            Some(serial) => {
                self.newest = serial;
                self.queued += 1;
                self.retry = false;
                false
            }
            None => {
                self.retry = true;
                if self.measuring {
                    self.busy += 1;
                }
                window.request_frame();
                true
            }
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

    pub fn report(&self) {
        let done = self.reports.iter().filter(|r| !r.discarded);
        print_latency("worker foreground admission", self.submit.iter().copied());
        print_latency("worker queued", done.clone().map(|r| r.queue));
        print_latency("worker GL issue", done.clone().map(|r| r.issue));
        print_latency(
            "worker accepted-to-completed",
            done.map(|r| r.complete_from_admission),
        );
        println!(
            "worker completed={} atlas-discarded={} busy attempts={}; foreground admission Rust allocations={} bytes={}; not presented frames",
            self.reports.len() - self.discarded,
            self.discarded,
            self.busy,
            self.counts[0],
            self.counts[1]
        );
    }

    pub fn snapshot(&self) -> io::Result<Snapshot<'static>> {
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
