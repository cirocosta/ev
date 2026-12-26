//! Paging a session's journal as it is stored.
use super::*;

fn lines(bytes: &[u8]) -> usize {
    memchr::memchr_iter(b'\n', bytes).count()
}

/// An unloaded session whose journal is filled up to `size` with lines of
/// `line` bytes; its journal, id, and incarnation.
fn unloaded(size: usize, line: usize) -> (PathBuf, Manager, String, String) {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = session.id();
    let incarnation = text(&session.info(), "incarnation").to_owned();
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let path = manager.path(&id);
    let mut journal = fs::read(&path).unwrap();
    let mut seq = lines(&journal);
    while journal.len() < size {
        seq += 1;
        let record = json!({"seq":seq,"time":"2026-01-01T00:00:00Z","type":"status",
            "status":{"text":"x".repeat(line)}});
        journal.extend_from_slice(&crate::journal::encode(&record).unwrap());
    }
    fs::write(&path, journal).unwrap();
    (root, manager, id, incarnation)
}

/// Every page of the journal, joined, and how many there were.
fn pages(manager: &Manager, id: &str, incarnation: &str) -> (Vec<u8>, usize) {
    let (mut joined, mut count, mut after) = (Vec::new(), 0, 0);
    loop {
        let page = manager.read_records(id, incarnation, after).unwrap();
        if page.is_empty() {
            return (joined, count);
        }
        after += lines(&page) as u64;
        joined.extend_from_slice(&page);
        count += 1;
    }
}

#[test]
fn concurrent_passive_reads_share_the_cold_fold() {
    let (root, manager, id, _) = unloaded(8 << 20, 64 << 10);
    let lined_up = std::sync::Barrier::new(4);
    let before = manager.passive.folds();
    let folds = thread::scope(|scope| {
        let readers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    lined_up.wait();
                    manager.folded(&id).unwrap()
                })
            })
            .collect();
        readers
            .into_iter()
            .map(|r| r.join().unwrap())
            .collect::<Vec<_>>()
    });
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(manager.passive.folds(), before + 1);
    assert!(folds.iter().all(|fold| Arc::ptr_eq(fold, &folds[0])));
}

#[test]
fn paging_an_unloaded_journal_folds_each_version_once() {
    let (root, manager, id, incarnation) = unloaded(20 << 20, 1 << 20);
    let path = manager.path(&id);
    let folds = manager.passive.folds();
    let (joined, count) = pages(&manager, &id, &incarnation);
    let stored = fs::read(&path).unwrap();
    assert!(joined.eq(&stored), "the pages joined are the file");
    assert_eq!(count, 3);
    assert_eq!(manager.passive.folds(), folds + 1);

    // what is kept answers no other incarnation.
    let error = manager.read_records(&id, "another", 0).unwrap_err();
    assert_eq!(error.reason, Some("session_incarnation_mismatch"));

    // nor does it hide a record written since, or the session's end.
    let mut seq = lines(&stored) as u64;
    let mut append = |kind: &str, payload: Value| {
        use std::io::Write;

        seq += 1;
        let record = json!({"seq":seq,"time":"2026-01-01T00:00:00Z","type":kind,
            kind:payload});
        let line = crate::journal::encode(&record).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&line)
            .unwrap();
        (seq - 1, line)
    };
    let (after, line) = append("status", json!({"text":"later"}));
    assert_eq!(
        manager.read_records(&id, &incarnation, after).unwrap(),
        line
    );
    assert_eq!(manager.passive.folds(), folds + 2);
    append("close", json!({}));
    append("delete", json!({}));
    let error = manager.read_records(&id, &incarnation, 0).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    fs::remove_file(&path).unwrap();
    let error = manager.read_records(&id, &incarnation, 0).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(manager.loaded_infos(), [] as [Value; 0]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dormant_transcript_preserves_whitespace_but_rejects_an_incomplete_tail() {
    let (root, manager, id, incarnation) = unloaded(2048, 200);
    let path = manager.path(&id);
    let stored = fs::read(&path).unwrap();
    let mut spaced = Vec::new();
    for line in stored.split_inclusive(|&byte| byte == b'\n') {
        spaced.extend_from_slice(b"  ");
        spaced.extend_from_slice(&line[..line.len() - 1]);
        spaced.extend_from_slice(b" \t\r\n");
    }
    fs::write(&path, &spaced).unwrap();
    assert_eq!(manager.read_transcript(&id, &incarnation).unwrap(), spaced);
    spaced.pop();
    fs::write(&path, &spaced).unwrap();
    let error = manager.read_transcript(&id, &incarnation).unwrap_err();
    assert_eq!(error.message, "session transcript is incomplete");
    assert!(manager.loaded(&id).is_none());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[cfg(feature = "perf")]
#[test]
#[ignore = "manual scoped performance comparison"]
fn dormant_transcript_benchmark() {
    use crate::perf::{Timer, repeat, report};

    let (root, manager, id, incarnation) = unloaded(2400 << 10, 2048);
    let stored = fs::read(manager.path(&id)).unwrap();
    let samples = repeat(2, 20, Duration::from_secs(2), || {
        let timer = Timer::start();
        let read = manager.read_transcript(&id, &incarnation).unwrap();
        let sample = timer.stop();
        assert!(read == stored, "a dormant transcript is the original file");
        sample
    });
    report(
        "transcript.read",
        "dormant",
        1,
        stored.len() as u64,
        &samples,
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Reproduce with `cargo test -p ev-session --release records_benchmark -- --ignored --nocapture`.
#[test]
#[ignore = "bounded journal paging performance experiment"]
fn records_benchmark() {
    for line in [200, 2000] {
        // a journal stops at 64 MiB.
        let (root, manager, id, incarnation) = unloaded(60 << 20, line);
        let read = |case: &str| {
            let start = Instant::now();
            let (joined, count) = pages(&manager, &id, &incarnation);
            eprintln!(
                "records-bench {case} line={line} bytes={} pages={count} all_ms={}",
                joined.len(),
                start.elapsed().as_millis()
            );
        };
        for _ in 0..3 {
            // each round reads another version of the file.
            let file = fs::OpenOptions::new().append(true).open(manager.path(&id));
            file.unwrap()
                .set_modified(std::time::SystemTime::now())
                .unwrap();
            read("unloaded");
        }
        let session = manager.get(&id).unwrap();
        let stop = AtomicBool::new(false);
        thread::scope(|scope| {
            // how long another user of the session waits for its lock.
            let waits = scope.spawn(|| {
                let mut waits = Vec::new();
                while !stop.load(Ordering::Acquire) {
                    let start = Instant::now();
                    drop(lock(&session.inner));
                    waits.push(start.elapsed().as_micros());
                    thread::sleep(Duration::from_micros(50));
                }
                waits.sort_unstable();
                waits
            });
            for _ in 0..5 {
                read("loaded");
            }
            stop.store(true, Ordering::Release);
            let waits = waits.join().unwrap();
            eprintln!(
                "records-bench lock line={line} worst_us={:?}",
                &waits[waits.len().saturating_sub(5)..]
            );
        });
        drop(session);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
