use super::*;
use axum::http::Request;
use ev_protocol::{Fact, FactSource, Version};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use tower::ServiceExt as _;

const READY: &[u8] = b"{\"type\":\"ready\"}\n";

/// `count` versions of `facts` machine facts, one a second, numbered as
/// a store that loaded them numbers them.
pub(crate) fn versions(count: usize, facts: usize, text: &str) -> Vec<Version> {
    let start: ev_protocol::Time = "2026-10-01T12:00:00Z".parse().unwrap();
    let by = FactSource {
        machine: "synthetic".into(),
        ..FactSource::default()
    };
    (0..count)
        .map(|i| {
            let time = Some(start + chrono::TimeDelta::seconds(i64::try_from(i).unwrap()));
            Version {
                fact: Fact {
                    id: format!("m{:010x}", i % facts),
                    level: "machine".into(),
                    text: format!("{text} {i}"),
                    tags: vec!["synthetic".into()],
                    source: by.clone(),
                    created: time,
                    updated: time,
                    verified: time,
                    ..Fact::default()
                },
                change: if i < facts { "add" } else { "update" }.into(),
                by: by.clone(),
                seq: u64::try_from(i).unwrap() + 1,
                ..Version::default()
            }
        })
        .collect()
}

/// Write `versions` as the machine memory journal under `root`, before
/// an app opens it.
pub(crate) fn journal(root: &std::path::Path, versions: &[Version]) {
    let directory = root.join("state/memory");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let mut bytes = Vec::new();
    for version in versions {
        serde_json::to_writer(&mut bytes, version).unwrap();
        bytes.push(b'\n');
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("machine.jsonl"))
        .unwrap()
        .write_all(&bytes)
        .unwrap();
}

/// The unencoded bytes of a replay of `versions` through `ready`.
pub(crate) fn replay_bytes(versions: &[Version]) -> usize {
    versions
        .iter()
        .map(|version| serde_json::to_vec(version).unwrap().len() + 1)
        .sum::<usize>()
        + READY.len()
}

fn request(after: u64, gzip: bool) -> Request<Body> {
    let mut request = Request::builder()
        .uri(format!("/v1/memory/watch?after={after}"))
        .header("X-Ev-Client", "test");
    if gzip {
        request = request.header("Accept-Encoding", "gzip");
    }
    request.body(Body::empty()).unwrap()
}

/// Open a network memory watch; whether it came compressed, and its body.
async fn watch(app: &App, after: u64, gzip: bool) -> (bool, Body) {
    let response = crate::network_router(app.clone())
        .oneshot(request(after, gzip))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let compressed = response
        .headers()
        .get("Content-Encoding")
        .is_some_and(|value| value == "gzip");
    (compressed, response.into_body())
}

/// A newer version of `fact`'s fact, written as a live change.
fn change(app: &App, fact: &Version, second: i64) -> Version {
    let mut next = fact.clone();
    let time = fact
        .fact
        .updated
        .map(|time| time + chrono::TimeDelta::seconds(second));
    next.fact.updated = time;
    next.fact.verified = time;
    next.fact.pinned = !fact.fact.pinned;
    next.change = "update".into();
    app.memory.put(next).unwrap()
}

/// A memory watch body read as lines, inflated when it came compressed.
struct Reader {
    body: Body,
    inflater: Option<flate2::Decompress>,
    raw: Vec<u8>,
    decoded: Vec<u8>,
    parsed: usize,
    lines: Vec<Value>,
}

impl Reader {
    fn new(body: Body, gzip: bool) -> Self {
        Self {
            body,
            inflater: gzip.then(|| flate2::Decompress::new(false)),
            raw: Vec::new(),
            decoded: Vec::new(),
            parsed: 0,
            lines: Vec::new(),
        }
    }

    /// Read until `count` lines arrived, pings aside, or the body ended;
    /// the lines and whether it ended.
    async fn until(mut self, count: usize) -> (Vec<Value>, bool) {
        while self.lines.len() < count {
            let frame = tokio::time::timeout(Duration::from_secs(10), self.body.frame())
                .await
                .expect("memory watch frame");
            let Some(frame) = frame else {
                if self.inflater.is_some() {
                    // a stream that ended carries a whole gzip member.
                    let mut whole = Vec::new();
                    flate2::read::GzDecoder::new(self.raw.as_slice())
                        .read_to_end(&mut whole)
                        .unwrap();
                    assert_eq!(whole, self.decoded);
                }
                return (self.lines, true);
            };
            let Ok(data) = frame.unwrap().into_data() else {
                continue;
            };
            self.raw.extend_from_slice(&data);
            match &mut self.inflater {
                None => self.decoded.extend_from_slice(&data),
                // the deflate stream follows the 10-byte gzip header.
                Some(inflater) => loop {
                    let consumed = 10 + usize::try_from(inflater.total_in()).unwrap();
                    self.decoded.reserve(1 << 20);
                    inflater
                        .decompress_vec(
                            &self.raw[consumed.min(self.raw.len())..],
                            &mut self.decoded,
                            flate2::FlushDecompress::Sync,
                        )
                        .unwrap();
                    if self.decoded.len() < self.decoded.capacity() {
                        break;
                    }
                },
            }
            while let Some(end) = self.decoded[self.parsed..]
                .iter()
                .position(|byte| *byte == b'\n')
            {
                let line = &self.decoded[self.parsed..=self.parsed + end];
                self.parsed += end + 1;
                let line: Value = serde_json::from_slice(line).unwrap();
                if line["type"] != "ping" {
                    self.lines.push(line);
                }
            }
        }
        (self.lines, false)
    }
}

fn version(line: &Value) -> Version {
    serde_json::from_value(line.clone()).unwrap()
}

