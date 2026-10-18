//! Render timings, printed once a second when `EV_VIEW_TRACE` is set, so
//! regressions in smoothness show as numbers.

use std::cell::RefCell;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Tally {
    count: u32,
    total: Duration,
    worst: Duration,
}

struct Trace {
    on: bool,
    since: Instant,
    parts: Vec<(&'static str, Tally)>,
}

thread_local! {
    static TRACE: RefCell<Trace> = RefCell::new(Trace {
        on: std::env::var_os("EV_VIEW_TRACE").is_some(),
        since: Instant::now(),
        parts: Vec::new(),
    });
}

/// Times one render of `part`; the result is recorded when it drops.
pub struct Span {
    part: &'static str,
    start: Option<Instant>,
}

pub fn span(part: &'static str) -> Span {
    let on = TRACE.with(|t| t.borrow().on);
    Span {
        part,
        start: on.then(Instant::now),
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(start) = self.start else { return };
        let took = start.elapsed();
        TRACE.with(|t| {
            let mut t = t.borrow_mut();
            let index = match t.parts.iter().position(|(p, _)| *p == self.part) {
                Some(i) => i,
                None => {
                    t.parts.push((self.part, Tally::default()));
                    t.parts.len() - 1
                }
            };
            let tally = &mut t.parts[index].1;
            tally.count += 1;
            tally.total += took;
            tally.worst = tally.worst.max(took);
            if t.since.elapsed() >= Duration::from_secs(1) {
                let line: Vec<String> = t
                    .parts
                    .iter()
                    .filter(|(_, n)| n.count > 0)
                    .map(|(p, n)| {
                        format!(
                            "{p} {}x {:.2}ms worst {:.2}ms",
                            n.count,
                            n.total.as_secs_f64() * 1e3,
                            n.worst.as_secs_f64() * 1e3
                        )
                    })
                    .collect();
                eprintln!("ev-view trace: {}", line.join(" | "));
                t.parts.clear();
                t.since = Instant::now();
            }
        });
    }
}
