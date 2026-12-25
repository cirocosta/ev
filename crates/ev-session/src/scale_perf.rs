//! Many sessions and many subagents in one Manager (`make server-scale`):
//! what each loaded session costs in memory, descriptors, and threads;
//! concurrent turns whose parents start children through the real
//! delegation path with a scripted provider; and listing and stream open
//! latency while those turns run.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "counts and sizes are reported as ratios, not computed with"
)]
use super::*;
use crate::perf::{self, Mix, alloc, counters, process};
use ev_protocol::model::{Message, ToolCall, Usage};
use ev_provider::{Error, Progress, Provider, Request, Response};
use std::thread;
use std::time::Instant;

/// What each scripted model call takes, so turns overlap as they would
/// with a fast model; the rest of a turn is server work.
const LATENCY: Duration = Duration::from_millis(5);
/// A case that has not finished by then has hung.
const DEADLINE: Duration = Duration::from_secs(120);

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

fn settings(model: &str) -> Settings {
    Settings {
        provider: "test".into(),
        model: model.into(),
        permissions: "full-access".into(),
        ..Settings::default()
    }
}

/// Answers from the request alone: the first call of a turn asks for
/// tools (`children` subagents for a parent that delegates, else two file
/// reads), and any later call gives the final answer.
struct Scripted {
    children: usize,
}
impl RuntimeFactory for Scripted {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(ScriptedTurn {
            children: if settings.model == "child" {
                0
            } else {
                self.children
            },
        }))
    }
}
struct ScriptedTurn {
    children: usize,
}
impl Provider for ScriptedTurn {
    fn model(&self) -> &'static str {
        "scripted"
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        thread::sleep(LATENCY);
        if cancel.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        let called = request.messages.iter().any(|m| !m.tool_calls.is_empty());
        let call = |n: usize, name: &str, arguments: Value| ToolCall {
            id: format!("call_{n}"),
            name: name.into(),
            arguments,
        };
        let tool_calls = if called {
            Vec::new()
        } else if self.children > 0 {
            (0..self.children)
                .map(|n| {
                    call(
                        n,
                        "subagent",
                        json!({"task": format!("Read README.md and report part {n}"),
                            "provider": "test", "model": "child"}),
                    )
                })
                .collect()
        } else {
            (0..2)
                .map(|n| call(n, "read_file", json!({"path": "README.md"})))
                .collect()
        };
        let text = if called {
            "The readme describes the fixture; nothing else to do."
        } else {
            ""
        };
        Ok(Response {
            message: Message {
                role: "assistant".into(),
                text: text.into(),
                tool_calls,
                ..Message::default()
            },
            usage: Usage {
                input_tokens: 2000,
                output_tokens: 40,
                ..Usage::default()
            },
            ..Response::default()
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct Snapshot {
    usage: process::Usage,
    live: i64,
}
fn snapshot() -> Snapshot {
    Snapshot {
        usage: process::usage(),
        live: alloc::live(),
    }
}

/// The nearest-rank percentile of sorted `values`.
fn rank(sorted: &[Duration], percent: usize) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    sorted[(sorted.len() * percent).div_ceil(100).saturating_sub(1)]
}
fn ms(value: Duration) -> String {
    perf::duration(value.as_secs_f64())
}
fn nanos(value: Duration) -> u128 {
    value.as_nanos()
}
fn per(total: i64, n: usize) -> i64 {
    total / i64::try_from(n.max(1)).expect("small")
}
fn signed_size(bytes: i64) -> String {
    if bytes < 0 {
        format!("-{}", perf::size(bytes.unsigned_abs()))
    } else {
        perf::size(bytes.unsigned_abs())
    }
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_scale_loaded_sessions() {
    process::raise_fd_limit();
    println!(
        "\n== loaded sessions in one Manager: Manager::get (or create) of N sessions, \
         then the growth per loaded session (fd soft limit {})",
        process::fd_limit()
    );
    perf::scratch_note();
    println!(
        "{:<28} {:>5} {:>8} {:>9} {:>9} {:>8} {:>9} {:>9} {:>7} {:>8} {:>8} {:>8} {:>6}",
        "case",
        "n",
        "journal",
        "p50",
        "p99",
        "total",
        "RSS/sess",
        "heap/sess",
        "heap/B",
        "fds/sess",
        "thr/sess",
        "RSS",
        "fds"
    );
    // journals of about 400 KB each: the mixes differ in record count.
    // Then long sessions of 10k records: about 45 MB (Real) and 6 MB
    // (Small) of journal each, fewer of them.
    for (mix, events, sessions) in [
        (Mix::Real, 100, 100),
        (Mix::Real, 100, 1000),
        (Mix::Small, 650, 100),
        (Mix::Small, 650, 1000),
        (Mix::Real, 10_000, 4),
        (Mix::Small, 10_000, 20),
    ] {
        loaded(mix, events, sessions);
    }
    for sessions in [100, 1000] {
        created(sessions);
    }
}

/// The archive form (`active_only`) of the check that removing a workspace
/// makes of every other journal in the directory: with nothing kept it
/// reads each one, and with their summaries kept it reads their metadata
/// alone.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_scale_dependents() {
    const JOURNALS: u64 = 1000;
    const EVENTS: usize = 100;
    let root = perf::scratch("scale-dependents");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let mut records = perf::journal(&perf::id(0), root.to_str().unwrap(), EVENTS, Mix::Real);
    let tail = perf::encode(&records[1..]);
    let mut total = 0;
    for n in 1..=JOURNALS {
        let id = perf::id(n);
        records[0]["session"]["id"] = json!(id);
        let mut bytes = perf::encode(&records[..1]);
        bytes.extend_from_slice(&perf::retarget(&tail, &perf::id(0), &id));
        total += bytes.len() as u64;
        perf::write(&directory, &id, &bytes);
    }
    drop(records);
    println!(
        "-- {JOURNALS} journals of Real {EVENTS} records, {} in all",
        perf::size(total)
    );
    // none works in the workspace being removed.
    let owner = perf::id(0);
    let description = json!({"workspace": {"path": root.join("owned-workspace")}});
    let manager = Manager::open(config(&root)).unwrap();
    let budget = Duration::from_secs(2);
    let measure = |case: &str, fast: bool, read: u64| {
        let probe = perf::id(1);
        assert_eq!(manager.with_links(&probe, |_, _| ()).is_some(), fast);
        let samples = perf::repeat(1, 5, budget, || {
            let timer = perf::Timer::start();
            manager
                .check_dependents(&owner, &description, true)
                .unwrap();
            timer.stop()
        });
        perf::report(
            "scale.dependents",
            &format!("{case}, {JOURNALS} journals"),
            JOURNALS,
            read,
            &samples,
        );
    };
    perf::header("check_dependents: one archive's check of every other journal");
    measure("cold", false, total);
    manager.list().unwrap();
    // every journal answers from its summary, so the row mixes no paths
    assert!((1..=JOURNALS).all(|n| manager.with_links(&perf::id(n), |_, _| ()).is_some()));
    // no journal bytes are read, so there is no rate to print
    measure("kept", true, 0);
    manager.shutdown().unwrap();
    drop(manager);

    // Each sample includes the same cache preload as the first archive or
    // delete, but excludes manager startup and does not warm any listing.
    let samples: Vec<_> = (0..5)
        .map(|_| {
            let restarted = Manager::open(config(&root)).unwrap();
            assert!(restarted.with_links(&perf::id(1), |_, _| ()).is_none());
            let timer = perf::Timer::start();
            restarted.catalog.load_cache();
            restarted
                .check_dependents(&owner, &description, true)
                .unwrap();
            let elapsed = timer.stop();
            assert!(
                (1..=JOURNALS).all(|n| restarted.with_links(&perf::id(n), |_, _| ()).is_some())
            );
            restarted.shutdown().unwrap();
            elapsed
        })
        .collect();
    perf::report(
        "scale.dependents",
        &format!("first scan after restart, {JOURNALS} journals"),
        JOURNALS,
        0,
        &samples,
    );
    fs::remove_dir_all(root).unwrap();
}

/// What one create spends under the operation lock, step by step and
/// uncontended: instruction and skill discovery, `git config` and its
/// cached answer, and the directory and record syncs.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_scale_create_steps() {
    let root = perf::scratch("scale-steps");
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let cwd = root.to_str().unwrap();
    println!("-- one create, step by step (uncontended, 50 samples each)");
    let step = |name: &str, run: &mut dyn FnMut()| {
        let mut times: Vec<_> = (0..50)
            .map(|_| {
                let begun = Instant::now();
                run();
                begun.elapsed()
            })
            .collect();
        times.sort_unstable();
        let (p50, p99) = (rank(&times, 50), rank(&times, 99));
        println!("   {name:<24} p50 {:>9} p99 {:>9}", ms(p50), ms(p99));
        println!(
            "EV_BENCH {}",
            json!({"workload": "scale.create_step", "case": name, "ns_p50": nanos(p50),
                "ns_p99": nanos(p99)})
        );
    };
    step("discovery", &mut || {
        std::hint::black_box(
            ev_store::instructions::discover(Path::new(cwd), &root, &home).unwrap(),
        );
        std::hint::black_box(ev_tools::skills::discover(
            Path::new(cwd),
            &root,
            &home,
            false,
        ));
    });
    step("git config subprocess", &mut || {
        std::hint::black_box(
            std::process::Command::new("git")
                .args(["-C", cwd, "config", "--get", "remote.origin.url"])
                .output()
                .unwrap(),
        );
    });
    let origins = crate::origins::Origins::default();
    step("git origin, cached", &mut || {
        std::hint::black_box(origins.origin(cwd));
    });
    let mut created = 0;
    step("new file + dir sync_all", &mut || {
        created += 1;
        fs::File::create(root.join(format!("new-{created}"))).unwrap();
        fs::File::open(&root).unwrap().sync_all().unwrap();
    });
    let file = fs::File::create(root.join("record")).unwrap();
    step("record write+sync_all", &mut || {
        std::io::Write::write_all(&mut &file, b"{\"seq\":1}\n").unwrap();
        file.sync_all().unwrap();
    });
    drop(file);
    fs::remove_dir_all(root).unwrap();
}

/// Write `sessions` journals of one generated session, differing only
/// in their ids, and load them all into one Manager.
fn loaded(mix: Mix, events: usize, sessions: u64) {
    let root = perf::scratch("scale-loaded");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let mut records = perf::journal(&perf::id(0), root.to_str().unwrap(), events, mix);
    let count = records.len();
    let tail = perf::encode(&records[1..]);
    let mut ids = Vec::new();
    let mut each = 0;
    for n in 1..=sessions {
        let id = perf::id(n);
        records[0]["session"]["id"] = json!(id);
        let mut bytes = perf::encode(&records[..1]);
        bytes.extend_from_slice(&perf::retarget(&tail, &perf::id(0), &id));
        each = bytes.len() as u64;
        perf::write(&directory, &id, &bytes);
        ids.push(id);
    }
    drop(records);
    // durable before the load, as after a restart: otherwise the load's
    // own sync flushes whatever the fixture writes left dirty.
    for id in &ids {
        fs::File::open(directory.join(format!("{id}.jsonl")))
            .unwrap()
            .sync_all()
            .unwrap();
    }
    let manager = Manager::open(config(&root)).unwrap();
    let before = snapshot();
    let started = Instant::now();
    let mut times = Vec::new();
    let mut failure = None;
    for id in &ids {
        let begun = Instant::now();
        match manager.get(id) {
            Ok(session) => drop(session),
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
        times.push(begun.elapsed());
    }
    let total = started.elapsed();
    let after = snapshot();
    report_loaded(
        &format!("{mix:?} {count} records get"),
        &times,
        each,
        total,
        before,
        after,
    );
    if let Some(error) = failure {
        println!("   load {} failed: {error}", times.len() + 1);
    }
    unload_all(&format!("{mix:?} {count} records get"), &manager, before);
    manager.shutdown().unwrap();
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

/// Create `sessions` new sessions: discovery, `git config`, the journal
/// and its first record, all under the operation lock.
fn created(sessions: u64) {
    let root = perf::scratch("scale-created");
    let manager = Manager::open(config(&root)).unwrap();
    let cwd = root.to_str().unwrap();
    let before = snapshot();
    let started = Instant::now();
    let mut times = Vec::new();
    for n in 1..=sessions {
        let begun = Instant::now();
        drop(
            manager
                .create(&perf::id(n), cwd, Vec::new(), settings("parent"), None)
                .unwrap(),
        );
        times.push(begun.elapsed());
    }
    let total = started.elapsed();
    let after = snapshot();
    let each = fs::metadata(manager.path(&perf::id(1))).unwrap().len();
    report_loaded("new session create", &times, each, total, before, after);
    unload_all("new session create", &manager, before);
    manager.shutdown().unwrap();
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

/// Unload every idle session of `manager` and report what the loaded
/// sessions still hold beyond `before`.
fn unload_all(case: &str, manager: &Manager, before: Snapshot) {
    let loaded = lock(&manager.sessions).len();
    let started = Instant::now();
    let unloaded = manager.unload_idle(Duration::ZERO).len();
    let took = started.elapsed();
    let after = snapshot();
    let heap = after.live - before.live;
    let fds = after.usage.fds.saturating_sub(before.usage.fds);
    println!(
        "   unload_idle: {unloaded} of {loaded} in {}; heap left {}, fds left {fds}",
        ms(took),
        signed_size(heap),
    );
    println!(
        "EV_BENCH {}",
        json!({"workload": "scale.unload", "case": case, "loaded": loaded,
            "unloaded": unloaded, "ns_total": nanos(took), "heap_left": heap,
            "fds_left": fds})
    );
}

fn report_loaded(
    case: &str,
    times: &[Duration],
    journal: u64,
    total: Duration,
    before: Snapshot,
    after: Snapshot,
) {
    let n = times.len();
    let mut sorted = times.to_vec();
    sorted.sort_unstable();
    let (p50, p99) = (rank(&sorted, 50), rank(&sorted, 99));
    let rss = per(after.usage.rss as i64 - before.usage.rss as i64, n);
    let heap = per(after.live - before.live, n);
    let fds = (after.usage.fds as f64 - before.usage.fds as f64) / n.max(1) as f64;
    let threads = (after.usage.threads as f64 - before.usage.threads as f64) / n.max(1) as f64;
    let ratio = heap as f64 / journal.max(1) as f64;
    println!(
        "{case:<28} {n:>5} {:>8} {:>9} {:>9} {:>8} {:>9} {:>9} {ratio:>7.2} {fds:>8.2} {threads:>8.2} {:>8} {:>6}",
        perf::size(journal),
        ms(p50),
        ms(p99),
        ms(total),
        signed_size(rss),
        signed_size(heap),
        perf::size(after.usage.rss),
        after.usage.fds,
    );
    println!(
        "EV_BENCH {}",
        json!({"workload": "scale.loaded", "case": case, "sessions": n,
            "journal_bytes": journal, "ns_p50": nanos(p50), "ns_p99": nanos(p99),
            "ns_total": nanos(total), "rss_per_session": rss, "heap_per_session": heap,
            "heap_per_journal_byte": ratio, "fds_per_session": fds,
            "threads_per_session": threads, "rss": after.usage.rss, "heap": after.live,
            "fds": after.usage.fds, "threads": after.usage.threads,
            "fd_limit": process::fd_limit()})
    );
}

/// Latencies a viewer saw: while the turns ran, and once they ended.
struct Viewers {
    case: String,
    list: Vec<Duration>,
    list_idle: Vec<Duration>,
    stream: Vec<Duration>,
    stream_idle: Vec<Duration>,
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_scale_children() {
    process::raise_fd_limit();
    println!(
        "\n== concurrent turns: S parents at once, each starting M children with `subagent` \
         (scripted provider, {} per model call; a child reads a file twice and answers; \
         fd soft limit {}).\n   \
         loaded, heap/sess: sessions loaded and live heap per loaded session once turns ended;\n   \
         thr, RSS, heap: process peaks; the allocator keeps freed pages, so RSS includes \
         earlier cases",
        ms(LATENCY),
        process::fd_limit()
    );
    perf::scratch_note();
    println!(
        "{:<12} {:>5} {:>6} {:>9} {:>5} {:>8} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>6} {:>6} {:>6} {:>9} {:>9} {:>6} {:>8} {:>8}",
        "case",
        "sess",
        "loaded",
        "heap/sess",
        "turns",
        "wall",
        "parent50",
        "parent99",
        "child50",
        "child99",
        "launch50",
        "launch99",
        "syncs",
        "s/turn",
        "ops",
        "ops wait",
        "ops max",
        "thr",
        "RSS",
        "heap"
    );
    let mut viewers = Vec::new();
    // 25 x 20 rather than 50 x 20: child launches serialize, and 1000 of
    // them take over a minute.
    for (parents, children) in [(10, 0), (10, 5), (10, 20), (50, 0), (50, 5), (25, 20)] {
        viewers.push(turns(parents, children));
    }
    println!(
        "\n== viewers under that load: Manager::list and stream open \
         (Manager::get + Session::subscribe from seq 0), back to back on two threads"
    );
    println!(
        "{:<12} {:>6} {:>9} {:>9} {:>9} {:>9} {:>9} {:>6} {:>9} {:>9} {:>9} {:>9} {:>9}",
        "case",
        "lists",
        "list50",
        "list99",
        "list max",
        "idle50",
        "idle99",
        "opens",
        "open50",
        "open99",
        "open max",
        "idle50",
        "idle99"
    );
    for viewer in viewers {
        report_viewers(&viewer);
    }
}

fn finished(session: &Session, children: usize) -> bool {
    let owner = lock(&session.inner);
    owner.state.turn.is_none()
        && owner.cancel.is_none()
        && owner.state.queue().is_empty()
        && owner.state.view.delegations().len() == children
        && owner.state.view.delegations().iter().all(|d| d.delivered)
        && owner
            .journal
            .mentioning("\"turn.end\"")
            .any(|r| text(&r, "type") == "turn.end")
}

fn time(record: &Value) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(text(record, "time")).expect("record time")
}
fn between(
    start: chrono::DateTime<chrono::FixedOffset>,
    end: chrono::DateTime<chrono::FixedOffset>,
) -> Duration {
    (end - start).to_std().unwrap_or_default()
}

/// Turn durations and failed turns in one journal.
fn turn_times(records: &[Value], into: &mut Vec<Duration>) -> usize {
    let mut started = HashMap::new();
    let mut failed = 0;
    for record in records {
        match text(record, "type") {
            "turn.start" => {
                started.insert(text(&record["turn_start"], "id").to_owned(), time(record));
            }
            "turn.end" => {
                if let Some(start) = started.remove(text(&record["turn_end"], "id")) {
                    into.push(between(start, time(record)));
                }
                failed += usize::from(text(&record["turn_end"], "status") != "done");
            }
            _ => {}
        }
    }
    failed
}

#[expect(
    clippy::too_many_lines,
    reason = "one case owns its workload, samplers, viewers, and report"
)]
fn turns(parents: u64, children: usize) -> Viewers {
    let case = format!("S={parents} M={children}");
    let root = perf::scratch("scale-turns");
    let readme = "The fixture project for the scale benchmark.\n".repeat(90);
    fs::write(root.join("README.md"), readme).unwrap();
    let mut config = config(&root);
    config.runtime = Some(Arc::new(Scripted { children }));
    let manager = Manager::open(config).unwrap();
    let cwd = root.to_str().unwrap();
    let empty = snapshot();
    let sessions: Vec<_> = (1..=parents)
        .map(|n| {
            manager
                .create(&perf::id(n), cwd, Vec::new(), settings("parent"), None)
                .unwrap()
        })
        .collect();
    let ids: Vec<String> = sessions
        .iter()
        .flat_map(|session| {
            let parent = text(&session.info(), "id").to_owned();
            let children = (0..children)
                .map(move |n| ev_protocol::child_id(&parent, &format!("call_{n}")))
                .collect::<Vec<_>>();
            std::iter::once(text(&session.info(), "id").to_owned()).chain(children)
        })
        .collect();
    let base = snapshot();
    let done = Arc::new(AtomicBool::new(false));
    let sampler = thread::spawn({
        let (done, manager) = (done.clone(), manager.clone());
        move || {
            let (mut rss, mut threads) = (0, 0);
            // loaded sessions about every 100 ms.
            let mut loaded = Vec::new();
            let mut sampled = None::<Instant>;
            while !done.load(Ordering::Acquire) {
                let (now_rss, now_threads) = process::memory();
                rss = rss.max(now_rss);
                threads = threads.max(now_threads);
                if sampled.is_none_or(|at| at.elapsed() >= Duration::from_millis(100)) {
                    sampled = Some(Instant::now());
                    loaded.push(lock(&manager.sessions).len());
                }
                thread::sleep(Duration::from_millis(5));
            }
            (rss, threads, loaded)
        }
    });
    let lister = thread::spawn({
        let (done, manager) = (done.clone(), manager.clone());
        move || {
            let mut times = Vec::new();
            while !done.load(Ordering::Acquire) {
                let begun = Instant::now();
                std::hint::black_box(manager.list().unwrap());
                times.push(begun.elapsed());
                thread::sleep(Duration::from_millis(1));
            }
            times
        }
    });
    let open = |manager: &Manager, id: &str| {
        let begun = Instant::now();
        let session = manager.get(id).unwrap();
        let subscription = session.subscribe(0).unwrap();
        let elapsed = begun.elapsed();
        drop(subscription);
        elapsed
    };
    let streamer = thread::spawn({
        let (done, manager, ids) = (done.clone(), manager.clone(), ids.clone());
        move || {
            let mut times = Vec::new();
            let mut next = 0;
            while !done.load(Ordering::Acquire) {
                let id = &ids[next % ids.len()];
                next += 1;
                // children open once their parents start them.
                if lock(&manager.sessions).contains_key(id) {
                    times.push(open(&manager, id));
                    thread::sleep(Duration::from_millis(1));
                }
            }
            times
        }
    });
    alloc::reset_peak();
    counters::reset_max();
    let counts = counters::counts();
    let wall_start = chrono::Utc::now();
    let started = Instant::now();
    for (n, session) in sessions.iter().enumerate() {
        session
            .submit(
                "perf",
                Input {
                    id: perf::id(1_000_000 + n as u64),
                    text: "Delegate the readme checks, then summarize.".into(),
                    mode: "queue".into(),
                    ..Input::default()
                },
            )
            .unwrap();
    }
    while !sessions.iter().all(|s| finished(s, children)) {
        if started.elapsed() > DEADLINE {
            let stuck: Vec<_> = sessions
                .iter()
                .filter(|s| !finished(s, children))
                .map(|s| {
                    let owner = lock(&s.inner);
                    let statuses: Vec<_> = owner
                        .state
                        .view
                        .delegations()
                        .iter()
                        .map(|d| (d.status.clone(), d.delivered, d.text.clone()))
                        .collect();
                    format!("turn {:?} delegations {statuses:?}", owner.state.turn)
                })
                .collect();
            panic!("{case} did not finish in {DEADLINE:?}: {stuck:?}");
        }
        thread::sleep(Duration::from_millis(5));
    }
    let polled = started.elapsed();
    let unfinished: Vec<_> = sessions
        .iter()
        .flat_map(|s| lock(&s.inner).state.view.delegations().to_vec())
        .filter(|d| d.status != "done")
        .map(|d| format!("{} {}: {}", d.child, d.status, d.text))
        .collect();
    assert!(
        unfinished.is_empty(),
        "{case}: children failed: {unfinished:#?}"
    );
    let spent = counters::since(counts);
    let peak_heap = alloc::peak();
    done.store(true, Ordering::Release);
    let (peak_rss, peak_threads, loaded_series) = sampler.join().unwrap();
    let list = lister.join().unwrap();
    let stream = streamer.join().unwrap();
    // what the sessions keep once their turns ended, all still loaded.
    let loaded = lock(&manager.sessions).len();
    let retained = alloc::live() - empty.live;

    let mut parent_turns = Vec::new();
    let mut child_turns = Vec::new();
    let mut launches = Vec::new();
    let mut failed = 0;
    let mut ended = wall_start.fixed_offset();
    let mut records = 0;
    for session in &sessions {
        let journal = session.events();
        failed += turn_times(&journal, &mut parent_turns);
        let mut intents = HashMap::new();
        let mut updated = std::collections::HashSet::new();
        for record in &journal {
            let delegation = &record["delegation"];
            let child = text(delegation, "child");
            match text(delegation, "action") {
                "start" => {
                    intents.insert(child.to_owned(), time(record));
                }
                // the first update: running, or its outcome when the child
                // finished before the parent first looked.
                "update" if updated.insert(child.to_owned()) => {
                    if let Some(start) = intents.get(child) {
                        launches.push(between(*start, time(record)));
                    }
                }
                _ => {}
            }
        }
        // the parent's first record predates the measured run.
        records += journal.len() - 1;
        ended = ended.max(time(journal.last().unwrap()));
        for child in intents.keys() {
            let child = manager.get(child).unwrap().events();
            failed += turn_times(&child, &mut child_turns);
            records += child.len();
            ended = ended.max(time(child.last().unwrap()));
        }
    }
    assert_eq!(failed, 0, "{case}: turns failed");
    assert_eq!(
        launches.len(),
        usize::try_from(parents).unwrap() * children,
        "{case}: launches"
    );
    let wall = between(wall_start.fixed_offset(), ended);

    let idle = |run: &dyn Fn() -> Duration, count: usize| {
        let mut times: Vec<_> = (0..count).map(|_| run()).collect();
        times.sort_unstable();
        times
    };
    let list_idle = idle(
        &|| {
            let begun = Instant::now();
            std::hint::black_box(manager.list().unwrap());
            begun.elapsed()
        },
        10,
    );
    let next = std::sync::atomic::AtomicUsize::new(0);
    let stream_idle = idle(
        &|| {
            open(
                &manager,
                &ids[next.fetch_add(1, Ordering::Relaxed) % ids.len()],
            )
        },
        100,
    );

    // once nothing holds them, every session is idle; a finished turn's
    // worker may still hold its session for a moment.
    drop(sessions);
    let mut unloaded = manager.unload_idle(Duration::ZERO).len();
    let settle = Instant::now();
    while !lock(&manager.sessions).is_empty() && settle.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(5));
        unloaded += manager.unload_idle(Duration::ZERO).len();
    }
    let left = lock(&manager.sessions).len();
    let left_heap = alloc::live() - empty.live;

