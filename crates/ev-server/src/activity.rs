use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Mutex;

use ev_protocol::Time;
use serde_json::{Value, json};

use crate::api::ServerError;

#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<String, Cached>>);
struct Cached {
    identity: (u64, u64, u64, i64, i64),
    spans: Vec<Span>,
}
#[derive(Clone)]
struct Span {
    kind: &'static str,
    start: Time,
    end: Option<Time>,
    name: String,
}
impl Span {
    fn value(&self) -> Value {
        let mut span = json!({"kind":self.kind,"start":self.start});
        if let Some(end) = self.end {
            span["end"] = json!(end);
        }
        if !self.name.is_empty() {
            span["name"] = json!(self.name);
        }
        span
    }
}
impl Cache {
    pub fn sessions(
        &self,
        directory: &Path,
        infos: Vec<Value>,
        since: Time,
    ) -> Result<Vec<Value>, ServerError> {
        let mut cache = self
            .0
            .lock()
            .map_err(|_| ServerError::internal("activity cache owner failed"))?;
        let mut results = Vec::new();
        for mut info in infos {
            let Some(id) = info.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !ev_session::valid_id(id) {
                continue;
            }
            let path = directory.join(format!("{id}.jsonl"));
            let Ok(file) = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(
                    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                        .bits()
                        .cast_signed(),
                )
                .open(path)
            else {
                continue;
            };
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.len() > 66 << 20 {
                continue;
            }
            let identity = (
                metadata.dev(),
                metadata.ino(),
                metadata.len(),
                metadata.mtime(),
                metadata.mtime_nsec(),
            );
            if cache.get(id).is_none_or(|entry| entry.identity != identity) {
                cache.insert(
                    id.into(),
                    Cached {
                        identity,
                        spans: track(file)?,
                    },
                );
            }
            let spans: Vec<_> = cache
                .get(id)
                .into_iter()
                .flat_map(|entry| &entry.spans)
                .filter(|span| span.end.is_none_or(|end| end > since))
                .map(Span::value)
                .collect();
            if !spans.is_empty() {
                info["spans"] = json!(spans);
                results.push(info);
            }
        }
        Ok(results)
    }
}
#[allow(clippy::too_many_lines)] // one ordered event state machine
fn track(file: File) -> Result<Vec<Span>, ServerError> {
    let mut spans = Vec::<Span>::new();
    let mut turn = None;
    let mut approval = None;
    let mut calls = HashMap::<String, usize>::new();
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut last = None;
    let mut restarted = false;
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 || !line.ends_with(b"\n") {
            break;
        }
        let event: Value = match serde_json::from_slice(&line) {
            Ok(event) => event,
            Err(error) => {
                if reader.fill_buf()?.is_empty() {
                    break;
                }
                return Err(ServerError::internal(format!(
                    "invalid activity journal: {error}"
                )));
            }
        };
        let Some(time) = event
            .get("time")
            .and_then(Value::as_str)
            .and_then(|time| time.parse::<Time>().ok())
        else {
            continue;
        };
        let kind = text(&event, "type");
        let recovery = kind == "message"
            && event["message"]["failed"].as_bool().unwrap_or(false)
            && text(&event["message"], "text").starts_with("the server restarted");
        match kind {
            "observation" => continue,
            "turn.start" => {
                turn = Some(spans.len());
                spans.push(Span {
                    kind: "turn",
                    start: time,
                    end: None,
                    name: String::new(),
                });
            }
            "message" => {
                let message = &event["message"];
                if text(message, "role") == "tool" {
                    restarted |= recovery;
                    if let Some(index) = calls.remove(text(message, "tool_call_id")) {
                        spans[index].end = Some(time);
                    }
                } else {
                    for call in message
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        calls.insert(text(call, "id").into(), spans.len());
                        spans.push(Span {
                            kind: "tool",
                            start: time,
                            end: None,
                            name: text(call, "name").into(),
                        });
                    }
                }
            }
            "approval" => {
                approval = Some(spans.len());
                spans.push(Span {
                    kind: "approval",
                    start: time,
                    end: None,
                    name: text(&event["approval"], "tool").into(),
                });
            }
            "decision" => {
                if let Some(index) = approval.take() {
                    spans[index].end = Some(time);
                }
            }
            "turn.end" => {
                let time = if restarted {
                    last.unwrap_or(time)
                } else {
                    time
                };
                if let Some(index) = turn.take() {
                    for span in &mut spans[index..] {
                        if span.end.is_none_or(|end| end > time) {
                            span.end = Some(time);
                        }
                    }
                }
                approval = None;
                calls.clear();
                restarted = false;
            }
            _ => {}
        }
        let recovery_record = recovery
            || (kind == "decision"
                && text(&event["decision"], "reason") == "the turn ended before a decision")
            || (kind == "answer"
                && text(&event["answer"], "reason") == "the turn ended before an answer");
        if !recovery_record {
            last = Some(time);
        }
    }
    Ok(spans)
}
fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub(crate) fn since(value: &str, now: Time) -> Result<Time, ServerError> {
    if value.is_empty() {
        return Ok(now - chrono::Duration::hours(1));
    }
    if let Ok(time) = value.parse() {
        return Ok(time);
    }
    let mut rest = value;
    let mut seconds = 0.0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .ok_or_else(|| {
                ServerError::invalid(
                    "since must be an RFC 3339 time or a positive duration such as 1h",
                )
            })?;
        let number = rest[..digits]
            .parse::<f64>()
            .map_err(|_| ServerError::invalid("invalid since duration"))?;
        rest = &rest[digits..];
        let (suffix, multiplier) = [("ms", 0.001), ("s", 1.0), ("m", 60.0), ("h", 3600.0)]
            .into_iter()
            .find(|(suffix, _)| rest.starts_with(suffix))
            .ok_or_else(|| ServerError::invalid("invalid since duration"))?;
        seconds += number * multiplier;
        rest = &rest[suffix.len()..];
    }
    if !seconds.is_finite() || seconds <= 0.0 || seconds > 1e12 {
        return Err(ServerError::invalid(
            "since duration must be positive and bounded",
        ));
    }
    let duration = std::time::Duration::try_from_secs_f64(seconds)
        .map_err(|_| ServerError::invalid("invalid since duration"))?;
    let duration = chrono::Duration::from_std(duration)
        .map_err(|_| ServerError::invalid("since duration overflows time range"))?;
    now.checked_sub_signed(duration)
        .ok_or_else(|| ServerError::invalid("since duration overflows time range"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tracks_calls_and_window_without_writing_journal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("log");
        std::fs::write(&path,[
            json!({"type":"turn.start","time":"2026-01-01T00:00:00Z"}),
            json!({"type":"message","time":"2026-01-01T00:01:00Z","message":{"role":"assistant","tool_calls":[{"id":"call","name":"shell"}]}}),
            json!({"type":"message","time":"2026-01-01T00:02:00Z","message":{"role":"tool","tool_call_id":"call"}}),
            json!({"type":"turn.end","time":"2026-01-01T00:03:00Z"}),
        ].iter().fold(String::new(),|mut output,value|{use std::fmt::Write as _;writeln!(output,"{value}").unwrap();output})).unwrap();
        let spans = track(File::open(path).unwrap()).unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[1].name, "shell");
        assert!(spans.iter().all(|span| span.end.is_some()));
    }
}
