//! A trace in the Chrome trace event format, which Perfetto
//! (<https://ui.perfetto.dev>) and `chrome://tracing` open: one complete event per
//! frame, phase and span, so frame pacing and long frames over a real
//! session show on a timeline. The file is a JSON array written as the
//! app runs; the format allows the closing bracket to be missing, so a
//! trace cut short by quitting still opens.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::time::Instant;

pub struct Chrome {
    out: BufWriter<File>,
    since: Instant,
    line: String,
    tid: u64,
}

impl Chrome {
    /// Starts a trace at `path`; `since` is when `main` began, time 0.
    pub fn create(path: &str, since: Instant) -> std::io::Result<Self> {
        let mut out = BufWriter::new(File::create(path)?);
        let tid = u64::from(std::process::id());
        writeln!(
            out,
            "[{{\"name\":\"thread_name\",\"ph\":\"M\",\"pid\":1,\"tid\":{tid},\"args\":{{\"name\":\"main\"}}}},"
        )?;
        Ok(Self {
            out,
            since,
            line: String::new(),
            tid,
        })
    }

    fn us(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.since).as_secs_f64() * 1e6
    }

    /// A span named `name` from `start` until now, with `args` (a JSON
    /// object's members, or empty).
    pub fn complete(&mut self, name: &str, cat: &str, start: Instant, args: &str) {
        let now = Instant::now();
        let (ts, dur) = (self.us(start), self.us(now) - self.us(start));
        self.line.clear();
        let _ = write!(
            self.line,
            "{{\"name\":\"{name}\",\"cat\":\"{cat}\",\"ph\":\"X\",\"ts\":{ts:.3},\"dur\":{dur:.3},\"pid\":1,\"tid\":{},\"args\":{{{args}}}}},",
            self.tid
        );
        self.write_line();
    }

    /// A moment, such as a startup step.
    pub fn instant(&mut self, name: &str) {
        let ts = self.us(Instant::now());
        self.line.clear();
        let _ = write!(
            self.line,
            "{{\"name\":\"{name}\",\"ph\":\"i\",\"s\":\"p\",\"ts\":{ts:.3},\"pid\":1,\"tid\":{}}},",
            self.tid
        );
        self.write_line();
    }

    /// An already-observed moment, with raw JSON object members in `args`.
    /// Formatting reuses the line buffer; I/O happens at drain time.
    pub fn instant_at(&mut self, name: &str, at: Instant, args: std::fmt::Arguments<'_>) {
        let ts = self.us(at);
        self.line.clear();
        let _ = write!(
            self.line,
            "{{\"name\":\"{name}\",\"cat\":\"presentation\",\"ph\":\"i\",\"s\":\"p\",\"ts\":{ts:.3},\"pid\":1,\"tid\":{},\"args\":{{{args}}}}},",
            self.tid
        );
        self.write_line();
    }

    /// Counter values at this moment, as a JSON object's members.
    pub fn counter(&mut self, name: &str, values: &str) {
        let ts = self.us(Instant::now());
        self.line.clear();
        let _ = write!(
            self.line,
            "{{\"name\":\"{name}\",\"ph\":\"C\",\"ts\":{ts:.3},\"pid\":1,\"args\":{{{values}}}}},"
        );
        self.write_line();
    }

    fn write_line(&mut self) {
        self.line.push('\n');
        let _ = self.out.write_all(self.line.as_bytes());
    }

    pub fn flush(&mut self) {
        let _ = self.out.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trace_cut_short_still_parses_once_closed() {
        let path = std::env::temp_dir().join(format!("ev-view-chrome-{}.json", std::process::id()));
        let since = Instant::now();
        let mut chrome = Chrome::create(path.to_str().unwrap(), since).unwrap();
        chrome.complete("frame", "frame", since, "\"instructions\":12");
        chrome.instant("first frame");
        chrome.counter("gpu", "\"busy_us\":3.5");
        chrome.flush();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        // what a viewer does with a missing bracket.
        let closed = format!("{}]", text.trim_end().trim_end_matches(','));
        let events: Vec<serde_json::Value> = serde_json::from_str(&closed).unwrap();
        assert_eq!(events.len(), 4, "{text}");
        assert_eq!(events[1]["ph"], "X");
        assert_eq!(events[1]["args"]["instructions"], 12);
        assert_eq!(events[3]["args"]["busy_us"], 3.5);
    }
}
