//! Bounded opt-in Chrome trace. Clock is process monotonic, not the display.
use ev_draw::linux_egl::SubmissionReport;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SPANS: usize = 8192;

#[derive(Clone, Copy, Default)]
pub struct InputDemand {
    pub first: u64,
    pub last: u64,
    pub count: u64,
    pub oldest_dequeue: Option<Instant>,
}

impl InputDemand {
    pub fn record(&mut self, sequence: u64, at: Instant) {
        if self.count == 0 {
            self.first = sequence;
            self.oldest_dequeue = Some(at);
        }
        self.last = sequence;
        self.count += 1;
    }

    /// A frame that could not submit retains demand for the next admission.
    pub fn admitted(&mut self, serial: u64) -> Self {
        if serial == 0 {
            Self::default()
        } else {
            std::mem::take(self)
        }
    }
}

#[derive(Clone, Copy, Default)]
enum Detail {
    #[default]
    None,
    Input {
        sequence: u64,
        demanded: bool,
    },
    Admission(InputDemand),
}

struct Span {
    name: &'static str,
    track: u8,
    serial: u64,
    at: Duration,
    duration: Duration,
    draw_clock_ns: Option<u64>,
    detail: Detail,
    thread_cpu: Option<Duration>,
    thread_cpu_wall: Option<Duration>,
    packet_cpu: Option<Duration>,
    uploads: Option<[usize; 6]>,
}

pub struct Timeline {
    path: PathBuf,
    origin: Instant,
    spans: Vec<Span>,
    lost: u64,
    pending: u64,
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
            pending: 0,
            queue_free: [origin; 2],
        }
    }

    pub fn input(&mut self, sequence: u64, demanded: bool, start: Instant, span: Duration) {
        if let Some(event) = self.mark("SDL input dispatch", 1, 0, start, span) {
            event.detail = Detail::Input { sequence, demanded };
        }
    }

    pub fn admission(
        &mut self,
        serial: u64,
        start: Instant,
        span: Duration,
        inputs: InputDemand,
        cpu: Option<Duration>,
    ) {
        if let Some(event) = self.mark("Desk frame callback", 1, serial, start, span) {
            event.detail = Detail::Admission(inputs);
            event.thread_cpu = cpu;
            event.thread_cpu_wall = cpu.map(|_| span);
        }
    }

    pub fn pending(&mut self, inputs: InputDemand) {
        self.pending = inputs.count;
    }

    fn mark(
        &mut self,
        name: &'static str,
        track: u8,
        serial: u64,
        start: Instant,
        duration: Duration,
    ) -> Option<&mut Span> {
        if start < self.origin {
            return None;
        }
        if self.spans.len() >= SPANS {
            self.lost += 1;
            return None;
        }
        self.spans.push(Span {
            name,
            track,
            serial,
            at: start - self.origin,
            duration,
            draw_clock_ns: None,
            detail: Detail::None,
            thread_cpu: None,
            thread_cpu_wall: None,
            packet_cpu: None,
            uploads: None,
        });
        self.spans.last_mut()
    }

    pub fn result(&mut self, r: &SubmissionReport) {
        let serial = r.serial;
        let submit = r.admitted_at;
        let dequeue = submit + r.queue;
        let lane = usize::from(submit < self.queue_free[0]);
        self.queue_free[lane] = dequeue;
        self.mark("Packet in queue", [3, 4][lane], serial, submit, r.queue);
        if let Some(draw) = r.draw_at {
            self.mark("Worker setup / hold", 2, serial, dequeue, draw - dequeue);
            if let Some(s) = self.mark("GL commands issued", 2, serial, draw, r.issue) {
                s.draw_clock_ns = r.draw_clock_ns;
                s.thread_cpu = r.draw_thread_cpu;
                s.thread_cpu_wall = r.draw_cpu_wall;
                s.packet_cpu = r.packet_thread_cpu;
                s.uploads = Some([
                    r.retained_instance_bytes,
                    r.retained_index_bytes,
                    r.transform_bytes,
                    r.transient_upload_bytes,
                    r.glyph_upload_bytes,
                    r.image_upload_bytes,
                ]);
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
                ack.checked_sub(duration).expect("swap start precedes ack"),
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
            if let Some(cpu) = span.thread_cpu {
                args["calling_thread_cpu_ns"] =
                    u64::try_from(cpu.as_nanos()).unwrap_or(u64::MAX).into();
            }
            if let Some(wall) = span.thread_cpu_wall {
                args["calling_thread_cpu_wall_ns"] =
                    u64::try_from(wall.as_nanos()).unwrap_or(u64::MAX).into();
            }
            if let Some(cpu) = span.packet_cpu {
                args["worker_packet_cpu_ns"] =
                    u64::try_from(cpu.as_nanos()).unwrap_or(u64::MAX).into();
            }
            if let Some(uploads) = span.uploads {
                args["upload_bytes"] = serde_json::json!({
                    "retained_instance": uploads[0],
                    "retained_index": uploads[1],
                    "transform": uploads[2],
                    "transient": uploads[3],
                    "glyph": uploads[4],
                    "image": uploads[5],
                });
            }
            match span.detail {
                Detail::Input { sequence, demanded } => {
                    args["input_sequence"] = sequence.into();
                    args["input_requested_frame"] = demanded.into();
                }
                Detail::Admission(inputs) if inputs.count != 0 => {
                    args["demand_first_input"] = inputs.first.into();
                    args["demand_last_input"] = inputs.last.into();
                    args["demand_input_count"] = inputs.count.into();
                    if let Some(at) = inputs.oldest_dequeue {
                        args["demand_oldest_dequeue_us"] =
                            u64::try_from(at.saturating_duration_since(self.origin).as_micros())
                                .unwrap_or(u64::MAX)
                                .into();
                    }
                }
                _ => {}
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
            "],\"metadata\":{{\"overflow_spans\":{},\"unadmitted_demand_inputs\":{},\"clock\":\"process monotonic, not hardware presentation\"}}}}",
            self.lost, self.pending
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

#[cfg(test)]
mod tests {
    use super::InputDemand;
    use std::time::Instant;

    #[test]
    fn gap_and_skipped_frame_keep_correct_demand_for_first_admitted_frame() {
        let mut pending = InputDemand::default();
        let oldest = Instant::now();
        pending.record(3, oldest);
        assert_eq!(pending.admitted(0).count, 0);
        pending.record(7, Instant::now());
        let attached = pending.admitted(22);
        assert_eq!((attached.first, attached.last, attached.count), (3, 7, 2));
        assert_eq!(attached.oldest_dequeue, Some(oldest));
        assert_eq!(pending.count, 0);
    }
}
