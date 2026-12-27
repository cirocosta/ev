//! The log of one Actions job, read on demand and returned in bounded
//! segments. GitHub answers the log request with a short-lived download
//! address; the server follows it without the credential, and asks again
//! once when the address has expired. The service does not log or journal
//! either. Native MCP calls explicitly ask before journaling a log window.
use super::{
    BoundedReadError, Service, Transport, checks::job_summary, read_bounded_classified, text,
};
use crate::Result;
use bytes::Bytes;
use reqwest::Method;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Simultaneous cold downloads (each can hold a full log body).
pub(super) const LOG_DOWNLOADS: usize = 2;
/// Absorb a short burst without keeping a signed URL queued near expiry.
const WAIT_FOR_DOWNLOAD: Duration = Duration::from_millis(750);
/// The largest log the server reads; a larger one is offered by link.
const MAX_LOG: usize = 32 << 20;
/// How many completed logs stay downloaded for paging, and for how long.
const KEPT_LOGS: usize = 2;
const KEEP_LOG: Duration = Duration::from_secs(60);
/// A segment's default and largest size.
const SEGMENT: u64 = 48 << 10;
const MAX_SEGMENT: u64 = 256 << 10;
/// Context kept above the first error line when no offset is asked for.
const LEAD: u64 = 16 << 10;

impl Service {
    /// A segment of a job's log. `state` says what could be read:
    /// `readable`, `not_yet` (the job has not finished), `inaccessible`,
    /// `unavailable` (expired, deleted, or never kept), `too_large`, or
    /// `error` (worth a retry). Without `offset`, the segment starts a
    /// little above the first error line, else it is the log's end.
    pub async fn job_log(
        &self,
        owner: &str,
        name: &str,
        job_id: u64,
        offset: Option<u64>,
        limit: Option<u64>,
    ) -> Result<Value> {
        let access = self.access(owner, name).await?;
        self.job_log_window(&access, job_id, offset, None, limit)
            .await
    }

    /// A page ending immediately before this byte offset in the same log.
    pub async fn job_log_before(
        &self,
        owner: &str,
        name: &str,
        job_id: u64,
        before: u64,
        limit: Option<u64>,
    ) -> Result<Value> {
        let access = self.access(owner, name).await?;
        self.job_log_window(&access, job_id, None, Some(before), limit)
            .await
    }

    pub(super) async fn job_log_window(
        &self,
        access: &super::Access,
        job_id: u64,
        offset: Option<u64>,
        before: Option<u64>,
        limit: Option<u64>,
    ) -> Result<Value> {
        let job = self
            .get(access, &format!("/actions/jobs/{job_id}"), &[], "the job")
            .await?;
        let mut answer = json!({
            "repository": access.repository(),
            "job": job_summary(&job.body),
        });
        if text(&job.body, "status") != "completed" {
            answer["state"] = json!("not_yet");
            return Ok(answer);
        }
        let log = match self.download(access, job_id).await {
            Ok(log) => log,
            Err(state) => {
                answer["state"] = json!(state);
                return Ok(answer);
            }
        };
        let limit = limit.unwrap_or(SEGMENT).clamp(1, MAX_SEGMENT);
        let window = match before {
            Some(before) => previous_segment(&log.bytes, log.error, before, limit),
            None => segment(&log.bytes, log.error, offset, limit),
        };
        answer["state"] = json!("readable");
        answer["segment"] = window;
        Ok(answer)
    }

