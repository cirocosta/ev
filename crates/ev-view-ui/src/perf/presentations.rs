//! Optional drawable diagnostics, not a visible-pixel or GPU execution measure.
//! Drains are activity-driven like the CPU trace; quitting/going idle can leave
//! an undrained tail. Compare only bracketed sequences with both submission and
//! callback records and no telemetry loss. Callbacks may arrive out of order.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use gpui::{Presentation, PresentationEvent};

use super::chrome::Chrome;

const CAPACITY: usize = 2048;
static QUEUE: OnceLock<Queue> = OnceLock::new();

struct Queue {
    pending: Mutex<Vec<Presentation>>,
    overflow: AtomicU64,
    contention: AtomicU64,
}

impl Queue {
    fn new() -> Self {
        Self {
            pending: Mutex::new(Vec::with_capacity(CAPACITY)),
            overflow: AtomicU64::new(0),
            contention: AtomicU64::new(0),
        }
    }

    fn push(&self, report: Presentation) {
        // detail must not block the native callback or change aggregate counts.
        let Ok(mut pending) = self.pending.try_lock() else {
            self.contention.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if pending.len() == CAPACITY {
            self.overflow.fetch_add(1, Ordering::Relaxed);
        } else {
            pending.push(report);
        }
    }

    fn take(&self, buffer: &mut Vec<Presentation>) {
        buffer.clear();
        std::mem::swap(&mut *self.pending.lock().unwrap(), buffer);
    }
}

fn report(report: Presentation) {
    if let Some(queue) = QUEUE.get() {
        queue.push(report);
    }
}

pub(super) fn requested(spec: &str, has_chrome: bool) -> bool {
    has_chrome && spec.split(',').map(str::trim).any(|s| s == "presentations")
}

pub(super) struct Presentations {
    buffer: Vec<Presentation>,
    clock_written: bool,
}

impl Presentations {
    pub fn enable() -> Self {
        QUEUE.get_or_init(Queue::new);
        gpui::observe_presentations(report);
        Self {
            buffer: Vec::with_capacity(CAPACITY),
            clock_written: false,
        }
    }

