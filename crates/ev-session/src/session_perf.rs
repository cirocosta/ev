//! Session load, the full durable append, live fan-out, and per-call
//! preparation, measured on deterministic journals (`make server-perf`).
use super::*;
use crate::context::RequestMessages;
use crate::perf::{self, Mix, Timer};
use bytes::Bytes;
use ev_protocol::authority::Any;
use ev_protocol::model::ToolCall;
use std::hint::black_box;
use std::sync::atomic::AtomicU8;
use std::time::Duration;

fn config(root: &Path) -> Config {
    let mut config = Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.to_path_buf();
    config.provider = Arc::new(ev_provider::Factory {
        home: config.config_directory.clone(),
        codex_home: root.join("codex"),
        environment: BTreeMap::new(),
        version: "perf".into(),
    });
    config
}

fn create(manager: &Manager, root: &Path, n: u64) -> Arc<Session> {
    let settings = Settings {
        provider: "codex".into(),
        model: "gpt-5.5".into(),
        ..Settings::default()
    };
    let cwd = root.to_str().unwrap();
    manager
        .create(&perf::id(n), cwd, Vec::new(), settings, None)
        .unwrap()
}

/// Live events each fan-out sample publishes.
const BATCH: usize = 64;

/// ev-server's `stream::line`, which each subscriber's stream task runs on
/// every live event.
fn line(value: &Value) -> std::result::Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// The payload key of a generated record: its one field besides the
/// sequence, time, and type.
fn payload(record: &Value) -> (&str, &str, Value) {
    let (key, value) = record
        .as_object()
        .unwrap()
        .iter()
        .find(|(key, _)| !matches!(key.as_str(), "seq" | "time" | "type"))
        .unwrap();
    (text(record, "type"), key, value.clone())
}

/// Generated journals fold from their lines' text to the state their
/// decoded records fold to, keeping the same lines.
#[test]
fn generated_journals_fold_alike_from_text() {
    for mix in [Mix::Real, Mix::Small] {
        let records = perf::journal(&perf::id(1), "/work", 2000, mix);
        let bytes = Bytes::from(perf::encode(&records));
        let (mut by_text, mut by_value, mut prepared) = (
            AuthoritativeState::default(),
            AuthoritativeState::default(),
            AuthoritativeState::default(),
        );
        for (record, text) in records
            .iter()
            .zip(std::str::from_utf8(&bytes).unwrap().split_inclusive('\n'))
        {
            let line = bytes.slice_ref(text.as_bytes());
            by_text.apply_text(text, &line).unwrap();
            by_value.apply_line(record, &line).unwrap();
            // as an append prepares it, from the line and its record.
            let event = prepared.prepare_text(record, &line).unwrap();
            prepared.apply_prepared(event).unwrap();
        }
        // the views' hash maps print in their own orders, so compare.
        assert!(by_text == by_value, "{mix:?}");
        assert!(prepared == by_value, "{mix:?}");
        let lines = |state: &AuthoritativeState| -> Vec<_> {
            let records = state.message_records.iter();
            records
                .map(|r| r.line().map(|line| line.as_ptr()))
                .collect()
        };
        assert_eq!(lines(&by_text), lines(&by_value));
        assert_eq!(lines(&prepared), lines(&by_value));
    }
}

/// The generated messages the benches fold pass the authority's message
/// shape check, and each record it admits decodes as a model message, as
/// reading one requires.
#[test]
fn generated_messages_admit_and_decode() {
    for mix in [Mix::Real, Mix::Small] {
        let records = perf::journal(&perf::id(1), "/work", 2000, mix);
        let mut state = AuthoritativeState::default();
        for record in &records {
            state.apply(record).unwrap();
        }
        assert_ne!(state.message_records.len(), 0);
        for record in &state.message_records {
            <ev_protocol::model::Message as serde::Deserialize>::deserialize(&*record.value())
                .unwrap();
        }
    }
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_session_load() {
    perf::header("session load: Manager::get on a fresh manager (open, replay, recovery)");
    let root = perf::scratch("load");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    for (n, (mix, events)) in [
        (Mix::Real, 1000),
        (Mix::Real, 10_000),
        (Mix::Small, 10_000),
        (Mix::Small, 100_000),
    ]
    .into_iter()
    .enumerate()
    {
        let id = perf::id(n as u64 + 1);
        let records = perf::journal(&id, root.to_str().unwrap(), events, mix);
        let bytes = perf::encode(&records);
        perf::write(&directory, &id, &bytes);
        let path = directory.join(format!("{id}.jsonl"));
        let case = format!("{mix:?} {}", records.len());
        let (count, size) = (records.len() as u64, bytes.len() as u64);
        println!("-- {case}: {}", perf::describe(&records));
        drop(records);
        let budget = Duration::from_secs(2);

        let samples = perf::repeat(1, 5, budget, || {
            let manager = Manager::open(config(&root)).unwrap();
            let timer = Timer::start();
            let session = manager.get(&id).unwrap();
            let sample = timer.stop();
            assert_eq!(lock(&session.inner).journal.len() as u64, count);
            drop(session);
            drop(manager);
            sample
        });
        perf::report(
            "session.load",
            &format!("{case} Manager::get"),
            count,
            size,
            &samples,
        );
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            size,
            "load wrote records"
        );

        journal_open(&path, &case, count, size, budget);

        authority_fold(&path, &case, count, size, budget);

        // what a listing does for a session without a cached summary.
        let samples = perf::repeat(1, 5, budget, || {
            let timer = Timer::start();
            let mut state = AuthoritativeState::default();
            Journal::fold(&path, |text, line| {
                state.apply_text(text, &line).map_err(SessionError::from)
            })
            .unwrap();
            black_box(crate::summary::summarize(&state, "", 0, ""));
            timer.stop()
        });
        perf::report(
            "session.describe",
            &format!("{case} fold+summary"),
            count,
            size,
            &samples,
        );
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

/// The authority's fold of the journal at `path`: of records already
/// decoded, and from each line's text, as a load folds them.
fn authority_fold(path: &Path, case: &str, count: u64, size: u64, budget: Duration) {
    let journal = Journal::open(path).unwrap();
    let records: Vec<_> = journal.records(0).collect();
    let samples = perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        let mut state = AuthoritativeState::default();
        let lines = records.iter().zip(journal.lines());
        lines.for_each(|(event, line)| state.apply_line(event, line).unwrap());
        let sample = timer.stop();
        drop(black_box(state));
        sample
    });
    perf::report(
        "session.load",
        &format!("{case} authority fold"),
        count,
        size,
        &samples,
    );
    let texts: Vec<_> = journal
        .lines()
        .iter()
        .map(|line| std::str::from_utf8(line).unwrap())
        .collect();
    let samples = perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        let mut state = AuthoritativeState::default();
        let lines = texts.iter().zip(journal.lines());
        lines.for_each(|(text, line)| state.apply_text(text, line).unwrap());
        let sample = timer.stop();
        drop(black_box(state));
        sample
    });
    perf::report(
        "session.load",
        &format!("{case} fold from text"),
        count,
        size,
        &samples,
    );
}

