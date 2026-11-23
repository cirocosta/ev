//! Activity spans: a cache tracked incrementally from session journals.
use std::borrow::Cow;
use std::collections::HashMap;
#[cfg(test)]
use std::fs::File;
#[cfg(test)]
use std::io::{BufRead, BufReader};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{Arc, Mutex};

use ev_protocol::Time;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::error::ServerError;

/// A larger journal is not tracked.
const MAX_JOURNAL: u64 = 66 << 20;

#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<String, Cached>>, Mutex<Summaries>);
/// What a pass reads of each summary, by the address of the summary it
/// holds, and the number of the last pass. A pass over thousands of
/// sessions at rest then reads no summary again: their fields are a
/// cache miss each, and a time to parse.
#[derive(Default)]
struct Summaries {
    pass: u64,
    read: HashMap<usize, Seen>,
}
struct Seen {
    #[expect(dead_code, reason = "held for its address, which keys the entry")]
    summary: Arc<Value>,
    /// The last pass that listed it.
    pass: u64,
    /// The session's id, if it has a valid one.
    id: Option<String>,
    /// When it last changed, if it is idle or closed.
    rested: Option<Time>,
    seq: u64,
    created: String,
}
impl Seen {
    fn of(info: &Arc<Value>) -> Self {
        Self {
            summary: info.clone(),
            pass: 0,
            id: info
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| ev_session::valid_id(id))
                .map(str::to_owned),
            rested: matches!(info["status"].as_str(), Some("idle" | "closed"))
                .then(|| info["updated"].as_str())
                .flatten()
                .and_then(|time| Time::parse_from_rfc3339(time).ok()),
            seq: info["last_seq"].as_u64().unwrap_or(0),
            created: info["created"].as_str().unwrap_or_default().to_owned(),
        }
    }
}
/// One journal tracked through `offset`, the end of its last complete
/// record.
struct Cached {
    file: (u64, u64),
    offset: u64,
    /// The listing's `last_seq` and `created` when it was last read.
    listed: (u64, String),
    /// The last pass that listed its session.
    pass: u64,
    tracker: Tracker,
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
    pub fn sessions(&self, directory: &Path, infos: &[Arc<Value>], since: Time) -> Vec<Value> {
        let mut cache = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut summaries = self
            .1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        summaries.pass += 1;
        let pass = summaries.pass;
        let mut results = Vec::new();
        // the summaries listed, counting one listed twice once.
        let mut listed = 0;
        for info in infos {
            let read = summaries
                .read
                .entry(Arc::as_ptr(info) as usize)
                .or_insert_with(|| Seen::of(info));
            listed += usize::from(read.pass != pass);
            read.pass = pass;
            let Some(id) = read.id.as_deref() else {
                continue;
            };
            // a session at rest since before `since` did nothing in it:
            // its journal is not read to learn that. after a restart this
            // spares reading every old journal for the first request. a
            // span its journal never closed shows only once it is tracked.
            let rested = read.rested.is_some_and(|updated| updated <= since);
            if rested && !cache.contains_key(id) {
                continue;
            }
            let (seq, created) = (read.seq, read.created.as_str());
            // the listing names no record past those tracked. a journal that
            // fails to read is left out, not the whole answer.
            if cache
                .get(id)
                .is_none_or(|entry| entry.listed.0 != seq || entry.listed.1 != created)
                && !refresh(&mut cache, directory, id, (seq, created.to_owned())).unwrap_or(false)
            {
                cache.remove(id);
                continue;
            }
            let Some(entry) = cache.get_mut(id) else {
                continue;
            };
            entry.pass = pass;
            if entry.tracker.quiet().is_some_and(|quiet| quiet <= since) {
                continue;
            }
            let spans: Vec<_> = entry.tracker.visible(since).map(Span::value).collect();
            if !spans.is_empty() {
                // only a session with spans to show is copied.
                let mut info = (**info).clone();
                info["spans"] = json!(spans);
                results.push(info);
            }
        }
        // a session that left the listing leaves nothing behind.
        cache.retain(|_, entry| entry.pass == pass);
        if summaries.read.len() != listed {
            summaries.read.retain(|_, read| read.pass == pass);
        }
        results
    }
}
/// Track the records `id`'s journal gained since its entry was read, or
/// all of them for a new or replaced journal. Returns false for a
/// journal that cannot be tracked.
fn refresh(
    cache: &mut HashMap<String, Cached>,
    directory: &Path,
    id: &str,
    listed: (u64, String),
) -> Result<bool, ServerError> {
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                .bits()
                .cast_signed(),
        )
        .open(directory.join(format!("{id}.jsonl")))
    else {
        return Ok(false);
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_JOURNAL {
        return Ok(false);
    }
    let identity = (metadata.dev(), metadata.ino());
    let entry = cache.entry(id.to_owned()).or_insert_with(|| Cached {
        file: identity,
        offset: 0,
        listed: (0, String::new()),
        pass: 0,
        tracker: Tracker::default(),
    });
    // a journal only grows; another file, or a shorter one, starts over.
    if entry.file != identity || metadata.len() < entry.offset {
        *entry = Cached {
            file: identity,
            offset: 0,
            listed: (0, String::new()),
            pass: 0,
            tracker: Tracker::default(),
        };
    }
    let unread = metadata.len() - entry.offset;
    let mut bytes = Vec::with_capacity(usize::try_from(unread).unwrap_or(0));
    file.seek(SeekFrom::Start(entry.offset))?;
    file.take(unread).read_to_end(&mut bytes)?;
    // a record still being written ends after the last newline.
    let complete = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |end| end + 1);
    records(&bytes[..complete], |record| entry.tracker.feed(&record));
    entry.offset += complete as u64;
    entry.listed = listed;
    Ok(true)
}
/// Pass each record of whole `lines` to `each`, skipping a line that is
/// not one. One decoder over valid text keeps its scratch space from
/// record to record, as the journal's own scan does.
fn records(lines: &[u8], mut each: impl FnMut(Record<'_>)) {
    let mut start = 0;
    if let Ok(text) = std::str::from_utf8(lines) {
        let mut stream = serde_json::Deserializer::from_str(text).into_iter::<Record>();
        while let Some(Ok(record)) = stream.next() {
            each(record);
        }
        start = stream.byte_offset();
    }
    for line in lines[start..].split(|byte| *byte == b'\n') {
        if let Ok(record) = serde_json::from_slice(line) {
            each(record);
        }
    }
}
/// What [`Tracker::feed`] reads of a journal record. Decoding skips the
/// rest, such as message texts and tool results, without building it;
/// a record that is not an event with a time is skipped whole.
#[derive(Deserialize)]
struct Record<'a> {
    #[serde(deserialize_with = "time")]
    time: Time,
    #[serde(rename = "type", borrow, default)]
    kind: Cow<'a, str>,
    #[serde(borrow, default)]
    message: Option<Message<'a>>,
    #[serde(borrow, default)]
    approval: Option<Approval<'a>>,
    #[serde(borrow, default)]
    decision: Option<Ended<'a>>,
    #[serde(borrow, default)]
    answer: Option<Ended<'a>>,
}
#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow, default)]
    role: Cow<'a, str>,
    #[serde(default)]
    failed: bool,
    /// Whether the text says the server restarted; only that is read.
    #[serde(rename = "text", default, deserialize_with = "restarted")]
    restarted: bool,
    #[serde(borrow, default)]
    tool_call_id: Cow<'a, str>,
    #[serde(borrow, default)]
    tool_calls: Vec<Call<'a>>,
}
#[derive(Deserialize)]
struct Call<'a> {
    #[serde(borrow, default)]
    id: Cow<'a, str>,
    #[serde(borrow, default)]
    name: Cow<'a, str>,
}
#[derive(Deserialize)]
struct Approval<'a> {
    #[serde(borrow, default)]
    tool: Cow<'a, str>,
}
/// A decision or answer, which recovery records give a reason.
#[derive(Deserialize)]
struct Ended<'a> {
    #[serde(borrow, default)]
    reason: Cow<'a, str>,
}
fn time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Time, D::Error> {
    struct Visitor;
    impl serde::de::Visitor<'_> for Visitor {
        type Value = Time;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an RFC 3339 time")
        }
        fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Time, E> {
            text.parse().map_err(E::custom)
        }
    }
    deserializer.deserialize_str(Visitor)
}
fn restarted<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    struct Visitor;
    impl serde::de::Visitor<'_> for Visitor {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a message text")
        }
        // a borrowed or unescaped text is only looked at, never kept.
        fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<bool, E> {
            Ok(text.starts_with("the server restarted"))
        }
    }
    deserializer.deserialize_str(Visitor)
}
#[cfg(test)]
fn track(file: File) -> Result<Vec<Span>, ServerError> {
    let events: Result<Vec<Value>, _> = BufReader::new(file)
        .lines()
        .map(|line| {
            let line = line?;
            serde_json::from_str(&line).map_err(|error| ServerError::internal(error.to_string()))
        })
        .collect();
    Ok(track_events(events?))
}
/// The spans of decoded `events`, skipping one that is not a record.
#[cfg(test)]
fn track_events(events: impl IntoIterator<Item = impl std::borrow::Borrow<Value>>) -> Vec<Span> {
    let mut tracker = Tracker::default();
    for event in events {
        if let Ok(record) = Record::deserialize(event.borrow()) {
            tracker.feed(&record);
        }
    }
    tracker.spans
}
/// Spans per block of [`Bounds`].
const BLOCK: usize = 64;
/// A time no span of some ended after, and how many have not ended. A
/// query skips a block of spans that cannot show, without reading them:
/// event times need not be in order, so spans are not sorted by them.
#[derive(Default)]
struct Bounds {
    latest: Time,
    open: usize,
}
/// The spans of a journal's records so far, and what the next records
/// need to close them.
#[derive(Default)]
struct Tracker {
    spans: Vec<Span>,
    /// The bounds of each `BLOCK` spans, and of them all.
    blocks: Vec<Bounds>,
    all: Bounds,
    turn: Option<usize>,
    approval: Option<usize>,
    calls: HashMap<String, usize>,
    last: Option<Time>,
    restarted: bool,
}
impl Tracker {
    /// A time no span ended after; `None` while one is open.
    fn quiet(&self) -> Option<Time> {
        (self.all.open == 0).then_some(self.all.latest)
    }
    /// The spans open or ending after `since`, in order.
    fn visible(&self, since: Time) -> impl Iterator<Item = &Span> {
        self.spans
            .chunks(BLOCK)
            .zip(&self.blocks)
            .filter(move |(_, block)| block.open > 0 || block.latest > since)
            .flat_map(|(spans, _)| spans)
            .filter(move |span| span.end.is_none_or(|end| end > since))
    }
    fn push(&mut self, kind: &'static str, start: Time, name: String) {
        if self.spans.len().is_multiple_of(BLOCK) {
            self.blocks.push(Bounds::default());
        }
        self.blocks[self.spans.len() / BLOCK].open += 1;
        self.all.open += 1;
        self.spans.push(Span {
            kind,
            start,
            end: None,
            name,
        });
    }
    /// Ends span `index` at `time`. An end that moves back, as a clamp at
    /// turn end does, leaves `latest` late: that only admits a block a
    /// query could skip, where finding the new latest reads every block.
    fn end(&mut self, index: usize, time: Time) {
        let block = &mut self.blocks[index / BLOCK];
        if self.spans[index].end.replace(time).is_none() {
            block.open -= 1;
            self.all.open -= 1;
        }
        block.latest = block.latest.max(time);
        self.all.latest = self.all.latest.max(time);
    }
    fn feed(&mut self, record: &Record) {
        let time = record.time;
        let kind = &*record.kind;
        let recovery = kind == "message"
            && record
                .message
                .as_ref()
                .is_some_and(|message| message.failed && message.restarted);
        match kind {
            "observation" => return,
            "turn.start" => {
                self.turn = Some(self.spans.len());
                self.push("turn", time, String::new());
            }
            "message" => match &record.message {
                Some(message) if message.role == "tool" => {
                    self.restarted |= recovery;
                    if let Some(index) = self.calls.remove(&*message.tool_call_id) {
                        self.end(index, time);
                    }
                }
                Some(message) => {
                    for call in &message.tool_calls {
                        self.calls
                            .insert(call.id.clone().into_owned(), self.spans.len());
                        self.push("tool", time, call.name.clone().into_owned());
                    }
                }
                None => {}
            },
            "approval" => {
                self.approval = Some(self.spans.len());
                let name = record
                    .approval
                    .as_ref()
                    .map(|approval| approval.tool.clone().into_owned())
                    .unwrap_or_default();
                self.push("approval", time, name);
            }
            "decision" => {
                if let Some(index) = self.approval.take() {
                    self.end(index, time);
                }
            }
            "turn.end" => {
                let time = if self.restarted {
                    self.last.unwrap_or(time)
                } else {
                    time
                };
                if let Some(first) = self.turn.take() {
                    for index in first..self.spans.len() {
                        if self.spans[index].end.is_none_or(|end| end > time) {
                            self.end(index, time);
                        }
                    }
                }
                self.approval = None;
                self.calls.clear();
                self.restarted = false;
            }
            _ => {}
        }
        let ended = match kind {
            "decision" => record.decision.as_ref(),
            "answer" => record.answer.as_ref(),
            _ => None,
        };
        let reason = ended.map_or("", |ended| &*ended.reason);
        let recovery_record = recovery
            || (kind == "decision" && reason == "the turn ended before a decision")
            || (kind == "answer" && reason == "the turn ended before an answer");
        if !recovery_record {
            self.last = Some(time);
        }
    }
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
    #[test]
    fn listed_sequences_decide_which_journals_are_read() {
        let root = tempfile::tempdir().unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let path = root.path().join(format!("{id}.jsonl"));
        let since: Time = "2026-01-01T00:00:00Z".parse().unwrap();
        let start = json!({"type":"turn.start","time":"2026-01-01T00:01:00Z"});
        let end = json!({"type":"turn.end","time":"2026-01-01T00:02:00Z"});
        std::fs::write(&path, format!("{start}\n")).unwrap();
        let cache = Cache::default();
        let info = |seq: u64| vec![Arc::new(json!({"id":id,"last_seq":seq,"created":"c"}))];
        let poll = |seq| cache.sessions(root.path(), &info(seq), since);
        assert!(poll(1)[0]["spans"][0]["end"].is_null());
        std::fs::write(&path, format!("{start}\n{end}\n")).unwrap();
        // the listing names no new record, so the journal is not read.
        assert!(poll(1)[0]["spans"][0]["end"].is_null());
        assert_eq!(poll(2)[0]["spans"][0]["end"], "2026-01-01T00:02:00Z");
        // a turn that ended before the window shows nothing.
        let later = "2026-01-01T00:03:00Z".parse().unwrap();
        let shown = cache.sessions(root.path(), &info(2), later);
        assert_eq!(shown.len(), 0);
        // an unlisted session's entry goes.
        cache.sessions(root.path(), &[], since);
        assert!(cache.0.lock().unwrap().is_empty());
    }
    #[test]
    fn records_skip_a_line_that_is_not_one() {
        let (a, b) = (
            r#"{"type":"a","time":"2026-01-01T00:00:00Z"}"#,
            r#"{"type":"b","time":"2026-01-01T00:00:01Z"}"#,
        );
        for bad in [
            &b"not json"[..],
            b"\xff",
            br#"{"type":"c"}"#,
            b"{\"time\":1}",
        ] {
            let mut lines = format!("{a}\n").into_bytes();
            lines.extend_from_slice(bad);
            lines.extend_from_slice(format!("\n{b}\n").as_bytes());
            let mut seen = Vec::new();
            records(&lines, |record| seen.push(record.kind.into_owned()));
            assert_eq!(seen, ["a", "b"]);
        }
    }
    /// The spans of a journal's bytes, as `refresh` decodes them.
    fn decoded(bytes: &[u8]) -> Vec<Value> {
        let mut tracker = Tracker::default();
        records(bytes, |record| tracker.feed(&record));
        values(&tracker.spans)
    }
    /// Journals decode to the spans of their records decoded as values.
    #[test]
    fn journals_track_as_their_values_do() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
        let mut journals = Vec::new();
        for entry in std::fs::read_dir(fixtures).unwrap() {
            let path = entry.unwrap().path();
            if path
                .extension()
                .is_some_and(|extension| extension == "jsonl")
            {
                journals.push(std::fs::read(&path).unwrap());
            }
        }
        assert!(journals.len() > 10, "the protocol fixtures moved");
        // the generated journals the activity bench tracks.
        #[cfg(feature = "perf")]
        {
            use ev_session::perf;
            let records = perf::journal(&perf::id(1), "/tmp", 250, perf::Mix::Real);
            let bytes = perf::encode(&records);
            let spans = decoded(&bytes);
            assert_eq!(spans.len(), 106);
            assert!(spans.iter().all(|span| span["end"].is_string()));
            journals.push(bytes);
        }
        for bytes in journals {
            let events: Vec<Value> = bytes
                .split(|byte| *byte == b'\n')
                .filter_map(|line| serde_json::from_slice(line).ok())
                .collect();
            assert_eq!(decoded(&bytes), values(&track_events(&events)));
        }
    }
    fn values(spans: &[Span]) -> Vec<Value> {
        spans.iter().map(Span::value).collect()
    }
    #[test]
    fn a_growing_journal_tracks_as_a_whole_one() {
        let root = tempfile::tempdir().unwrap();
        let id = "0123456789abcdef0123456789abcdef";
        let path = root.path().join(format!("{id}.jsonl"));
        let events = [
            json!({"type":"turn.start","time":"2026-01-01T00:00:00Z"}),
            json!({"type":"approval","time":"2026-01-01T00:00:10Z","approval":{"tool":"shell"}}),
            json!({"type":"decision","time":"2026-01-01T00:00:20Z","decision":{}}),
            json!({"type":"message","time":"2026-01-01T00:01:00Z","message":{"role":"assistant","tool_calls":[{"id":"a","name":"shell"},{"id":"b","name":"read"}]}}),
            json!({"type":"observation","time":"2026-01-01T00:01:30Z"}),
            json!({"type":"message","time":"2026-01-01T00:02:00Z","message":{"role":"tool","tool_call_id":"a"}}),
            json!({"type":"message","time":"2026-01-01T00:02:30Z","message":{"role":"tool","tool_call_id":"b","failed":true,"text":"the server restarted"}}),
            json!({"type":"turn.end","time":"2026-01-01T00:03:00Z"}),
            json!({"type":"turn.start","time":"2026-01-01T00:04:00Z"}),
            json!({"type":"message","time":"2026-01-01T00:05:00Z","message":{"role":"assistant","tool_calls":[{"id":"c","name":"edit"}]}}),
        ];
        let mut cache = HashMap::new();
        let mut written = Vec::new();
        for (n, event) in events.iter().enumerate() {
            let line = format!("{event}\n");
            // half a record first, as a writer leaves it between writes.
            let (head, rest) = line.split_at(line.len() / 2);
            for part in [head, rest] {
                written.extend_from_slice(part.as_bytes());
                std::fs::write(&path, &written).unwrap();
                let listed = (written.len() as u64, String::new());
                assert!(refresh(&mut cache, root.path(), id, listed).unwrap());
                let complete = if part == rest { n + 1 } else { n };
                assert_eq!(
                    values(&cache[id].tracker.spans),
                    values(&track_events(&events[..complete])),
                    "after {complete} records"
                );
            }
        }
        assert!(
            cache[id].tracker.quiet().is_none(),
            "the edit call is still open"
        );
        // a shorter journal, or another file, is tracked from its start.
        let first = format!("{}\n", events[0]);
        std::fs::write(&path, &first).unwrap();
        assert!(refresh(&mut cache, root.path(), id, (1, String::new())).unwrap());
        assert_eq!(cache[id].tracker.spans.len(), 1);
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, format!("{first}{}\n", events[7])).unwrap();
        assert!(refresh(&mut cache, root.path(), id, (2, String::new())).unwrap());
        assert_eq!(
            values(&cache[id].tracker.spans),
            values(&track_events(&[events[0].clone(), events[7].clone()]))
        );
        assert_eq!(
            cache[id].tracker.quiet(),
            Some("2026-01-01T00:03:00Z".parse().unwrap())
        );
    }
    fn at(seconds: i64) -> Time {
        "2026-01-01T00:00:00Z".parse::<Time>().unwrap() + chrono::Duration::seconds(seconds)
    }
    fn feed(tracker: &mut Tracker, mut value: Value, time: Time) {
        value["time"] = json!(time);
        tracker.feed(&Record::deserialize(&value).unwrap());
    }
    /// The bounds count open spans exactly and end no earlier than the
    /// spans do, and the shown spans are those of every span, through out
    /// of order times, clamps, block edges and windows inside the history.
    #[test]
    fn bounds_show_what_every_span_does() {
        let mut tracker = Tracker::default();
        let mut seed = 0x2bad_705e_u32;
        let mut skipped = 0;
        for step in 0..1000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let call = ((seed >> 16) % 11).to_string();
            let value = match step % 9 {
                0 => json!({"type":"turn.start"}),
                1 => json!({"type":"approval","approval":{"tool":"shell"}}),
                2 => json!({"type":"decision","decision":{}}),
                3 | 4 => {
                    json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":call,"name":"shell"}]}})
                }
                5 => json!({"type":"message","message":{"role":"tool","tool_call_id":call}}),
                6 => {
                    json!({"type":"message","message":{"role":"tool","failed":true,"text":"the server restarted","tool_call_id":call}})
                }
                // rarely a turn that never ends, which keeps its block open.
                7 if step % 400 == 25 => json!({"type":"turn.start"}),
                7 => json!({"type":"turn.end"}),
                _ => json!({"type":"observation"}),
            };
            // times drift up, out of order by up to 30 seconds.
            let now = step / 2;
            feed(&mut tracker, value, at(now + i64::from((seed >> 10) % 31)));
            assert_eq!(tracker.blocks.len(), tracker.spans.len().div_ceil(BLOCK));
            let groups = tracker.spans.chunks(BLOCK).chain([&tracker.spans[..]]);
            for (bounds, spans) in tracker.blocks.iter().chain([&tracker.all]).zip(groups) {
                let open = spans.iter().filter(|span| span.end.is_none()).count();
                assert_eq!(bounds.open, open, "step {step}");
                let late = spans.iter().filter_map(|span| span.end).max();
                assert!(late.is_none_or(|end| end <= bounds.latest), "step {step}");
            }
            for back in [-31, 0, 20, 60, 200] {
                let since = at(now - back);
                let every: Vec<_> = tracker
                    .spans
                    .iter()
                    .filter(|span| span.end.is_none_or(|end| end > since))
                    .map(Span::value)
                    .collect();
                let shown: Vec<_> = tracker.visible(since).map(Span::value).collect();
                assert_eq!(shown, every, "step {step}, since {since}");
                skipped += usize::from(
                    tracker
                        .blocks
                        .iter()
                        .any(|block| block.open == 0 && block.latest <= since),
                );
            }
        }
        assert!(tracker.spans.len() > BLOCK * 4);
        assert!(skipped > 2000, "{skipped} of 5000 checks skip a block");
    }
    /// New turns, a clamp of many ends across blocks, a record that
    /// changes no span, and a narrow query read no old block or bound: one
    /// that did would see the future planted there.
    #[test]
    fn recent_work_reads_no_old_block() {
        let mut tracker = Tracker::default();
        for _ in 0..BLOCK * 4 {
            feed(&mut tracker, json!({"type":"turn.start"}), at(0));
            feed(&mut tracker, json!({"type":"turn.end"}), at(1));
        }
        let future = at(1 << 20);
        tracker.spans[0].end = Some(future);
        tracker.blocks[1].latest = future;
        let call = |id: &str| json!({"role":"assistant","tool_calls":[{"id":id,"name":"shell"}]});
        let result = |id: &str| json!({"role":"tool","tool_call_id":id});
        for t in [10, 20, 30] {
            feed(&mut tracker, json!({"type":"turn.start"}), at(t));
            feed(
                &mut tracker,
                json!({"type":"message","message":call("a")}),
                at(t + 1),
            );
            feed(
                &mut tracker,
                json!({"type":"message","message":result("a")}),
                at(t + 2),
            );
            feed(&mut tracker, json!({"type":"turn.end"}), at(t + 3));
            feed(&mut tracker, json!({"type":"meta"}), at(t + 4));
            assert_eq!(tracker.quiet(), Some(at(t + 3)));
        }
        // a turn whose many tool ends tie, then an earlier end clamps them.
        feed(&mut tracker, json!({"type":"turn.start"}), at(40));
        let ids: Vec<_> = (0..BLOCK * 3).map(|n| n.to_string()).collect();
        let calls: Vec<_> = ids
            .iter()
            .map(|id| json!({"id":id,"name":"shell"}))
            .collect();
        let message = json!({"role":"assistant","tool_calls":calls});
        feed(
            &mut tracker,
            json!({"type":"message","message":message}),
            at(41),
        );
        for id in &ids {
            feed(
                &mut tracker,
                json!({"type":"message","message":result(id)}),
                at(50),
            );
        }
        feed(&mut tracker, json!({"type":"turn.end"}), at(45));
        // the bound stays at the ends the clamp moved back.
        assert_eq!(tracker.quiet(), Some(at(50)));
        for since in [5, 44, 45, 49, 50] {
            let since = at(since);
            let every: Vec<_> = tracker.spans[BLOCK..]
                .iter()
                .filter(|span| span.end.is_none_or(|end| end > since))
                .map(Span::value)
                .collect();
            let shown: Vec<_> = tracker.visible(since).map(Span::value).collect();
            assert_eq!(shown, every, "since {since}");
        }
        assert_eq!(tracker.visible(at(5)).count(), 3 * 2 + 1 + BLOCK * 3);
    }
}