    let turns = parent_turns.len() + child_turns.len();
    for times in [&mut parent_turns, &mut child_turns, &mut launches] {
        times.sort_unstable();
    }
    let syncs = spent.record_syncs + spent.other_syncs;
    let per_turn = syncs as f64 / turns.max(1) as f64;
    println!(
        "{case:<12} {:>5} {loaded:>6} {:>9} {turns:>5} {:>8} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {syncs:>6} {per_turn:>6.1} {:>6} {:>9} {:>9} {peak_threads:>6} {:>8} {:>8}",
        ids.len(),
        signed_size(per(retained, loaded)),
        ms(wall),
        ms(rank(&parent_turns, 50)),
        ms(rank(&parent_turns, 99)),
        ms(rank(&child_turns, 50)),
        ms(rank(&child_turns, 99)),
        ms(rank(&launches, 50)),
        ms(rank(&launches, 99)),
        spent.operations,
        ms(Duration::from_nanos(spent.operation_wait_ns)),
        ms(Duration::from_nanos(spent.operation_wait_max_ns)),
        perf::size(peak_rss),
        signed_size(peak_heap),
    );
    println!(
        "EV_BENCH {}",
        json!({"workload": "scale.turns", "case": case, "parents": parents,
            "children_each": children, "sessions": ids.len(), "turns": turns,
            "loaded": loaded, "loaded_series_100ms": loaded_series,
            "heap_retained": retained, "heap_retained_per_session": per(retained, loaded),
            "unloaded": unloaded, "loaded_after_unload": left,
            "heap_after_unload": left_heap,
            "records": records, "model_latency_ns": nanos(LATENCY),
            "ns_wall": nanos(wall), "ns_wall_polled": nanos(polled),
            "ns_parent_turn_p50": nanos(rank(&parent_turns, 50)),
            "ns_parent_turn_p99": nanos(rank(&parent_turns, 99)),
            "ns_child_turn_p50": nanos(rank(&child_turns, 50)),
            "ns_child_turn_p99": nanos(rank(&child_turns, 99)),
            "ns_launch_p50": nanos(rank(&launches, 50)),
            "ns_launch_p99": nanos(rank(&launches, 99)),
            "record_syncs": spent.record_syncs, "other_syncs": spent.other_syncs,
            "syncs_per_turn": per_turn, "operations": spent.operations,
            "ns_operation_wait": spent.operation_wait_ns,
            "ns_operation_wait_max": spent.operation_wait_max_ns,
            "threads_before": base.usage.threads, "threads_max": peak_threads,
            "rss_before": base.usage.rss, "rss_peak": peak_rss,
            "heap_before": base.live, "heap_peak": peak_heap})
    );
    println!(
        "{:<12} unload_idle: {unloaded} unloaded, {left} left loaded, heap left {}",
        "",
        signed_size(left_heap)
    );
    manager.shutdown().unwrap();
    drop(manager);
    fs::remove_dir_all(root).unwrap();
    let mut list = list;
    let mut stream = stream;
    list.sort_unstable();
    stream.sort_unstable();
    Viewers {
        case,
        list,
        list_idle,
        stream,
        stream_idle,
    }
}

