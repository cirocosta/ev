//! Bounded opt-in Chrome trace. Clock is process monotonic, not the display.
use ev_draw::linux_egl::SubmissionReport;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SPANS: usize = 8192;

struct Span {
    name: &'static str,
    track: u8,
    serial: u64,
    at: Duration,
    duration: Duration,
    draw_clock_ns: Option<u64>,
}

pub struct Timeline {
    path: PathBuf,
    origin: Instant,
    spans: Vec<Span>,
    lost: u64,
    queue_free: [Instant; 2],
}

impl Timeline {
    pub fn new(path: PathBuf) -> Self {
        let origin = Instant::now();
        Self {
            path,
            origin,
            spans: Vec::with_capacity(SPANS),
            lost: 0,
            queue_free: [origin; 2],
        }
    }

    pub fn foreground(&mut self, name: &'static str, serial: u64, start: Instant, span: Duration) {
        self.mark(name, 1, serial, start, span);
    }

    fn mark(
        &mut self,
        name: &'static str,
        track: u8,
        serial: u64,
        start: Instant,
        duration: Duration,
    ) {
        if start < self.origin {
            return;
        }
        if self.spans.len() >= SPANS {
            self.lost += 1;
            return;
        }
        self.spans.push(Span {
            name,
            track,
            serial,
            at: start - self.origin,
            duration,
            draw_clock_ns: None,
        });
    }

    pub fn result(&mut self, r: &SubmissionReport) {
        let serial = r.serial;
        let submit = r.admitted_at;
        let dequeue = submit + r.queue;
        let lane = if submit < self.queue_free[0] { 1 } else { 0 };
        self.queue_free[lane] = dequeue;
        self.mark("Packet in queue", [3, 4][lane], serial, submit, r.queue);
        if let Some(draw) = r.draw_at {
            self.mark("Worker setup / hold", 2, serial, dequeue, draw - dequeue);
            self.mark("GL commands issued", 2, serial, draw, r.issue);
            if let Some(s) = self.spans.last_mut()
                && s.serial == serial
                && s.name == "GL commands issued"
            {
                s.draw_clock_ns = r.draw_clock_ns;
            }
        }
        if let Some(at) = r.fence_at {
            let name = if r.fence_only {
                "GL worker fence wait"
            } else {
                "GL finish API"
            };
            self.mark(name, 2, serial, at, r.fence_wait);
        }
        if let Some((ack, duration)) = r.swap_ack.zip(r.swap) {
            self.mark(
                "SDL swap API (not scanout)",
                2,
                serial,
                ack - duration,
                duration,
            );
        }
        if r.discarded.is_some() {
            self.mark(
                "Discarded",
                2,
                serial,
                submit + r.complete_from_admission,
                Duration::ZERO,
            );
        }
    }

    pub fn write(mut self) -> io::Result<()> {
        self.spans.sort_unstable_by_key(|span| span.at);
        let mut out = BufWriter::new(std::fs::File::create(&self.path)?);
        write!(out, "{{\"displayTimeUnit\":\"ms\",\"traceEvents\":[")?;
        write!(
            out,
            "{{\"name\":\"thread_name\",\"ph\":\"M\",\"pid\":1,\"tid\":1,\"args\":{{\"name\":\"Desk / X11 foreground\"}}}},"
        )?;
        write!(
            out,
            "{{\"name\":\"thread_name\",\"ph\":\"M\",\"pid\":1,\"tid\":2,\"args\":{{\"name\":\"Graphics pipeline (queue and CPU APIs)\"}}}}"
        )?;
        for (tid, label) in [(3, "Pending packet A"), (4, "Pending packet B")] {
            write!(out, ",")?;
            serde_json::to_writer(
                &mut out,
                &serde_json::json!({
                    "name": "thread_name", "ph": "M", "pid": 1, "tid": tid,
                    "args": {"name": label},
                }),
            )?;
        }
        for span in &self.spans {
            write!(out, ",")?;
            let mut args = serde_json::json!({"serial": span.serial});
            if let Some(ns) = span.draw_clock_ns {
                args["gl_draw_clock_ns"] = ns.into();
            }
            serde_json::to_writer(
                &mut out,
                &serde_json::json!({
                    "name": span.name,
                    "cat": "ev.linux.lab",
                    "ph": "X",
                    "ts": span.at.as_micros(),
                    "dur": span.duration.as_micros(),
                    "pid": 1,
                    "tid": span.track,
                    "args": args,
                }),
            )?;
        }
        writeln!(
            out,
            "],\"metadata\":{{\"overflow_spans\":{},\"clock\":\"process monotonic, not hardware presentation\"}}}}",
            self.lost
        )?;
        out.flush()?;
        println!(
            "native trace spans={} dropped={}",
            self.spans.len(),
            self.lost
        );
        Ok(())
    }
}