    /// The log text, or the state that says why there is none.
    async fn download(
        &self,
        access: &super::Access,
        job_id: u64,
    ) -> std::result::Result<Log, &'static str> {
        let key = LogKey {
            api: access.settings.api_url.clone(),
            credential: access.credential.clone(),
            repository: access.repository(),
            job: job_id,
        };
        // a download address lives a minute; one fresh one is worth asking for.
        for _ in 0..2 {
            let answer = self
                .request(
                    &access.settings,
                    Method::GET,
                    &access.repo_path(&format!("/actions/jobs/{job_id}/logs")),
                    &[],
                    None,
                )
                .await;
            let answer = match answer {
                Ok(answer) => answer,
                Err(Transport::NotSent | Transport::Lost(_)) => return Err("error"),
            };
            match answer.status.as_u16() {
                301 | 302 | 303 | 307 | 308 => {}
                401 | 403 => return Err("inaccessible"),
                404 | 410 => return Err("unavailable"),
                _ => return Err("error"),
            }
            let Some(location) = answer
                .headers
                .get("location")
                .and_then(|value| value.to_str().ok())
                .filter(|location| super::secure_url(location))
            else {
                return Err("error");
            };
            // GitHub has just granted this credential the log, and a
            // completed job's log does not change: reuse its last download.
            if let Some(log) = crate::lock(&self.kept_logs).get(&key) {
                return Ok(log);
            }
            let _permit = tokio::time::timeout(WAIT_FOR_DOWNLOAD, self.log_downloads.acquire())
                .await
                .map_err(|_| "error")?
                .map_err(|_| "error")?;
            // A request may have finished this log while we waited. This
            // page already obtained its own fresh authorization above.
            if let Some(log) = crate::lock(&self.kept_logs).get(&key) {
                return Ok(log);
            }
            let Ok(response) = super::send_read(self.downloads.get(location)).await else {
                return Err("error");
            };
            match response.status().as_u16() {
                200 => {}
                // the signed address expired or was refused: ask for another.
                401 | 403 | 404 => continue,
                _ => return Err("error"),
            }
            if response
                .content_length()
                .is_some_and(|length| length > MAX_LOG as u64)
            {
                return Err("too_large");
            }
            let mut log = read_bounded_classified(response, MAX_LOG)
                .await
                .map_err(|error| match error {
                    BoundedReadError::Transport(_) => "error",
                    BoundedReadError::TooLarge => "too_large",
                })?;
            // a kept log holds its whole allocation, not only its length.
            log.shrink_to_fit();
            let log = Log::new(Bytes::from(log));
            crate::lock(&self.kept_logs).keep(key, log.clone());
            return Ok(log);
        }
        Err("unavailable")
    }
}

/// Logs of completed jobs, reused for a minute after their download. Each
/// belongs to one API, credential, repository and job; a reader still asks
/// GitHub for the log with its own credential before one is reused. An
/// expired log is freed by the next log read that reaches the download.
#[derive(Default)]
pub(super) struct KeptLogs(VecDeque<(LogKey, Instant, Log)>);

#[derive(Clone)]
struct Log {
    bytes: Bytes,
    error: Option<u64>,
}

impl Log {
    fn new(bytes: Bytes) -> Self {
        let error = find_error(&bytes);
        Self { bytes, error }
    }
}

#[derive(PartialEq, Eq)]
struct LogKey {
    api: String,
    credential: String,
    repository: String,
    job: u64,
}

impl KeptLogs {
    fn get(&mut self, key: &LogKey) -> Option<Log> {
        self.expire();
        self.0
            .iter()
            .find(|(kept, ..)| kept == key)
            .map(|(.., log)| log.clone())
    }

    /// Keeps `log` in place of the oldest when full.
    fn keep(&mut self, key: LogKey, log: Log) {
        self.expire();
        self.0.retain(|(kept, ..)| kept != &key);
        if self.0.len() >= KEPT_LOGS {
            self.0.pop_front();
        }
        self.0.push_back((key, Instant::now(), log));
    }

    fn expire(&mut self) {
        self.0.retain(|(_, kept, _)| kept.elapsed() < KEEP_LOG);
    }
}

/// A segment of `log`, never longer than `limit`, with where the first
/// error marker is. Segments keep to line boundaries where a line fits and
/// cut a longer line at a character boundary, so paging always moves: a
/// segment asked for at an offset starts at or after it.
fn segment(log: &[u8], error: Option<u64>, offset: Option<u64>, limit: u64) -> Value {
    let total = log.len() as u64;
    let start = match offset {
        // a page resumes exactly where it was asked to: skipping to a line
        // boundary would drop what lies before it.
        Some(offset) => char_start(log, offset),
        None => match error {
            Some(marker) => {
                // the error line lands in the segment's first third, or the
                // marker does when its whole line will not fit.
                let line = line_start(log, marker);
                let lead = LEAD.min(limit / 3);
                if marker - line + MARKER.len() as u64 > limit - lead {
                    char_start(log, marker.saturating_sub(lead))
                } else {
                    next_line(log, line.saturating_sub(lead), lead.max(1))
                }
            }
            None => next_line(log, total.saturating_sub(limit), limit),
        },
    };
    let end = if start + limit >= total {
        total
    } else {
        // end on a line boundary unless one line is longer than the segment.
        let cut = start + limit;
        let line = line_start(log, cut);
        // the default page must keep the marker that chose it: snapping
        // back to a line start could cut it off.
        let keeps_marker =
            offset.is_some() || error.is_none_or(|marker| line >= marker + MARKER.len() as u64);
        if line > start && keeps_marker {
            line
        } else {
            char_start(log, cut)
        }
    };
    segment_value(log, start, end, error)
}