/// `Journal::open` of the journal at `path`, then its parts: the read
/// with one UTF-8 check, and checking each line as one JSON value, by
/// building a `Value` or as `Any`.
fn journal_open(path: &Path, case: &str, count: u64, size: u64, budget: Duration) {
    let samples = perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        let journal = Journal::open(path).unwrap();
        let sample = timer.stop();
        drop(journal);
        sample
    });
    perf::report(
        "session.load",
        &format!("{case} Journal::open"),
        count,
        size,
        &samples,
    );
    let samples = perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        let text = String::from_utf8(fs::read(path).unwrap()).unwrap();
        let sample = timer.stop();
        drop(black_box(text));
        sample
    });
    perf::report(
        "session.load",
        &format!("{case} read+UTF-8"),
        count,
        size,
        &samples,
    );
    let text = fs::read_to_string(path).unwrap();
    let samples = perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        let values = serde_json::Deserializer::from_str(&text).into_iter::<Value>();
        values.for_each(|value| drop(black_box(value.unwrap())));
        timer.stop()
    });
    perf::report(
        "session.load",
        &format!("{case} Value parse+drop"),
        count,
        size,
        &samples,
    );
    let samples = perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        let values = serde_json::Deserializer::from_str(&text).into_iter::<Any>();
        values.for_each(|value| _ = black_box(value.unwrap()));
        timer.stop()
    });
    perf::report(
        "session.load",
        &format!("{case} Any validation"),
        count,
        size,
        &samples,
    );
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_session_append() {
    let root = perf::scratch("session-append");
    let manager = Manager::open(config(&root)).unwrap();
    let records = perf::journal(&perf::id(2), root.to_str().unwrap(), 420, Mix::Real);
    perf::header(&format!(
        "Session::append (admission, encode, write, sync, apply, publish to 0 subscribers): {}",
        perf::describe(&records)
    ));
    let session = create(&manager, &root, 2);
    let mut samples = Vec::new();
    let mut size = 0;
    for record in &records[1..] {
        let (kind, key, value) = payload(record);
        size += serde_json::to_vec(record).unwrap().len() as u64 + 1;
        let mut owner = lock(&session.inner);
        let timer = Timer::start();
        session
            .append(&mut owner, kind, key, value, AppendClass::Normal)
            .unwrap();
        samples.push(timer.stop());
    }
    let mean = size / (records.len() as u64 - 1);
    perf::report(
        "session.append",
        "real mix, file + journal sync",
        1,
        mean,
        &samples[16..],
    );
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

/// One reasoning segment as a provider streams it: small deltas at 50 a
/// second on a scripted clock, then the end of the segment.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_session_thinking() {
    const DELTAS: u64 = 256;
    const DELTA: &str = "reasoning ab";
    const EVERY: Duration = Duration::from_millis(20);
    let root = perf::scratch("session-thinking");
    let manager = Manager::open(config(&root)).unwrap();
    let session = create(&manager, &root, 3);
    let mut samples = Vec::new();
    let mut records = 0;
    // the turn's thinking budgets would cut a longer run short: a turn each.
    for turn in 0..40 {
        let mut owner = lock(&session.inner);
        let start = json!({"id":format!("t{turn}")});
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                start,
                AppendClass::Normal,
            )
            .unwrap();
        let before = owner.state.last_seq;
        drop(owner);
        let mut now = std::time::Instant::now();
        let timer = Timer::start();
        for _ in 0..DELTAS {
            now += EVERY;
            session.reasoning(DELTA, now);
        }
        let mut owner = lock(&session.inner);
        session.finish_thinking_locked(&mut owner, false).unwrap();
        samples.push(timer.stop());
        records = owner.state.last_seq - before;
        session
            .end_turn(
                &mut owner,
                ev_protocol::model::Usage::default(),
                None,
                false,
            )
            .unwrap();
    }
    perf::header(&format!(
        "Session::reasoning (a segment of {DELTAS} deltas of {} bytes, {} ms apart, then its end): {records} records",
        DELTA.len(),
        EVERY.as_millis()
    ));
    perf::report(
        "session.thinking",
        "one segment, file + journal sync",
        DELTAS,
        DELTAS * DELTA.len() as u64,
        &samples[8..],
    );
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_live_fanout() {
    let root = perf::scratch("fanout");
    let manager = Manager::open(config(&root)).unwrap();
    let session = create(&manager, &root, 3);
    let records = perf::journal(&perf::id(1), "/work", 2000, Mix::Real);
    let size = |event: &Value| serde_json::to_vec(event).unwrap().len();
    let pick = |role: &str, low: usize, high: usize| {
        records
            .iter()
            .find(|r| text(&r["message"], "role") == role && (low..high).contains(&size(r)))
            .cloned()
            .unwrap_or_else(|| panic!("fixture has a {role} message of {low}..{high} bytes"))
    };
    // a transient frame as the turn loop publishes model text; it has no seq.
    let delta = frame(
        "text",
        "text",
        json!({"turn": perf::id(9), "offset": 4096, "delta": "the journal keeps the bytes "}),
    );
    let cases = [
        ("text delta", delta),
        ("assistant call", pick("assistant", 2000, 5000)),
        ("tool result", pick("tool", 5000, 8000)),
        ("tool result large", pick("tool", 60_000, 80_000)),
    ];
    perf::header(
        "live fan-out per event: publish to N subscribers (a live frame is encoded once there; \
         a durable record carries the journal's bytes), then each receives the line it streams \
         (rows keep their names across the encode-once change)",
    );
    for (name, event) in cases {
        fanout(&session, name, &Arc::new(event));
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

/// Time publishing `event` to 1, 4 and 16 subscribers, and each
/// subscriber receiving the line its stream task writes.
fn fanout(session: &Arc<Session>, name: &str, event: &Arc<Value>) {
    let bytes = serde_json::to_vec(&**event).unwrap().len() as u64 + 1;
    let durable = event["seq"].as_u64().unwrap_or(0) > 0;
    // the journal encoded a durable record when it appended it.
    let journaled = line(event).unwrap();
    let samples = perf::repeat(16, 200, Duration::from_millis(300), || {
        let timer = Timer::start();
        for _ in 0..BATCH {
            black_box(line(black_box(event)).unwrap());
        }
        timer.stop()
    });
    perf::report(
        "fanout.encode_once",
        name,
        BATCH as u64,
        bytes * BATCH as u64,
        &samples,
    );
    for subscribers in [1_usize, 4, 16] {
        let subscriptions: Vec<_> = (0..subscribers)
            .map(|_| {
                let after = lock(&session.inner).journal.len() as u64;
                session.subscribe(after).unwrap()
            })
            .collect();
        let case = format!("{name} x{subscribers}");
        let total = bytes * (BATCH * subscribers) as u64;
        // the turn loop builds each live frame, and the journal hands over
        // each record's written line, anyway; prepare copies untimed.
        let frames = || -> (Vec<Value>, Vec<Vec<u8>>) {
            if durable {
                (Vec::new(), vec![journaled.clone(); BATCH])
            } else {
                (vec![Value::clone(event); BATCH], Vec::new())
            }
        };
        let broadcast = |(frames, lines): &mut (Vec<Value>, Vec<Vec<u8>>)| {
            let mut owner = lock(&session.inner);
            if durable {
                session.publish(&mut owner, Arc::clone(event), lines.pop().unwrap().into());
            } else {
                session.broadcast(&mut owner, frames.pop().unwrap());
            }
        };
        let samples = perf::repeat(16, 200, Duration::from_millis(300), || {
            let mut frames = frames();
            let timer = Timer::start();
            for _ in 0..BATCH {
                broadcast(&mut frames);
            }
            let sample = timer.stop();
            for subscription in &subscriptions {
                while subscription.receiver.try_recv().is_ok() {}
            }
            sample
        });
        perf::report("fanout.broadcast", &case, BATCH as u64, total, &samples);
        let samples = perf::repeat(16, 200, Duration::from_millis(300), || {
            let mut frames = frames();
            for _ in 0..BATCH {
                broadcast(&mut frames);
            }
            let timer = Timer::start();
            for subscription in &subscriptions {
                while let Ok(event) = subscription.receiver.try_recv() {
                    black_box(event.line);
                }
            }
            timer.stop()
        });
        perf::report("fanout.recv+encode", &case, BATCH as u64, total, &samples);
        let samples = perf::repeat(16, 200, Duration::from_millis(300), || {
            let mut frames = frames();
            let timer = Timer::start();
            for _ in 0..BATCH {
                broadcast(&mut frames);
                for subscription in &subscriptions {
                    let event = subscription.receiver.try_recv().unwrap();
                    black_box(event.line);
                }
            }
            timer.stop()
        });
        perf::report("fanout.total", &case, BATCH as u64, total, &samples);
        assert_eq!(lock(&session.subscribers).senders.len(), subscribers);
    }
}

/// Marks only the real sender walk, after acquiring the registry lock.
#[derive(Default)]
pub(super) struct SubscriberWalk(AtomicU8);

impl SubscriberWalk {
    const ARMED: u8 = 1;
    const WALKING: u8 = 2;
    const FINISHED: u8 = 3;

    pub(super) fn start(&self) -> bool {
        if self.0.load(Ordering::Acquire) != Self::ARMED {
            return false;
        }
        self.0.store(Self::WALKING, Ordering::Release);
        true
    }

    pub(super) fn finish(&self) {
        self.0.store(Self::FINISHED, Ordering::Release);
    }

    fn arm_and_wait(&self) {
        self.0.store(Self::ARMED, Ordering::Release);
        while self.0.load(Ordering::Acquire) == Self::ARMED {
            std::hint::spin_loop();
        }
    }
}

#[test]
#[ignore = "manual two-CPU teardown latency measurement"]
fn bench_subscriber_drop() {
    println!("\n== Phase-sampled end-to-end subscription drop latency");
    println!("   watcher counts include the departing subscriber and timings are in nanoseconds");
    println!("   walk_observed reads the phase before drop attempts the registry lock");
    println!(
        "   idle and walk_observed use the same accepted pairs and share attempt and miss counts"
    );
    perf::scratch_note();
    let root = perf::scratch("subscriber-drop");
    let manager = Manager::open(config(&root)).unwrap();
    let session = create(&manager, &root, 1);
    let event = frame(
        "text",
        "text",
        json!({"turn": perf::id(9), "offset": 0, "delta": "x"}),
    );
    let line = journal::encode(&event).unwrap();
    let cursor = lock(&session.inner).journal.len() as u64;
    for watchers in [64, 512, 4096] {
        subscriber_drop(&session, watchers, cursor, &event, &line);
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

fn subscriber_drop(
    session: &Arc<Session>,
    watchers: usize,
    cursor: u64,
    event: &Value,
    line: &Bytes,
) {
    const WARMUP: usize = 16;
    const SAMPLES: usize = 512;
    const ATTEMPTS: usize = SAMPLES * 4;
    let remaining: Vec<_> = (1..watchers)
        .map(|_| session.subscribe(cursor).unwrap())
        .collect();
    let walk = &session.subscriber_walk;
    let publish = || session.broadcast(&mut lock(&session.inner), event.clone());
    let (attempts, mut idle, mut walk_samples) = std::thread::scope(|scope| {
        let (send, pending) = flume::bounded::<(Subscription, bool)>(0);
        let (complete, completed) = flume::bounded(0);
        scope.spawn(move || {
            for (subscription, contend) in pending {
                if contend {
                    walk.arm_and_wait();
                }
                let started = Instant::now();
                // sample the phase inside the timer. The walk can finish
                // between this read and the lock attempt in Drop.
                let observed = contend && walk.0.load(Ordering::Acquire) == SubscriberWalk::WALKING;
                drop(subscription);
                if complete.send((started.elapsed(), observed)).is_err() {
                    break;
                }
            }
        });
        let trial = |contend: bool| {
            let departing = session.subscribe(cursor).unwrap();
            if !contend {
                // give the idle drop the same queued frame as the phase-sampled drop.
                publish();
            }
            send.send((departing, contend)).unwrap();
            if contend {
                while walk.0.load(Ordering::Acquire) != SubscriberWalk::ARMED {
                    std::hint::spin_loop();
                }
                publish();
                // Release the dropper even if publication skipped the walk.
                if walk.0.load(Ordering::Acquire) == SubscriberWalk::ARMED {
                    walk.finish();
                }
            }
            let result = completed.recv().unwrap();
            for subscriber in &remaining {
                assert_eq!(subscriber.receiver.try_recv().unwrap().line, *line);
            }
            assert_eq!(lock(&session.subscribers).senders.len(), remaining.len());
            result
        };
        sample_subscriber_drops(WARMUP, SAMPLES, ATTEMPTS, trial)
    });
    report_subscriber_drop("idle", watchers, attempts, &mut idle);
    report_subscriber_drop("walk_observed", watchers, attempts, &mut walk_samples);
    assert_eq!(
        walk_samples.len(),
        SAMPLES,
        "too few walk observations at {watchers} watchers; run on at least two available CPUs"
    );
}

fn sample_subscriber_drops(
    warmup: usize,
    samples: usize,
    limit: usize,
    mut trial: impl FnMut(bool) -> (Duration, bool),
) -> (usize, Vec<Duration>, Vec<Duration>) {
    let mut attempts = 0;
    let mut idle = Vec::with_capacity(samples);
    let mut walk_samples = Vec::with_capacity(samples);
    for attempt in 0..warmup + limit {
        let ((control, _), (sample, observed)) = if attempt.is_multiple_of(2) {
            (trial(false), trial(true))
        } else {
            let walk_sample = trial(true);
            (trial(false), walk_sample)
        };
        if attempt < warmup {
            continue;
        }
        attempts += 1;
        if observed {
            idle.push(control);
            walk_samples.push(sample);
            if walk_samples.len() == samples {
                break;
            }
        }
    }
    (attempts, idle, walk_samples)
}

#[test]
fn subscriber_drop_samples_keep_only_paired_controls() {
    let ns = Duration::from_nanos;
    let mut controls = [ns(1), ns(2), ns(3), ns(4)].into_iter();
    let mut walks = [(ns(5), true), (ns(6), true), (ns(7), false), (ns(8), true)].into_iter();
    let (attempts, idle, walk_samples) = sample_subscriber_drops(1, 2, 4, |contend| {
        if contend {
            walks.next().unwrap()
        } else {
            (controls.next().unwrap(), false)
        }
    });
    assert_eq!(attempts, 3);
    assert_eq!(idle, [ns(2), ns(4)]);
    assert_eq!(walk_samples, [ns(6), ns(8)]);
    assert_eq!(attempts - walk_samples.len(), 1);
}

fn report_subscriber_drop(mode: &str, watchers: usize, attempts: usize, times: &mut [Duration]) {
    times.sort_unstable();
    let at = |percent: usize| {
        let rank = (times.len() * percent).div_ceil(100);
        rank.checked_sub(1).map(|index| times[index].as_nanos())
    };
    let row = json!({"mode": mode, "watchers": watchers, "attempts": attempts,
        "samples": times.len(), "misses": attempts - times.len(),
        "p95_ns": at(95), "p99_ns": at(99)});
    println!("EV_FANOUT_DROP {row}");
}

fn codex_config(root: &Path, settings: &Settings) -> ev_provider::codex::Config {
    ev_provider::codex::Config {
        model: settings.model.clone(),
        effort: String::new(),
        home: root.join("home"),
        codex_home: root.join("codex"),
        version: "perf".into(),
    }
}

fn chat(settings: &Settings) -> ev_provider::chat::Chat {
    ev_provider::chat::Chat::new(ev_provider::chat::Config::new(
        "test".into(),
        settings.model.clone(),
        "https://example.com".into(),
        Arc::new(|| panic!("building a body needs no credentials")),
    ))
    .unwrap()
}

fn chat_encode(
    settings: &Settings,
    request: &ev_provider::Request,
    (case, count, size): (&str, u64, u64),
) {
    let chat = chat(settings);
    let samples = perf::repeat(2, 10, Duration::from_secs(2), || {
        let timer = Timer::start();
        black_box(chat.encode(request, false).unwrap());
        timer.stop()
    });
    perf::report(
        "request.build",
        &format!("{case} chat encode, later call"),
        count,
        size,
        &samples,
    );
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_request_build() {
    perf::header(
        "one provider call's request: Session::request, estimate, Codex and Chat bodies, encoding, zstd",
    );
    let root = perf::scratch("request");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let settings = Settings {
        provider: "codex".into(),
        model: "gpt-5.5".into(),
        ..Settings::default()
    };
    let codex = ev_provider::codex::Codex::new(codex_config(&root, &settings)).unwrap();
    for (n, events) in [1000, 4000].into_iter().enumerate() {
        let id = perf::id(n as u64 + 1);
        let records = perf::journal(&id, root.to_str().unwrap(), events, Mix::Real);
        let bytes = perf::encode(&records);
        perf::write(&directory, &id, &bytes);
        let (count, size) = (records.len() as u64, bytes.len() as u64);
        drop(records);
        let manager = Manager::open(config(&root)).unwrap();
        let session = manager.get(&id).unwrap();
        let tools = ev_tools::ToolSet::new(root.clone(), BTreeMap::new());
        let request = session.request(&settings, &tools);
        let case = format!("Real {count}, {} messages", request.messages.len());
        let budget = Duration::from_secs(2);
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(session.request(&settings, &tools));
            timer.stop()
        });
        perf::report(
            "request.build",
            &format!("{case} request"),
            count,
            size,
            &samples,
        );
        // a turn's later call: earlier calls decoded all but its new records.
        let mut decoded = RequestMessages::default();
        session.turn_request(&settings, &tools, &mut decoded);
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(session.turn_request(&settings, &tools, &mut decoded));
            timer.stop()
        });
        perf::report(
            "request.build",
            &format!("{case} turn_request"),
            count,
            size,
            &samples,
        );
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(crate::runtime::estimate(&codex, &request));
            timer.stop()
        });
        perf::report(
            "request.build",
            &format!("{case} estimate"),
            count,
            size,
            &samples,
        );
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(codex.body(&request).unwrap());
            timer.stop()
        });
        perf::report(
            "request.build",
            &format!("{case} codex body"),
            count,
            size,
            &samples,
        );
        let body = codex.body(&request).unwrap();
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(serde_json::to_vec(&body).unwrap());
            timer.stop()
        });
        perf::report(
            "request.build",
            &format!("{case} encode"),
            count,
            size,
            &samples,
        );
        chat_encode(&settings, &request, (&case, count, size));
        sends(&root, &settings, &codex, &request, (&case, count, size));
        drop(session);
        manager.shutdown().unwrap();
        early_edit(&root, &settings, events);
    }
    fs::remove_dir_all(root).unwrap();
}