    pub fn drain(&mut self, chrome: &mut Chrome) {
        let Some(queue) = QUEUE.get() else { return };
        queue.take(&mut self.buffer);
        for &report in &self.buffer {
            write_report(chrome, report, &mut self.clock_written);
        }
        // cumulative loss is telemetry loss, never a renderer drop report.
        // this is a drain marker, not proof of a complete callback tail.
        chrome.counter(
            "presentation_telemetry",
            &format!(
                "\"overflow\":{},\"contention\":{},\"drained_records\":{}",
                queue.overflow.load(Ordering::Relaxed),
                queue.contention.load(Ordering::Relaxed),
                self.buffer.len(),
            ),
        );
    }
}

fn write_report(chrome: &mut Chrome, report: Presentation, clock_written: &mut bool) {
    let mut args = serde_json::json!({"renderer": report.renderer, "sequence": report.sequence});
    let name = match report.event {
        PresentationEvent::Submitted => "presentation_submit",
        PresentationEvent::Callback {
            presented_time,
            clock,
        } => {
            if !*clock_written {
                chrome.instant_at(
                    "presentation_clock",
                    clock.at,
                    &serde_json::json!({
                        "media_time": clock.media_time,
                        "uncertainty_us": clock.uncertainty.as_secs_f64() * 1e6,
                        "calibration": "single bracket; no drift correction",
                    }),
                );
                *clock_written = true;
            }
            let positive = presented_time.is_finite() && presented_time > 0.;
            args["status"] = serde_json::json!(if positive {
                "positive"
            } else if presented_time == 0. {
                "unavailable"
            } else {
                "invalid"
            });
            args["raw_presented_time"] = if presented_time.is_finite() {
                serde_json::json!(presented_time)
            } else {
                serde_json::json!(presented_time.to_string())
            };
            let mapped = clock.instant(presented_time);
            args["mapped"] = serde_json::json!(mapped.is_some());
            if let Some(at) = mapped {
                chrome.instant_at("presentation", at, &args);
            }
            "presentation_callback"
        }
    };
    chrome.instant_at(name, report.at, &args);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::PresentationClock;
    use std::time::{Duration, Instant};

    fn submission(sequence: u64) -> Presentation {
        Presentation {
            renderer: 7,
            sequence,
            at: Instant::now(),
            event: PresentationEvent::Submitted,
        }
    }

    #[test]
    fn details_require_explicit_token_and_open_chrome_sink() {
        assert!(!requested("chrome:trace.json", true));
        assert!(!requested("presentations,json", false));
        assert!(!requested("presentations,chrome:bad-path", false));
        assert!(!requested("not-presentations,chrome:trace.json", true));
        assert!(requested("presentations,chrome:trace.json", true));
        assert!(requested("chrome:trace.json, presentations ", true));
    }

    #[test]
    fn queue_is_bounded_and_reports_overflow_separately_from_contention() {
        let queue = Queue::new();
        for seq in 0..=CAPACITY {
            queue.push(submission(u64::try_from(seq).unwrap()));
        }
        assert_eq!(queue.overflow.load(Ordering::Relaxed), 1);
        let guard = queue.pending.lock().unwrap();
        queue.push(submission(9999));
        assert_eq!(queue.contention.load(Ordering::Relaxed), 1);
        drop(guard);
        let mut buffer = Vec::with_capacity(CAPACITY);
        queue.take(&mut buffer);
        assert_eq!(buffer.len(), CAPACITY);
        assert_eq!(buffer[0].sequence, 0);
        assert_eq!(
            buffer[CAPACITY - 1].sequence,
            u64::try_from(CAPACITY - 1).unwrap()
        );
        assert_eq!(queue.pending.lock().unwrap().len(), 0);
        queue.push(submission(10000));
        queue.take(&mut buffer);
        assert_eq!(buffer.len(), 1);
        assert_eq!(buffer[0].sequence, 10000);
        assert_eq!(queue.overflow.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn delayed_drain_preserves_times_identity_and_callback_reordering() {
        let path =
            std::env::temp_dir().join(format!("ev-presentations-{}.json", std::process::id()));
        let start = Instant::now();
        let clock = PresentationClock {
            at: start,
            media_time: 100.,
            uncertainty: Duration::from_micros(3),
        };
        let mut chrome = Chrome::create(path.to_str().unwrap(), start).unwrap();
        let queue = Queue::new();
        for (renderer, sequence) in [(7, 1), (8, 1), (7, 2), (7, 3), (7, 4), (7, 5), (7, 6)] {
            queue.push(Presentation {
                renderer,
                sequence,
                at: start + Duration::from_millis(sequence),
                event: PresentationEvent::Submitted,
            });
        }
        // deliberately reverse two callbacks; no drain-time restamping or sorting.
        for (renderer, sequence, raw) in [
            (7, 2, 100.004),
            (8, 1, 0.),
            (7, 1, 100.003),
            (7, 3, f64::NAN),
            (7, 4, -1.),
            (7, 5, f64::INFINITY),
        ] {
            queue.push(Presentation {
                renderer,
                sequence,
                at: start + Duration::from_millis(8),
                event: PresentationEvent::Callback {
                    presented_time: raw,
                    clock,
                },
            });
        }
        std::thread::sleep(Duration::from_millis(15));
        let mut buffer = Vec::with_capacity(CAPACITY);
        queue.take(&mut buffer);
        let mut clock_written = false;
        for report in buffer {
            write_report(&mut chrome, report, &mut clock_written);
        }
        chrome.flush();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let events: Vec<serde_json::Value> =
            serde_json::from_str(&format!("{}]", text.trim_end().trim_end_matches(','))).unwrap();
        let named = |name| {
            events
                .iter()
                .filter(move |e| e["name"] == name)
                .collect::<Vec<_>>()
        };
        let submits = named("presentation_submit");
        assert_eq!(submits.len(), 7);
        assert_eq!(submits[0]["ts"], 1000.);
        assert_eq!(submits[1]["args"]["renderer"], 8);
        // an unmatched submission survives the drain; it is not a shown frame.
        assert_eq!(submits[6]["args"]["sequence"], 6);
        let callbacks = named("presentation_callback");
        assert_eq!(callbacks.len(), 6);
        assert!(callbacks.iter().all(|c| c["args"]["sequence"] != 6));
        assert_eq!(callbacks[0]["args"]["renderer"], 7);
        assert_eq!(callbacks[1]["args"]["renderer"], 8);
        assert_eq!(callbacks[0]["ts"], 8000.);
        assert_eq!(callbacks[0]["args"]["sequence"], 2);
        assert_eq!(callbacks[2]["args"]["sequence"], 1);
        assert_eq!(callbacks[0]["args"]["status"], "positive");
        assert_eq!(callbacks[1]["args"]["status"], "unavailable");
        assert_eq!(callbacks[1]["args"]["raw_presented_time"], 0.);
        assert_eq!(callbacks[1]["args"]["mapped"], false);
        assert_eq!(callbacks[3]["args"]["raw_presented_time"], "NaN");
        assert_eq!(callbacks[4]["args"]["raw_presented_time"], -1.);
        assert_eq!(callbacks[5]["args"]["raw_presented_time"], "inf");
        for callback in &callbacks[3..] {
            assert_eq!(callback["args"]["status"], "invalid");
            assert_eq!(callback["args"]["mapped"], false);
        }
        let presents = named("presentation");
        assert_eq!(presents.len(), 2);
        assert_eq!(presents[0]["ts"], 4000.);
        assert_eq!(presents[1]["ts"], 3000.);
        assert_eq!(presents[0]["args"]["raw_presented_time"], 100.004);
        let calibration = named("presentation_clock");
        assert_eq!(calibration.len(), 1);
        assert_eq!(calibration[0]["ts"], 0.);
        assert_eq!(calibration[0]["args"]["uncertainty_us"], 3.);
    }
}
