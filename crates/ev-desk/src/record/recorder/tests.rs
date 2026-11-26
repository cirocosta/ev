use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::*;

const LONG: Duration = Duration::from_secs(30);

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn flush_writes_private_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub/view-seen.json");
    let recorder = Recorder::with_delay(LONG).unwrap();
    recorder.put(&path, b"{\"a\":1}".to_vec()).unwrap();
    assert!(!path.exists(), "the write is debounced");
    recorder.flush().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"{\"a\":1}");
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
}

#[test]
fn a_file_is_written_after_the_delay_without_a_flush() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.json");
    let recorder = Recorder::with_delay(Duration::from_millis(100)).unwrap();
    recorder.put(&path, b"1".to_vec()).unwrap();
    assert!(!path.exists());
    wait_for("the debounced write", || path.exists());
    assert_eq!(fs::read(&path).unwrap(), b"1");
}

#[test]
fn the_newest_value_per_file_wins() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.json");
    // the delay is longer than the test: no write can happen but the one
    // the flush asks for, so nothing depends on how fast the puts run
    let recorder = Recorder::with_delay(LONG).unwrap();
    for value in 1..=50 {
        recorder.put(&path, value.to_string().into_bytes()).unwrap();
        assert!(!path.exists(), "value {value} was written on its own");
    }
    recorder.flush().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"50");
}

#[test]
fn a_stream_of_changes_cannot_starve_the_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.json");
    let recorder = Recorder::with_delay(Duration::from_millis(200)).unwrap();
    let start = Instant::now();
    let mut n = 0_u32;
    while !path.exists() {
        assert!(start.elapsed() < Duration::from_secs(5), "starved");
        n += 1;
        recorder.put(&path, n.to_string().into_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    // the deadline did not move with each change.
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn dropping_the_recorder_flushes() {
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<_> = (0..5)
        .map(|n| dir.path().join(format!("{n}.json")))
        .collect();
    let recorder = Recorder::with_delay(LONG).unwrap();
    for (n, path) in paths.iter().enumerate() {
        recorder
            .put(path, vec![b'0' + u8::try_from(n).unwrap()])
            .unwrap();
    }
    drop(recorder);
    for (n, path) in paths.iter().enumerate() {
        assert_eq!(fs::read(path).unwrap(), [b'0' + u8::try_from(n).unwrap()]);
    }
}

#[test]
fn remove_replaces_a_pending_write_and_deletes_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().join("kept.json");
    let gone = dir.path().join("gone.json");
    fs::write(&gone, "old").unwrap();
    let recorder = Recorder::with_delay(LONG).unwrap();
    recorder.put(&kept, b"x".to_vec()).unwrap();
    recorder.remove(&kept).unwrap();
    recorder.remove(&gone).unwrap();
    recorder.remove(&dir.path().join("never.json")).unwrap();
    recorder.flush().unwrap();
    assert!(!kept.exists() && !gone.exists());
    // and the other way round: a write after a remove writes.
    recorder.remove(&kept).unwrap();
    recorder.put(&kept, b"y".to_vec()).unwrap();
    recorder.flush().unwrap();
    assert_eq!(fs::read(&kept).unwrap(), b"y");
}

#[test]
fn the_queue_is_bounded_by_distinct_files() {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Recorder::with_limits(LONG, 8).unwrap();
    for n in 0..8 {
        recorder
            .put(&dir.path().join(format!("{n}.json")), vec![])
            .unwrap();
    }
    let extra = dir.path().join("extra.json");
    assert_eq!(recorder.put(&extra, vec![]), Err(Busy));
    // a file already waiting can still change.
    recorder
        .put(&dir.path().join("0.json"), b"new".to_vec())
        .unwrap();
    recorder.flush().unwrap();
    assert_eq!(fs::read(dir.path().join("0.json")).unwrap(), b"new");
    assert!(!extra.exists());
    // the queue has room again.
    recorder.put(&extra, b"ok".to_vec()).unwrap();
    recorder.flush().unwrap();
    assert!(extra.exists());
}

#[test]
fn a_failed_write_is_reported_by_flush_and_does_not_stop_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, "not a directory").unwrap();
    let bad = file.join("r.json");
    let good = dir.path().join("good.json");
    let recorder = Recorder::with_delay(LONG).unwrap();
    recorder.put(&bad, b"x".to_vec()).unwrap();
    recorder.put(&good, b"y".to_vec()).unwrap();
    let error = recorder.flush().unwrap_err();
    assert!(!error.timed_out);
    assert_eq!(error.failures.len(), 1);
    assert_eq!(error.failures[0].path, bad);
    assert!(error.to_string().contains("r.json"));
    assert_eq!(fs::read(&good).unwrap(), b"y");
    // reported once.
    recorder.flush().unwrap();
}

#[test]
fn a_flush_bounds_the_report_and_counts_omitted_failures() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("not-a-directory");
    fs::write(&parent, b"file").unwrap();
    let recorder = Recorder::with_limits(LONG, MAX_FILES + 2).unwrap();
    for i in 0..MAX_FILES + 2 {
        recorder.put(&parent.join(i.to_string()), vec![]).unwrap();
    }
    let error = recorder.flush().unwrap_err();
    assert_eq!(error.failures.len(), MAX_FILES);
    assert!(error.to_string().contains("2 more"));
    recorder.flush().unwrap();
}

#[test]
fn flush_with_nothing_pending_returns_at_once() {
    let recorder = Recorder::with_delay(LONG).unwrap();
    let start = Instant::now();
    recorder.flush().unwrap();
    recorder.flush().unwrap();
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn writers_on_many_threads_end_with_their_last_values() {
    let dir = tempfile::tempdir().unwrap();
    let recorder = Arc::new(Recorder::with_delay(Duration::from_millis(5)).unwrap());
    let threads: Vec<_> = (0..4)
        .map(|t| {
            let recorder = Arc::clone(&recorder);
            let path = dir.path().join(format!("{t}.json"));
            std::thread::spawn(move || {
                for n in 0..200 {
                    recorder.put_json(&path, &vec![t, n]).unwrap();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    recorder.flush().unwrap();
    for t in 0..4 {
        let bytes = fs::read(dir.path().join(format!("{t}.json"))).unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<i32>>(&bytes).unwrap(),
            [t, 199]
        );
    }
}

#[test]
fn the_default_delay_is_the_products_750_ms() {
    assert_eq!(DELAY, Duration::from_millis(750));
}