/// compare first and repeated encoding with the real session reader.
/// both paths open the attachment and verify its hash on each call.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_verified_image_encoding() {
    use ev_provider::{Message, Request, codex};

    fn measure<T>(provider: &str, make: impl Fn() -> T, encode: impl Fn(&T) -> Vec<u8>) {
        let kept = make();
        let expected = encode(&kept);
        assert!(expected.len() > 1 << 20);
        for (label, first) in [("first", true), ("repeat", false)] {
            let samples = perf::repeat(2, 10, Duration::from_secs(1), || {
                let fresh = first.then(&make);
                let adapter = fresh.as_ref().unwrap_or(&kept);
                let timer = Timer::start();
                let bytes = encode(adapter);
                let sample = timer.stop();
                assert_eq!(bytes, expected);
                sample
            });
            perf::report(
                "request.image",
                &format!("{provider} {label}"),
                1,
                expected.len() as u64,
                &samples,
            );
        }
    }
    perf::header("encoding a request with a verified 1 MiB image");
    let root = perf::scratch("verified-image");
    let manager = Manager::open(config(&root)).unwrap();
    let session = create(&manager, &root, 1);
    let settings = Settings {
        model: "gpt-5.5".into(),
        ..Settings::default()
    };
    let mut gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;".to_vec();
    gif.resize(1 << 20, 0);
    let image = session.put_blob(&gif).unwrap();
    let request = Request {
        messages: vec![Arc::new(Message {
            role: "user".into(),
            attachments: vec![serde_json::from_value(image).unwrap()],
            ..Message::default()
        })],
        blobs: session.request(&settings, &session.toolset()).blobs,
        ..Request::default()
    };
    measure(
        "codex",
        || codex::Codex::new(codex_config(&root, &settings)).unwrap(),
        |adapter| adapter.encode(&request, false).unwrap(),
    );
    measure(
        "chat",
        || chat(&settings),
        |adapter| adapter.encode(&request, false).unwrap(),
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Short requests isolate fixed costs and the copies of a single large
/// attachment. Both adapters read the same in-memory blob on every call.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_provider_payload() {
    use ev_provider::{Attachment, Message, Request, codex};
    perf::header("short provider requests with and without an image");
    let root = perf::scratch("payload");
    let settings = Settings {
        model: "gpt-5.5".into(),
        ..Settings::default()
    };
    let codex = codex::Codex::new(codex_config(&root, &settings)).unwrap();
    let chat = chat(&settings);
    let image = Attachment {
        r#ref: "0".repeat(64),
        mime: "image/png".into(),
        size: 1 << 20,
        ..Attachment::default()
    };
    for (case, attachments) in [("text", vec![]), ("1 MiB image", vec![image])] {
        let request = Request {
            messages: vec![Arc::new(Message {
                role: "user".into(),
                text: "What changed?".into(),
                attachments,
                ..Message::default()
            })],
            blobs: Some(Arc::new(|_: &str| Ok(vec![42; 1 << 20]))),
            ..Request::default()
        };
        let bytes = codex.encode(&request, false).unwrap();
        assert_eq!(
            bytes,
            serde_json::to_vec(&codex.body(&request).unwrap()).unwrap()
        );
        if request.messages[0].attachments.is_empty() {
            let samples = perf::repeat(2, 10, Duration::from_secs(2), || {
                let fresh = codex::Codex::new(codex_config(&root, &settings)).unwrap();
                let timer = Timer::start();
                black_box(fresh.encode(&request, false).unwrap());
                timer.stop()
            });
            perf::report(
                "request.payload",
                "text codex encode, first call",
                1,
                bytes.len() as u64,
                &samples,
            );
        }
        let samples = perf::repeat(2, 10, Duration::from_secs(2), || {
            let timer = Timer::start();
            black_box(codex.encode(&request, false).unwrap());
            timer.stop()
        });
        perf::report(
            "request.payload",
            &format!("{case} codex encode"),
            1,
            bytes.len() as u64,
            &samples,
        );
        let bytes = ev_provider::json_len(&chat.body(&request).unwrap()).unwrap();
        let samples = perf::repeat(2, 10, Duration::from_secs(2), || {
            let timer = Timer::start();
            black_box(chat.body(&request).unwrap());
            timer.stop()
        });
        perf::report(
            "request.payload",
            &format!("{case} chat body"),
            1,
            bytes as u64,
            &samples,
        );
    }
    fs::remove_dir_all(root).unwrap();
}