fn assert_frames(lines: &[Value], replay: &[Version], live: &[Version]) {
    assert_eq!(lines.len(), replay.len() + 1 + live.len());
    let (head, tail) = lines.split_at(replay.len());
    assert_eq!(head.iter().map(version).collect::<Vec<_>>(), replay);
    assert_eq!(tail[0], json!({"type":"ready"}));
    assert_eq!(tail[1..].iter().map(version).collect::<Vec<_>>(), live);
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_replay_and_ready_share_the_frame_that_decides_gzip() {
    // gzip decides from the first frame: a replay whose versions are tiny
    // compresses only while it leaves together with its ready line.
    for size in [1399, 1400] {
        let mut replay = versions(2, 2, "x");
        let pad = size - replay_bytes(&replay);
        replay[1].fact.text.push_str(&"x".repeat(pad));
        assert_eq!(replay_bytes(&replay), size);
        let root = tempfile::tempdir().unwrap();
        journal(root.path(), &replay);
        let app = test_app(&root);
        let (gzip, body) = watch(&app, 0, true).await;
        assert_eq!(gzip, size >= 1400, "{size} bytes");
        let live = change(&app, &replay[0], 60);
        let (lines, _) = Reader::new(body, gzip).until(4).await;
        assert_frames(&lines, &replay, &[live]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_watch_replays_from_its_cursor_then_ready_then_live() {
    let mut stored = versions(130, 10, "a synthetic fact about the fixture");
    let root = tempfile::tempdir().unwrap();
    journal(root.path(), &stored);
    let app = test_app(&root);
    let mut second = 0;
    for gzip in [false, true] {
        // from the start, just before the high water, and at it.
        for behind in [usize::MAX, 1, 0] {
            let n = stored.len();
            let after = n.saturating_sub(behind);
            let (compressed, body) = watch(&app, after as u64, gzip).await;
            assert_eq!(compressed, gzip && after == 0, "after {after}");
            // a change after the head, before the client reads the replay.
            second += 1;
            let live = change(&app, &stored[0], 10_000 + second);
            let replay = stored[after..].to_vec();
            stored.push(live.clone());
            let (lines, _) = Reader::new(body, compressed).until(n - after + 2).await;
            assert_frames(&lines, &replay, &[live]);
        }
    }
}

#[tokio::test]
async fn a_failed_memory_replay_sends_the_good_page_then_an_error() {
    let root = tempfile::tempdir().unwrap();
    let stored = versions(129, 1, "fixture");
    journal(root.path(), &stored);
    let app = test_app(&root);
    let path = root.path().join("state/memory/machine.jsonl");
    let mut bytes = std::fs::read(&path).unwrap();
    let offset = bytes[..bytes.len() - 1]
        .iter()
        .rposition(|&byte| byte == b'\n')
        .unwrap()
        + 1;
    bytes[offset] = b'!';
    std::fs::write(path, bytes).unwrap();
    for (after, gzip) in [(0, false), (0, true), (128, true)] {
        let (compressed, body) = watch(&app, after, gzip).await;
        assert_eq!(compressed, gzip && after == 0);
        let (lines, ended) = Reader::new(body, compressed).until(usize::MAX).await;
        assert!(ended);
        let (error, good) = lines.split_last().expect("a terminal replay failure frame");
        assert_eq!(error, "memory_replay_failed");
        assert_eq!(
            good.iter().map(version).collect::<Vec<_>>(),
            stored[usize::try_from(after).unwrap()..128]
        );
    }
}

#[test]
fn closing_a_memory_watch_unregisters_before_its_queued_page_runs() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let root = tempfile::tempdir().unwrap();
        journal(root.path(), &versions(1, 1, "fixture"));
        let app = test_app(&root);
        let watcher = app.memory.watch(0).unwrap();
        let live = watcher.receiver.clone();
        let (started, waiting) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || {
            started.send(()).unwrap();
            let _ = held.blocking_recv();
        });
        waiting.await.unwrap();
        let body = super::super::values(&app, super::super::Source::Memory(watcher)).into_body();
        // the producer queues its first page behind the blocked worker.
        tokio::task::yield_now().await;
        assert!(!live.is_disconnected());
        drop(body);
        let disconnected = tokio::time::timeout(Duration::from_secs(1), async {
            while !live.is_disconnected() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        release.send(()).unwrap();
        blocker.await.unwrap();
        disconnected.expect("the queued replay must not own the live registration");
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_memory_watch_held_unread_delivers_its_queue_then_ends() {
    let text = "a synthetic fact whose words fill most of the text allowed. ".repeat(4);
    let stored = versions(2048, 200, text.trim_end());
    // more than the stream channel and gzip's first frame hold: the
    // producer is still in the replay when the writes land.
    assert!(replay_bytes(&stored) > 16 * (64 << 10));
    for gzip in [false, true] {
        let root = tempfile::tempdir().unwrap();
        journal(root.path(), &stored);
        let app = test_app(&root);
        let (compressed, body) = watch(&app, 0, gzip).await;
        assert_eq!(compressed, gzip);
        // the watcher queue holds 256; the store drops it at the next.
        let live: Vec<Version> = (1..=257)
            .map(|second| change(&app, &stored[0], 10_000 + second))
            .collect();
        let (lines, ended) = Reader::new(body, gzip).until(usize::MAX).await;
        assert!(ended);
        assert_frames(&lines, &stored, &live[..256]);
        // a reconnect from the last delivered version gets the missed one.
        let (compressed, body) = watch(&app, live[255].seq, gzip).await;
        assert!(!compressed);
        let (lines, _) = Reader::new(body, false).until(2).await;
        assert_frames(&lines, &live[256..], &[]);
    }
}