fn report_viewers(viewers: &Viewers) {
    let max = |times: &[Duration]| times.last().copied().unwrap_or_default();
    let (list, idle_list) = (&viewers.list, &viewers.list_idle);
    let (stream, idle_stream) = (&viewers.stream, &viewers.stream_idle);
    println!(
        "{:<12} {:>6} {:>9} {:>9} {:>9} {:>9} {:>9} {:>6} {:>9} {:>9} {:>9} {:>9} {:>9}",
        viewers.case,
        list.len(),
        ms(rank(list, 50)),
        ms(rank(list, 99)),
        ms(max(list)),
        ms(rank(idle_list, 50)),
        ms(rank(idle_list, 99)),
        stream.len(),
        ms(rank(stream, 50)),
        ms(rank(stream, 99)),
        ms(max(stream)),
        ms(rank(idle_stream, 50)),
        ms(rank(idle_stream, 99)),
    );
    println!(
        "EV_BENCH {}",
        json!({"workload": "scale.viewers", "case": viewers.case,
            "lists": list.len(), "ns_list_p50": nanos(rank(list, 50)),
            "ns_list_p99": nanos(rank(list, 99)), "ns_list_max": nanos(max(list)),
            "ns_list_idle_p50": nanos(rank(idle_list, 50)),
            "ns_list_idle_p99": nanos(rank(idle_list, 99)),
            "opens": stream.len(), "ns_open_p50": nanos(rank(stream, 50)),
            "ns_open_p99": nanos(rank(stream, 99)), "ns_open_max": nanos(max(stream)),
            "ns_open_idle_p50": nanos(rank(idle_stream, 50)),
            "ns_open_idle_p99": nanos(rank(idle_stream, 99))})
    );
}