/// Keep the right edge fixed; prefer a complete line on the left unless
/// that would produce an empty page.
fn previous_segment(log: &[u8], error: Option<u64>, before: u64, limit: u64) -> Value {
    let end = char_start(log, before);
    let start = end.saturating_sub(limit);
    #[allow(clippy::cast_possible_truncation)] // both offsets are within the bounded log.
    let (mut from, to) = (start as usize, end as usize);
    while from < to && log[from] & 0xc0 == 0x80 {
        from += 1;
    }
    if from > 0
        && from < to
        && log[from - 1] != b'\n'
        && let Some(newline) = log[from..to - 1].iter().position(|b| *b == b'\n')
    {
        from += newline + 1;
    }
    segment_value(log, from as u64, end, error)
}

fn segment_value(log: &[u8], start: u64, end: u64, error: Option<u64>) -> Value {
    #[allow(clippy::cast_possible_truncation)] // offsets are within the bounded log.
    let bytes = &log[start as usize..end as usize];
    json!({
        "offset": start,
        "end": end,
        "total": log.len() as u64,
        "error_offset": error,
        "text": String::from_utf8_lossy(bytes),
    })
}

const MARKER: &[u8] = b"##[error]";

/// The offset of the first error marker GitHub writes.
fn find_error(log: &[u8]) -> Option<u64> {
    memchr::memmem::find(log, MARKER).map(|at| at as u64)
}

/// The start of the line that holds `at`.
fn line_start(log: &[u8], at: u64) -> u64 {
    #[allow(clippy::cast_possible_truncation)]
    let at = (at as usize).min(log.len());
    log[..at]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |newline| newline as u64 + 1)
}

/// `at` when a line starts there, else the next line's start when it is
/// within `within` bytes, else the next character boundary: never before
/// `at`, so a page asked for there moves forward.
fn next_line(log: &[u8], at: u64, within: u64) -> u64 {
    #[allow(clippy::cast_possible_truncation)]
    let from = at as usize;
    if from == 0 || from >= log.len() || log[from - 1] == b'\n' {
        return at;
    }
    #[allow(clippy::cast_possible_truncation)]
    let window = &log[from..log.len().min(from + within as usize)];
    match window.iter().position(|b| *b == b'\n') {
        Some(newline) => at + newline as u64 + 1,
        None => char_start(log, at),
    }
}

