//! The log of one Actions job, read on demand and returned in bounded
//! segments. GitHub answers the log request with a short-lived download
//! address; the server follows it without the credential, and asks again
//! once when the address has expired. Neither the address nor the text is
//! logged or journaled.
use super::{Service, Transport, checks::job_summary, read_bounded, text};
use crate::Result;
use reqwest::Method;
use serde_json::{Value, json};

/// The largest log the server reads; a larger one is offered by link.
const MAX_LOG: usize = 32 << 20;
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
        let job = self
            .get(&access, &format!("/actions/jobs/{job_id}"), &[], "the job")
            .await?;
        let mut answer = json!({
            "repository": access.repository(),
            "job": job_summary(&job.body),
        });
        if text(&job.body, "status") != "completed" {
            answer["state"] = json!("not_yet");
            return Ok(answer);
        }
        let log = match self.download(&access, job_id).await {
            Ok(log) => log,
            Err(state) => {
                answer["state"] = json!(state);
                return Ok(answer);
            }
        };
        let limit = limit.unwrap_or(SEGMENT).clamp(1, MAX_SEGMENT);
        let window = segment(&log, offset, limit);
        answer["state"] = json!("readable");
        answer["segment"] = window;
        Ok(answer)
    }

    /// The log text, or the state that says why there is none.
    async fn download(
        &self,
        access: &super::Access,
        job_id: u64,
    ) -> std::result::Result<Vec<u8>, &'static str> {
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
            let Ok(response) = self.downloads.get(location).send().await else {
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
            return read_bounded(response, MAX_LOG)
                .await
                .map_err(|_| "too_large");
        }
        Err("unavailable")
    }
}

/// A segment of `log` on line boundaries, with where the first error line
/// is, so the failing line stays reachable however large the log.
fn segment(log: &[u8], offset: Option<u64>, limit: u64) -> Value {
    let total = log.len() as u64;
    let error = find_error(log);
    let start = match offset {
        Some(offset) => offset.min(total),
        None => match error {
            // the error line lands in the segment's first third.
            Some(at) => at.saturating_sub(LEAD.min(limit / 3)),
            None => total.saturating_sub(limit),
        },
    };
    let start = line_start(log, start);
    // the tail ends at the end, a line longer than asked for if need be.
    let tail = offset.is_none() && error.is_none();
    let end = if tail || start + limit >= total {
        total
    } else {
        // end on a line boundary unless one line is longer than the segment.
        let end = line_start(log, start + limit);
        if end <= start { start + limit } else { end }
    };
    #[allow(clippy::cast_possible_truncation)] // offsets are within the bounded log.
    let bytes = &log[start as usize..end as usize];
    json!({
        "offset": start,
        "end": end,
        "total": total,
        "error_offset": error,
        "text": String::from_utf8_lossy(bytes),
    })
}

/// The offset of the first line GitHub marks as an error.
fn find_error(log: &[u8]) -> Option<u64> {
    let needle = b"##[error]";
    log.windows(needle.len())
        .position(|window| window == needle)
        .map(|at| line_start(log, at as u64))
}

/// The start of the line that holds `at`; a line is never cut.
fn line_start(log: &[u8], at: u64) -> u64 {
    #[allow(clippy::cast_possible_truncation)]
    let at = (at as usize).min(log.len());
    if at == log.len() {
        return at as u64;
    }
    log[..at]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |newline| newline as u64 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(window["error_offset"].as_u64(), Some(at as u64));
        assert!(window["offset"].as_u64().unwrap() > 0);
        // a later segment is reachable by offset, on a line boundary.
        let next = segment(&log, Some(10), 64);
        assert!(next["text"].as_str().unwrap().starts_with("line "));
    }

    #[test]
    fn without_an_error_the_end_is_shown() {
        let log = b"a\nb\nc\nlast\n";
        let window = segment(log, None, 6);
        assert!(window["text"].as_str().unwrap().ends_with("last\n"));
        assert_eq!(window["end"].as_u64(), Some(log.len() as u64));
    }
}