/// A turn's later request on a journal whose first turn is followed by a
/// file edit, whose synthetic record precedes nearly every other one.
fn early_edit(root: &Path, settings: &Settings, events: usize) {
    let id = perf::id(100 + events as u64);
    let mut records = perf::journal(&id, root.to_str().unwrap(), events, Mix::Real);
    let end = records
        .iter()
        .position(|record| text(record, "type") == "turn.end")
        .unwrap();
    let mut edit = json!({"seq": 0, "time": records[end]["time"], "type": "file.edit",
        "file_edit": {"client": "human", "edit": {"path": "/work/a.rs", "added": 1,
            "removed": 0, "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}});
    edit["seq"] = json!(end + 2);
    records.insert(end + 1, edit);
    for (seq, record) in records.iter_mut().enumerate().skip(end + 2) {
        record["seq"] = json!(seq + 1);
    }
    let bytes = perf::encode(&records);
    perf::write(&root.join("sessions"), &id, &bytes);
    let (count, size) = (records.len() as u64, bytes.len() as u64);
    drop(records);
    let manager = Manager::open(config(root)).unwrap();
    let session = manager.get(&id).unwrap();
    let tools = ev_tools::ToolSet::new(root.to_path_buf(), BTreeMap::new());
    let mut decoded = RequestMessages::default();
    let request = session.turn_request(settings, &tools, &mut decoded);
    let case = format!("Real {count}, {} messages", request.messages.len());
    let samples = perf::repeat(2, 10, Duration::from_secs(2), || {
        let timer = Timer::start();
        black_box(session.turn_request(settings, &tools, &mut decoded));
        timer.stop()
    });
    perf::report(
        "request.build",
        &format!("{case} early edit turn_request"),
        count,
        size,
        &samples,
    );
    drop(session);
    manager.shutdown().unwrap();
}

/// Start a turn in progress with 12 tool rounds, as a later call in it
/// prepares; returns the records appended.
fn open_turn(session: &Session) -> u64 {
    open_turn_with(session, "go on", 64)
}

fn open_turn_with(session: &Session, message: &str, output_lines: usize) -> u64 {
    let input = new_id();
    let mut appended = vec![
        (
            "input",
            "input",
            json!({"id":input,"text":message,"mode":"queue"}),
        ),
        ("turn.start", "turn_start", json!({"id":new_id()})),
        (
            "message",
            "message",
            json!({"role":"user","text":message,"input":input}),
        ),
    ];
    for _ in 0..12 {
        let call = new_id();
        appended.push((
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[{"id":call,"name":"shell","arguments":{"command":"ls"}}]}),
        ));
        appended.push((
            "message",
            "message",
            json!({"role":"tool","tool_call_id":call,"text":"crates/ev-session/src/lib.rs\n".repeat(output_lines)}),
        ));
    }
    let added = appended.len() as u64;
    let mut owner = lock(&session.inner);
    for (kind, key, value) in appended {
        session
            .append(&mut owner, kind, key, value, AppendClass::Normal)
            .unwrap();
    }
    added
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_skill_request() {
    perf::header("one request with repeated 64 KiB skill deliveries");
    let root = perf::scratch("skill-request");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let original = "a".repeat(64 << 10);
    let mut changed = original.clone();
    changed.replace_range(changed.len() - 1.., "b");
    for (n, (count, change, cut)) in [
        (1, 0, 0),
        (10, 0, 0),
        (100, 0, 0),
        (1000, 0, 0),
        (1000, 500, 0),
        (1000, 1, 0),
        (1000, 0, 500),
    ]
    .into_iter()
    .enumerate()
    {
        let id = perf::id(n as u64 + 1);
        let mut records = perf::journal(&id, root.to_str().unwrap(), 2, Mix::Small);
        let at = records
            .iter()
            .position(|r| r["message"]["role"] == "user")
            .unwrap()
            + 1;
        let time = records[at - 1]["time"].clone();
        records.splice(at..at, (0..count).map(|i| {
            // when change is one, every comparison reaches the final
            // byte and still misses.
            let body = if change > 0 && (i / change) % 2 == 1 { &changed } else { &original };
            json!({"time":time,"type":"message","message":{"role":"user","skill":"/work/draft/SKILL.md","text":body}})
        }));
        if cut > 0 {
            // skip the initial user input and the first 'cut' deliveries.
            records.insert(
                at + count,
                json!({"time":time,"type":"compact",
                "compact":{"start":cut + 1,"summary":"earlier work"}}),
            );
        }
        for (seq, record) in records.iter_mut().enumerate().skip(at) {
            record["seq"] = json!(seq + 1);
        }
        perf::write(&directory, &id, &perf::encode(&records));
        drop(records);
        skill_requests(
            &root,
            &id,
            &format!("{count} change={change} cut={cut}"),
            count - cut,
            original.len(),
            if change == 0 {
                1
            } else {
                count.div_ceil(change)
            },
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_skill_request_turns() {
    perf::header("one request after separate turns requesting a 4 KiB skill");
    let root = perf::scratch("skill-turns");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let body = "Check the draft\n".repeat(256);
    for count in [0, 1, 10, 100] {
        let id = perf::id(count + 1);
        let mut records = perf::journal(&id, root.to_str().unwrap(), 2, Mix::Small);
        records.truncate(1);
        let time = records[0]["time"].clone();
        for i in 0..count.max(1) {
            let input = perf::id(i * 2 + 1);
            let turn = perf::id(i * 2 + 2);
            let text = if count == 0 {
                "Review this."
            } else {
                "Use $draft."
            };
            records.extend([
                json!({"type":"input","input":{"id":input,"mode":"queue","text":text}}),
                json!({"type":"turn.start","turn_start":{"id":turn}}),
                json!({"type":"message","message":{"role":"user","input":input,"text":text}}),
            ]);
            if count > 0 {
                records.push(json!({"type":"message","message":{"role":"user",
                    "skill":"/work/draft/SKILL.md","text":body}}));
            }
            records.extend([
                json!({"type":"message","message":{"role":"assistant","text":"Reviewed."}}),
                json!({"type":"turn.end","turn_end":{"id":turn,"status":"done"}}),
            ]);
        }
        for (seq, record) in records.iter_mut().enumerate().skip(1) {
            record["seq"] = json!(seq + 1);
            record["time"] = time.clone();
        }
        perf::write(&directory, &id, &perf::encode(&records));
        drop(records);
        skill_requests(
            &root,
            &id,
            &format!("{count} in turns"),
            usize::try_from(count).unwrap(),
            body.len(),
            usize::from(count > 0),
        );
    }
    fs::remove_dir_all(root).unwrap();
}

fn skill_requests(root: &Path, id: &str, case: &str, count: usize, size: usize, full: usize) {
    let tools = ev_tools::ToolSet::new(root.to_owned(), BTreeMap::new());
    let settings = Settings {
        provider: "codex".into(),
        model: "gpt-5.5".into(),
        ..Settings::default()
    };
    let bytes = (count * size) as u64;
    // exclude journal loading, but include dropping the request and its
    // turn-local decoder. the first projection has no prior derived data.
    let fresh = |session: &Arc<Session>| {
        let timer = Timer::start();
        black_box(session.turn_request(&settings, &tools, &mut RequestMessages::default()));
        timer.stop()
    };
    let samples = perf::repeat(1, 5, Duration::from_millis(300), || {
        let manager = Manager::open(config(root)).unwrap();
        let sample = fresh(&manager.get(id).unwrap());
        manager.shutdown().unwrap();
        sample
    });
    perf::report("skill.first", case, 1, bytes, &samples);

    let manager = Manager::open(config(root)).unwrap();
    let session = manager.get(id).unwrap();
    let mut decoded = RequestMessages::default();
    let request = session.turn_request(&settings, &tools, &mut decoded);
    assert_eq!(
        request
            .messages
            .iter()
            .filter(|m| m.text.len() == size)
            .count(),
        full
    );
    assert_eq!(
        request.messages,
        session
            .turn_request(&settings, &tools, &mut RequestMessages::default())
            .messages
    );
    drop(request);
    let samples = perf::repeat(2, 25, Duration::from_millis(500), || {
        let timer = Timer::start();
        black_box(session.turn_request(&settings, &tools, &mut decoded));
        timer.stop()
    });
    perf::report("skill.request", case, 1, bytes, &samples);
    drop(decoded);
    let samples = perf::repeat(2, 10, Duration::from_millis(500), || fresh(&session));
    perf::report("skill.turn", case, 1, bytes, &samples);
    drop(session);
    manager.shutdown().unwrap();
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_skill_prepare() {
    perf::header("warm skill delivery checks after twelve tool rounds");
    let root = perf::scratch("skill-prepare");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    for (n, (events, skill_count)) in [(1000, 1), (1000, 4), (10_000, 1), (10_000, 4)]
        .into_iter()
        .enumerate()
    {
        let id = perf::id(n as u64 + 1);
        let catalog: Vec<_> = (1..=skill_count)
            .map(|index| {
                let path = root.join(format!("skill-{index}.md"));
                fs::write(&path, "Preserve the existing draft.\n".repeat(16)).unwrap();
                ev_protocol::Skill {
                    name: format!("draft-{index}"),
                    path: path.to_string_lossy().into(),
                    description: "Prepare a draft".into(),
                }
            })
            .collect();
        let mut journal = perf::journal(&id, root.to_str().unwrap(), events, Mix::Real);
        journal[0]["session"]["skills"] = json!(catalog);
        let bytes = perf::encode(&journal);
        perf::write(&directory, &id, &bytes);
        let (count, size) = (journal.len() as u64, bytes.len() as u64);
        drop(journal);
        let manager = Manager::open(config(&root)).unwrap();
        let session = manager.get(&id).unwrap();
        let input = catalog
            .iter()
            .map(|skill| format!("${}", skill.name))
            .collect::<Vec<_>>()
            .join(" ");
        let added = open_turn_with(&session, &input, 4096);
        let cancel = AtomicBool::new(false);
        session.prepare_context(&cancel).unwrap();
        let case = format!("Real {count}, {skill_count} skills");
        let work = {
            let owner = lock(&session.inner);
            let records = &owner.state.message_records;
            let selected = &records[records.len() - skill_count..];
            assert!(
                selected
                    .iter()
                    .zip(&catalog)
                    .all(|(record, skill)| record.value()["skill"] == skill.path)
            );
            let bytes = |records: &[ev_protocol::authority::MessageRecord]| {
                records
                    .iter()
                    .filter_map(|record| record.line())
                    .map(Bytes::len)
                    .sum::<usize>()
            };
            json!({"case":case,"history_records":records.len(),"history_line_bytes":bytes(records),
                "selected_records":selected.len(),"selected_line_bytes":bytes(selected)})
        };
        println!("EV_SKILL_WORK {work}");
        let samples = perf::repeat(2, 10, Duration::from_secs(1), || {
            let timer = Timer::start();
            session.prepare_context(&cancel).unwrap();
            timer.stop()
        });
        perf::report("skill.prepare", &case, count, size, &samples);
        skill_prepare_reader_wait(&session, &cancel, &case);
        assert_eq!(
            lock(&session.inner).state.last_seq,
            count + added + skill_count as u64
        );
        manager.shutdown().unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

fn skill_prepare_reader_wait(session: &Session, cancel: &AtomicBool, case: &str) {
    let deadline = Instant::now() + Duration::from_secs(1);
    let (polls, mut waits) = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut polls = 0;
            let mut waits = Vec::new();
            while Instant::now() < deadline {
                let started = Instant::now();
                if let Err(std::sync::TryLockError::WouldBlock) = session.inner.try_lock() {
                    drop(lock(&session.inner));
                    waits.push(started.elapsed());
                }
                polls += 1;
                std::thread::sleep(Duration::from_micros(100));
            }
            (polls, waits)
        });
        while Instant::now() < deadline {
            session.prepare_context(cancel).unwrap();
        }
        reader.join().unwrap()
    });
    waits.sort_unstable();
    let percentile = |percent| {
        let index = waits.len().checked_sub(1)? * percent / 100;
        waits.get(index).map(Duration::as_nanos)
    };
    let result = json!({"case":case,"polls":polls,"blocked":waits.len(),
        "blocked_p50_ns":percentile(50),"blocked_p90_ns":percentile(90)});
    println!("EV_SKILL_READER {result}");
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_turn_prepare() {
    perf::header("what each provider call prepares under the session lock: context");
    let root = perf::scratch("prepare");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    for (n, events) in [1000, 4000, 10_000].into_iter().enumerate() {
        let id = perf::id(n as u64 + 1);
        let records = perf::journal(&id, root.to_str().unwrap(), events, Mix::Real);
        let bytes = perf::encode(&records);
        perf::write(&directory, &id, &bytes);
        let (count, size) = (records.len() as u64, bytes.len() as u64);
        drop(records);
        let manager = Manager::open(config(&root)).unwrap();
        let session = manager.get(&id).unwrap();
        let added = open_turn(&session);
        let cancel = AtomicBool::new(false);
        let budget = Duration::from_secs(2);
        let case = format!("Real {count}");
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            session.prepare_context(&cancel).unwrap();
            timer.stop()
        });
        perf::report(
            "turn.prepare",
            &format!("{case} prepare_context"),
            count,
            size,
            &samples,
        );
        // preparation appends nothing once the turn has its context.
        assert_eq!(lock(&session.inner).state.last_seq, count + added);
        drop(session);
        manager.shutdown().unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_recovery_attach() {
    perf::header("first viewer after a restart during a turn");
    let root = perf::scratch("recovery");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    for events in [1000, 10_000] {
        let id = perf::id(1);
        let mut records = perf::journal(&id, "/tmp", events, Mix::Real);
        // simulate a crash between the last message and the end of the turn.
        assert_eq!(records.pop().unwrap()["type"], "turn.end");
        let count = records.len() as u64;
        let bytes = perf::encode(&records);
        drop(records);
        let samples = perf::repeat(2, 12, Duration::ZERO, || {
            perf::write(&directory, &id, &bytes);
            let manager = Manager::open(config(&root)).unwrap();
            let timer = Timer::start();
            let Attached::Live(live) = manager.attach(&id, count).unwrap() else {
                panic!("interrupted turn did not recover");
            };
            let sample = timer.stop();
            assert_eq!(live.next, count + 1);
            drop(live);
            manager.shutdown().unwrap();
            sample
        });
        perf::report(
            "attach.recover",
            &format!("Real {count} at end"),
            count,
            bytes.len() as u64,
            &samples,
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_dormant_attach() {
    perf::header("a viewer attaching again to an unloaded journal, at its end or behind");
    let root = perf::scratch("dormant");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let id = perf::id(1);
    let records = perf::journal(&id, root.to_str().unwrap(), 110_000, Mix::Small);
    let bytes = perf::encode(&records);
    perf::write(&directory, &id, &bytes);
    let (count, size) = (records.len() as u64, bytes.len() as u64);
    drop(records);
    let manager = Manager::open(config(&root)).unwrap();
    // a load and an unload, as a session that idled leaves it.
    drop(manager.get(&id).unwrap());
    while manager.unload_idle(Duration::ZERO).is_empty() {}
    let samples = perf::repeat(2, 10, Duration::from_secs(2), || {
        let timer = Timer::start();
        let attached = manager.attach(&id, count).unwrap();
        let sample = timer.stop();
        assert!(matches!(attached, Attached::Dormant(_)));
        sample
    });
    perf::report(
        "attach.dormant",
        &format!("Small {count} at the end"),
        count,
        size,
        &samples,
    );
    // a viewer that comes back far behind, as one that slept.
    for percent in [0, 50, 99] {
        let after = count * percent / 100;
        let samples = perf::repeat(2, 10, Duration::from_secs(2), || {
            let timer = Timer::start();
            let attached = manager.attach(&id, after).unwrap();
            let sample = timer.stop();
            let Attached::Dormant(dormant) = attached else {
                panic!("a settled unloaded session attached live");
            };
            assert_eq!(dormant.next, count);
            sample
        });
        perf::report(
            "attach.dormant",
            &format!("Small {count} from {percent}%"),
            count,
            size,
            &samples,
        );
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// What a call sends for `request`, as the Codex adapter builds it; `of`
/// names the case and its journal's records and bytes.
fn sends(
    root: &Path,
    settings: &Settings,
    codex: &ev_provider::codex::Codex,
    request: &ev_provider::Request,
    of: (&str, u64, u64),
) {
    let (case, count, size) = of;
    let budget = Duration::from_secs(2);
    // what a call sends, as the adapter builds it: a turn's first
    // call encodes every message; a later one, after two more
    // messages, only those.
    let samples = perf::repeat(2, 10, budget, || {
        let fresh = ev_provider::codex::Codex::new(codex_config(root, settings)).unwrap();
        let timer = Timer::start();
        black_box(fresh.encode(request, false).unwrap());
        timer.stop()
    });
    perf::report(
        "request.build",
        &format!("{case} codex encode, first call"),
        count,
        size,
        &samples,
    );
    let mut earlier = request.clone();
    earlier.messages.truncate(earlier.messages.len() - 2);
    let samples = perf::repeat(2, 10, budget, || {
        codex.encode(&earlier, false).unwrap();
        let timer = Timer::start();
        black_box(codex.encode(request, false).unwrap());
        timer.stop()
    });
    perf::report(
        "request.build",
        &format!("{case} codex encode, later call"),
        count,
        size,
        &samples,
    );
    let samples = perf::repeat(2, 10, budget, || {
        codex.encode(&earlier, false).unwrap();
        let timer = Timer::start();
        black_box(crate::runtime::estimate(codex, request));
        black_box(codex.encode(request, false).unwrap());
        timer.stop()
    });
    perf::report(
        "request.build",
        &format!("{case} estimate + codex encode, later call"),
        count,
        size,
        &samples,
    );
    let json = codex.encode(request, false).unwrap();
    let samples = perf::repeat(2, 10, budget, || {
        let timer = Timer::start();
        black_box(ev_provider::codex::compress(&json).unwrap());
        timer.stop()
    });
    perf::report(
        "request.build",
        &format!("{case} zstd of {} KiB", json.len() >> 10),
        count,
        size,
        &samples,
    );
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_shell_run() {
    perf::header("a turn's `shell run` of `true`, from dispatch to its tool result");
    let root = perf::scratch("shell");
    let manager = Manager::open(config(&root)).unwrap();
    let settings = Settings {
        provider: "codex".into(),
        model: "gpt-5.5".into(),
        ..Settings::default()
    };
    // a client sends its environment; with no PATH, std forks to find bash.
    let path = format!("PATH={}", std::env::var("PATH").unwrap_or_default());
    let session = manager
        .create(
            &perf::id(1),
            root.to_str().unwrap(),
            vec![path],
            settings.clone(),
            None,
        )
        .unwrap();
    open_turn(&session);
    let tools = session.toolset();
    let cancel = AtomicBool::new(false);
    // the model's call is recorded before the run, outside the clock.
    let call = |command: &str, yield_ms: u64| {
        let call = ToolCall {
            id: new_id(),
            name: "shell".into(),
            arguments: json!({"action":"run","command":command,"yield_ms":yield_ms}),
        };
        let issued = json!({"role":"assistant","tool_calls":[call]});
        session.record(issued).unwrap();
        call
    };
    let run = |call: &ToolCall, settings: &Settings| {
        session
            .serial_call(&tools, call, &[], settings, &cancel)
            .unwrap();
    };
    let mut ran = 0;
    let mut sample = |settings: &Settings| {
        let call = call("true", 10_000);
        let timer = Timer::start();
        run(&call, settings);
        let sample = timer.stop();
        ran += 1;
        sample
    };
    // the first 31 runs evict nothing; later ones each evict an ended shell.
    let samples = perf::repeat(1, 30, Duration::ZERO, || sample(&settings));
    perf::report("shell.run", "true, under 32 retained", 1, 0, &samples);
    let budget = Duration::from_secs(2);
    let samples = perf::repeat(2, 30, budget, || sample(&settings));
    perf::report("shell.run", "true, evicting one", 1, 0, &samples);
    // every run recorded its start and its exit before its result.
    let owner = lock(&session.inner);
    let shells = &owner.state.view.shell_processes;
    assert_eq!(shells.len(), ran);
    assert!(shells.values().all(|shell| shell.end.is_some()));
    drop(owner);
    // threads while a shell runs, and once it was stopped.
    let rest = perf::process::memory().1.cast_signed();
    let call = call("sleep 30", 0);
    run(&call, &settings);
    let running = perf::process::memory().1.cast_signed() - rest;
    let id = format!("sh{}", ran + 1);
    let stop = ToolCall {
        id: new_id(),
        name: "shell".into(),
        arguments: json!({"action":"stop","id":id,"force":true}),
    };
    session
        .record(json!({"role":"assistant","tool_calls":[stop]}))
        .unwrap();
    run(&stop, &settings);
    let left = perf::process::memory().1.cast_signed() - rest;
    println!("   threads: {running} while one shell runs, {left} after it stopped");
    drop(tools);
    drop(session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Code-mode programs whose nested calls read a small file, from the
/// program's start to its value; the outer result is recorded outside
/// the clock, so each row's counts are per nested call.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_codemode_call() {
    perf::header("a code-mode program's nested read_file calls, each journaled as it runs");
    let root = perf::scratch("codemode");
    let manager = Manager::open(config(&root)).unwrap();
    let session = create(&manager, &root, 1);
    fs::write(
        root.join("file"),
        "crates/ev-session/src/lib.rs\n".repeat(32),
    )
    .unwrap();
    open_turn(&session);
    let tools = session.toolset();
    let offered = tools.specs();
    let cancel = AtomicBool::new(false);
    let read = r#"(call "read_file" {"path":"file"})"#;
    let defer = r#"(defer "read_file" {"path":"file"})"#;
    let cases = [
        (
            "read_file, 1 per program",
            1,
            format!("(len (list {read}))"),
        ),
        (
            "read_file, 16 per program",
            16,
            format!("(len (list {}))", [read; 16].join(" ")),
        ),
        (
            "deferred read_file, 4 at once",
            4,
            format!("(len (resolve [{}]))", [defer; 4].join(" ")),
        ),
    ];
    for (case, calls, source) in cases {
        let mut sample = || {
            // the model's call is recorded before the program, outside the clock.
            let outer = ToolCall {
                id: new_id(),
                name: ev_tools::codemode::TOOL.into(),
                arguments: json!({ "source": source }),
            };
            session
                .record(json!({"role":"assistant","tool_calls":[outer]}))
                .unwrap();
            let syncs = lock(&session.inner).journal.syncs;
            let timer = Timer::start();
            let result = session.program(&tools, &outer, &offered, &cancel).unwrap();
            let sample = timer.stop();
            assert!(!result.failed, "{}", result.text);
            // each nested call syncs its admission and its result.
            assert_eq!(lock(&session.inner).journal.syncs - syncs, 2 * calls);
            session
                .record(json!({"role":"tool","tool_call_id":outer.id,"text":result.text}))
                .unwrap();
            sample
        };
        let samples = perf::repeat(2, 30, Duration::from_secs(2), &mut sample);
        perf::report("codemode.call", case, calls as u64, 0, &samples);
    }
    drop(tools);
    drop(session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Human saves of a 1 MB file that alternate between two versions, each
/// journaling its added and removed line counts.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_file_save() {
    use std::fmt::Write as _;
    perf::header("Session::save_file of a 1 MB file, from the request to its journal sync");
    let root = perf::scratch("file-save");
    let manager = Manager::open(config(&root)).unwrap();
    let session = create(&manager, &root, 1);
    let cwd = root.to_str().unwrap();
    // 4080 lines of 257 bytes; from line 1350, `changed` lines differ and
    // `cut` lines go, all but the middle one.
    let file = |changed: usize, cut: usize| {
        let mut text = String::new();
        for i in 0..4080_usize {
            let at = i.wrapping_sub(1350);
            if at < cut && at != cut / 2 {
                continue;
            }
            let state = if at < changed { 'A' } else { 'B' };
            let _ = writeln!(text, "{i:05}{state} {:249}", "");
        }
        text
    };
    for (case, changed, cut) in [
        ("one line", 1, 0),
        ("500-line rewrite", 500, 0),
        ("700-line rewrite", 700, 0),
        ("1100 lines cut to 1", 0, 1100),
    ] {
        let versions = [file(0, 0), file(changed, cut)];
        fs::write(root.join("note.txt"), &versions[0]).unwrap();
        let mut save = read_file(cwd, "note.txt").unwrap();
        let mut saved = 0;
        let samples = perf::repeat(4, 20, Duration::from_secs(2), || {
            saved += 1;
            save["content"] = json!(versions[saved % 2]);
            let request = save.clone();
            let timer = Timer::start();
            let reply = session.save_file("perf", request).unwrap();
            let sample = timer.stop();
            save["version"] = reply["version"].clone();
            sample
        });
        perf::report("file.save", case, 1, versions[0].len() as u64, &samples);
    }
    drop(session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