/// `at`, or the start of the character that holds it, so a cut never
/// splits a UTF-8 sequence. Moves back at most three bytes.
fn char_start(log: &[u8], at: u64) -> u64 {
    #[allow(clippy::cast_possible_truncation)]
    let mut at = (at as usize).min(log.len());
    while at > 0 && at < log.len() && log[at] & 0xC0 == 0x80 {
        at -= 1;
    }
    at as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(log: &[u8], offset: Option<u64>, limit: u64) -> Value {
        super::segment(log, find_error(log), offset, limit)
    }

    fn previous_segment(log: &[u8], before: u64, limit: u64) -> Value {
        super::previous_segment(log, find_error(log), before, limit)
    }

    #[test]
    fn cached_pages_keep_the_first_error_offset_in_both_directions() {
        let text = Bytes::from_static(b"setup\n##[error]first\n##[error]later\nend\n");
        let log = Log::new(text);
        assert_eq!(log.error, Some(6));
        assert_eq!(
            super::segment(&log.bytes, log.error, Some(20), 12)["error_offset"],
            6
        );
        assert_eq!(
            super::previous_segment(&log.bytes, log.error, 6, 6)["error_offset"],
            6
        );
    }

    #[test]
    fn kept_logs_hold_at_most_two_logs() {
        let key = |job| LogKey {
            api: "https://api.github.com".into(),
            credential: "c".into(),
            repository: "o/r".into(),
            job,
        };
        let mut kept = KeptLogs::default();
        kept.keep(key(1), Log::new(Bytes::from_static(b"job 1")));
        kept.keep(key(2), Log::new(Bytes::from_static(b"old job 2")));
        kept.keep(key(2), Log::new(Bytes::from_static(b"job 2")));
        assert_eq!(kept.0.len(), 2, "keeping a log again replaces it");
        kept.keep(key(3), Log::new(Bytes::from_static(b"job 3")));
        assert_eq!(kept.0.len(), 2);
        assert!(kept.get(&key(1)).is_none(), "the oldest log was displaced");
        assert_eq!(
            kept.get(&key(2)).map(|log| log.bytes).as_deref(),
            Some(&b"job 2"[..])
        );
        assert_eq!(
            kept.get(&key(3)).map(|log| log.bytes).as_deref(),
            Some(&b"job 3"[..])
        );
    }

    #[test]
    fn previous_segment_ends_at_the_displayed_offset() {
        let mut bytes = vec![b'x'; 99_152];
        bytes[847..851].copy_from_slice("🦀".as_bytes());
        bytes[39_999] = b'\n';
        bytes[49_999] = b'\n';
        let initial = segment(&bytes, None, SEGMENT);
        let end = initial["offset"].as_u64().unwrap();
        assert_eq!(end, 50_000);
        let earlier = previous_segment(&bytes, end, SEGMENT);
        assert_eq!(earlier["end"], end);
        assert_eq!(earlier["offset"], 40_000);
        assert_eq!(segment(&bytes, Some(end), SEGMENT), initial);
        assert_eq!(previous_segment(&bytes, 0, SEGMENT)["text"], "");
        let long_line = "🦀".repeat(30_000);
        let earlier = previous_segment(long_line.as_bytes(), 60_000, SEGMENT - 1);
        assert_eq!(earlier["end"], 60_000);
        assert_eq!(earlier["offset"], 10_852);
        assert!(!earlier["text"].as_str().unwrap().contains('�'));
    }

    #[test]
    fn the_default_segment_starts_above_the_error() {
        let mut log = Vec::new();
        for i in 0..5000 {
            log.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        let at = log.len();
        log.extend_from_slice(b"2026-11-23T10:00:00Z ##[error]lint failed\nafter\n");
        let window = segment(&log, None, 1024);
        let text = window["text"].as_str().unwrap();
        assert!(text.contains("##[error]lint failed"), "{text}");
        let marker = at + "2026-11-23T10:00:00Z ".len();
        assert_eq!(window["error_offset"].as_u64(), Some(marker as u64));
        assert!(window["offset"].as_u64().unwrap() > 0);
        // a later segment is reachable by offset, on a line boundary.
        let next = segment(&log, Some(7), 64);
        assert!(next["text"].as_str().unwrap().starts_with("line "));
    }

    /// A one-MiB line with a late marker: every segment is bounded,
    /// paging forward and back moves, the marker is in the first page, and
    /// a cut never splits a character.
    #[test]
    fn an_oversized_line_pages_in_bounds() {
        let mut log = b"setup\n".to_vec();
        let line = log.len();
        while log.len() < line + (1 << 20) - 64 {
            log.extend_from_slice("x\u{e9}".as_bytes());
        }
        let at = log.len();
        log.extend_from_slice(b"##[error]boom\n");
        let limit = SEGMENT;
        let first = segment(&log, None, limit);
        let (offset, end) = (
            first["offset"].as_u64().unwrap(),
            first["end"].as_u64().unwrap(),
        );
        assert!(end - offset <= limit, "{offset}..{end}");
        assert!(first["text"].as_str().unwrap().contains("##[error]boom"));
        assert_eq!(first["error_offset"].as_u64(), Some(at as u64));
        // the tail of the same log, error-free, is bounded too.
        let quiet: Vec<u8> = log[..at].to_vec();
        let tail = segment(&quiet, None, limit);
        assert!(tail["end"].as_u64().unwrap() - tail["offset"].as_u64().unwrap() <= limit);
        // later pages from the start move forward, in bounds, to the end.
        let mut at = 0;
        let mut pages = 0;
        while at < log.len() as u64 {
            let page = segment(&log, Some(at), limit);
            let (o, e) = (
                page["offset"].as_u64().unwrap(),
                page["end"].as_u64().unwrap(),
            );
            assert!(o >= at && e > o && e - o <= limit, "{at}: {o}..{e}");
            assert!(
                !page["text"].as_str().unwrap().contains('\u{fffd}'),
                "a character was split at {o}..{e}"
            );
            at = e;
            pages += 1;
        }
        assert!(pages > 20);
        // an earlier page asked for from the marker's page moves back.
        let earlier = segment(&log, Some(offset - limit), limit);
        assert!(earlier["offset"].as_u64().unwrap() < offset);
    }

    /// An early marker on a line longer than the page: the line-aligned
    /// cut would end the page before the marker.
    #[test]
    fn an_early_marker_on_a_long_line_stays_in_view() {
        let mut log = b"setup\n##[error]".to_vec();
        log.extend(std::iter::repeat_n(b'x', 60 << 10));
        log.push(b'\n');
        let first = segment(&log, None, SEGMENT);
        let (offset, end) = (
            first["offset"].as_u64().unwrap(),
            first["end"].as_u64().unwrap(),
        );
        assert!(end - offset <= SEGMENT);
        assert!(
            first["text"].as_str().unwrap().contains("##[error]"),
            "{offset}..{end}"
        );
        // explicit paging is unchanged: line-aligned where a line fits.
        let page = segment(&log, Some(0), SEGMENT);
        assert_eq!(page["end"].as_u64(), Some(6));
    }

    #[test]
    fn without_an_error_the_end_is_shown() {
        let log = b"a\nb\nc\nlast\n";
        let window = segment(log, None, 6);
        assert!(window["text"].as_str().unwrap().ends_with("last\n"));
        assert_eq!(window["end"].as_u64(), Some(log.len() as u64));
    }
}
