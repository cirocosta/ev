use super::*;
use std::{
    io,
    sync::{Arc, Mutex},
};
#[derive(Default)]
struct FaultFile {
    bytes: Arc<Mutex<Vec<u8>>>,
    fail_sync: bool,
    fail_write_after: Option<usize>,
    interrupt_next_write: bool,
    short_next_write: Option<usize>,
    /// Each write and sync asked of the storage, in order.
    calls: Arc<Mutex<Vec<&'static str>>>,
}
impl Write for FaultFile {
    fn write_vectored(&mut self, slices: &[io::IoSlice<'_>]) -> io::Result<usize> {
        // one call, as a file's writev is.
        self.write(
            &slices
                .iter()
                .flat_map(|slice| slice.iter().copied())
                .collect::<Vec<u8>>(),
        )
    }
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.calls.lock().unwrap().push("write");
        if std::mem::take(&mut self.interrupt_next_write) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let bytes = match self.short_next_write.take() {
            Some(limit) => &bytes[..limit.min(bytes.len())],
            None => bytes,
        };
        let length = match self.fail_write_after {
            Some(0) => {
                self.fail_write_after = None;
                return Err(io::Error::other("injected write failure"));
            }
            Some(remaining) => {
                let length = remaining.min(bytes.len());
                self.fail_write_after = Some(remaining - length);
                length
            }
            None => bytes.len(),
        };
        self.bytes
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..length]);
        Ok(length)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Storage for FaultFile {
    fn truncate(&mut self, size: u64) -> io::Result<()> {
        self.bytes
            .lock()
            .unwrap()
            .truncate(usize::try_from(size).expect("bounded fixture size"));
        Ok(())
    }
    fn sync(&mut self) -> io::Result<Duration> {
        self.calls.lock().unwrap().push("sync");
        if self.fail_sync {
            self.fail_sync = false;
            Err(io::Error::other("injected sync failure"))
        } else {
            Ok(Duration::ZERO)
        }
    }
}
fn memory_journal(size: u64, storage: FaultFile) -> Journal {
    Journal::from_parts(Box::new(storage), size, Vec::new(), Vec::new())
}
#[test]
fn finalization_can_spend_only_the_reserved_headroom() {
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let event = Arc::new(serde_json::json!({"seq":1,"type":"close"}));
    let record_size = u64::try_from(serde_json::to_vec(&*event).unwrap().len()).unwrap() + 1;
    let mut journal = memory_journal(
        MAX_LOG_BYTES - record_size,
        FaultFile {
            bytes: bytes.clone(),
            ..FaultFile::default()
        },
    );
    let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
    journal.append_encoded(encoded).unwrap();
    assert_eq!(journal.size, MAX_LOG_BYTES);
    let written = bytes.lock().unwrap().len();
    assert!(journal.encode_checked(&event, AppendClass::Normal).is_err());
    assert!(journal.append(&event, AppendClass::Normal).is_err());
    assert_eq!(bytes.lock().unwrap().len(), written);
    assert!(!journal.pending());
    let encoded = journal
        .encode_checked(&event, AppendClass::Finalization)
        .unwrap();
    journal.append_encoded(encoded).unwrap();
    assert_eq!(journal.size, MAX_LOG_BYTES + record_size);

    journal.size = MAX_LOG_BYTES + ENDING_HEADROOM - record_size;
    let encoded = journal
        .encode_checked(&event, AppendClass::Finalization)
        .unwrap();
    journal.append_encoded(encoded).unwrap();
    assert_eq!(journal.size, MAX_LOG_BYTES + ENDING_HEADROOM);
    let written = bytes.lock().unwrap().len();
    for class in [AppendClass::Normal, AppendClass::Finalization] {
        assert!(journal.encode_checked(&event, class).is_err());
        assert!(journal.append(&event, class).is_err());
    }
    assert_eq!(journal.size, MAX_LOG_BYTES + ENDING_HEADROOM);
    assert_eq!(bytes.lock().unwrap().len(), written);
    assert_eq!(journal.len(), 3);
    assert!(!journal.pending());
}
#[test]
fn held_encoded_record_rechecks_current_capacity_without_writing() {
    let storage = FaultFile::default();
    let bytes = storage.bytes.clone();
    let event = Arc::new(serde_json::json!({"seq":1,"type":"close"}));
    let record_size = u64::try_from(encode(&event).unwrap().len()).unwrap();
    let mut journal = memory_journal(MAX_LOG_BYTES - record_size, storage);
    let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
    journal.append(&event, AppendClass::Normal).unwrap();
    let before = bytes.lock().unwrap().clone();
    let error = journal.append_encoded(encoded).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(journal.size, MAX_LOG_BYTES);
    assert_eq!(journal.len(), 1);
    assert_eq!(*bytes.lock().unwrap(), before);
    assert!(!journal.pending());
}
#[test]
fn pending_record_precedes_capacity_checks_for_both_append_paths() {
    let storage = FaultFile::default();
    let bytes = storage.bytes.clone();
    let event = Arc::new(serde_json::json!({"seq":1,"type":"close"}));
    let record_size = u64::try_from(encode(&event).unwrap().len()).unwrap();
    let mut journal = memory_journal(MAX_LOG_BYTES - record_size, storage);
    let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
    journal.append(&event, AppendClass::Normal).unwrap();
    journal.fail_next_sync();
    assert!(journal.append(&event, AppendClass::Finalization).is_err());
    let pending = journal.pending.clone();
    let before = bytes.lock().unwrap().clone();
    drop(
        journal
            .encode_checked(&event, AppendClass::Finalization)
            .unwrap(),
    );
    let error = journal.append_encoded(encoded).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    let error = journal.append(&event, AppendClass::Normal).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert_eq!(journal.pending, pending);
    assert_eq!(journal.size, MAX_LOG_BYTES);
    assert_eq!(journal.len(), 1);
    assert_eq!(*bytes.lock().unwrap(), before);
}
#[test]
fn a_turns_records_follow_its_start_newest_first() {
    let mut journal = memory_journal(0, FaultFile::default());
    let mut append = |kind: &str, text: &str| {
        let event = serde_json::json!({"seq":journal.len() + 1,"type":kind,"text":text});
        journal.append(&event, AppendClass::Normal).unwrap();
    };
    append("session", "");
    append("turn.start", "");
    append("message", "a message that quotes \"turn.start\"");
    append("turn.start", "");
    append("message", "turn.start");
    append("goal", "");
    let seqs = |records: Vec<Value>| -> Vec<_> {
        records
            .iter()
            .filter_map(|record| record["seq"].as_u64())
            .collect()
    };
    assert_eq!(seqs(journal.turn_records().collect()), [6, 5]);
    assert_eq!(seqs(journal.turn_mentioning("\"message\"").collect()), [5]);
    assert_eq!(journal.record(6).unwrap()["type"], "goal");
    assert!(journal.record(0).is_none() && journal.record(7).is_none());
}
#[test]
fn encoding_escapes_no_text_that_readers_search_for() {
    let printable: String = (' '..='~').filter(|c| !matches!(c, '"' | '\\')).collect();
    let text = format!("{printable} \u{e9}\u{754c}\u{2028}\u{7f}");
    let line = encode(&serde_json::json!({&text: &text})).unwrap();
    assert_eq!(line, format!("{{\"{text}\":\"{text}\"}}\n"));
}
#[test]
fn a_reopened_journal_finds_its_last_turn() {
    let path = std::env::temp_dir().join(format!("ev-journal-turn-{}", crate::new_id()));
    let header = r#"{"seq":1,"type":"session"}"#;
    let quoting = r#"{"seq":2,"turn.start":{"type":"turn.start"},"type":"status"}"#;
    // spaces and key order that ev does not write.
    let start = r#"{ "type" : "turn.start", "seq" : 3 }"#;
    let message = r#"{"message":{"text":"\"turn.start\""},"seq":4,"type":"message"}"#;
    for (lines, expected) in [
        (&[header, quoting][..], &[2, 1][..]),
        (&[header, quoting, start], &[]),
        (&[header, quoting, start, message], &[4]),
        (&[header, start, quoting, start, message], &[4]),
    ] {
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let journal = Journal::open(&path).unwrap();
        let seqs: Vec<_> = journal
            .turn_records()
            .map(|record| record["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, expected, "{lines:?}");
    }
    std::fs::remove_file(path).unwrap();
}
#[test]
fn encoded_write_and_sync_failures_retry_exact_owned_bytes() {
    for storage in [
        FaultFile {
            fail_sync: true,
            ..FaultFile::default()
        },
        FaultFile {
            fail_write_after: Some(0),
            ..FaultFile::default()
        },
        FaultFile {
            fail_write_after: Some(7),
            ..FaultFile::default()
        },
    ] {
        let bytes = storage.bytes.clone();
        let mut journal = memory_journal(0, storage);
        let mut event = Arc::new(
            serde_json::json!({"seq":1,"type":"future","text":"original\nquoted \"value\""}),
        );
        let expected = Value::clone(&event);
        let encoded_bytes = encode(&event).unwrap();
        let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
        assert!(journal.append_encoded(encoded).is_err());
        assert_eq!(journal.size, 0);
        assert_eq!(journal.len(), 0);
        assert_eq!(
            journal.pending.as_ref().unwrap().records.as_slice(),
            std::slice::from_ref(&encoded_bytes)
        );
        Arc::make_mut(&mut event)["text"] = serde_json::json!("changed after failed write");
        let mut repaired = journal.retry().unwrap();
        assert_eq!(repaired.len(), 1);
        let (retried, written) = repaired.next().unwrap();
        assert_eq!(*retried, expected);
        // the retried bytes, not a new encoding of the changed value.
        assert_eq!(written, encoded_bytes);
        assert_eq!(*bytes.lock().unwrap(), encoded_bytes);
        assert_eq!(journal.len(), 1);
        assert_eq!(journal.records(0).next().unwrap(), expected);
        assert_eq!(journal.size, u64::try_from(encoded_bytes.len()).unwrap());
        assert!(!journal.pending());
    }
}
fn group(seqs: std::ops::RangeInclusive<u64>) -> Vec<Bytes> {
    seqs.map(|seq| {
        encode(&serde_json::json!({"seq":seq,"type":"future","text":"line\nbreak"})).unwrap()
    })
    .collect()
}
#[test]
fn a_group_continues_after_interruption_and_a_short_write() {
    // exercise both inline and heap-backed write descriptors.
    for count in [4, 5] {
        let lines = group(1..=count);
        let storage = FaultFile {
            interrupt_next_write: true,
            // stop inside the second line, not at a descriptor boundary.
            short_next_write: Some(lines[0].len() + 1),
            ..FaultFile::default()
        };
        let (bytes, calls) = (storage.bytes.clone(), storage.calls.clone());
        let mut journal = memory_journal(0, storage);
        let written = journal
            .append_lines(lines.clone(), AppendClass::Normal)
            .unwrap();
        assert_eq!(written, lines);
        assert_eq!(journal.lines(), lines);
        assert_eq!(*bytes.lock().unwrap(), lines.concat());
        assert_eq!(*calls.lock().unwrap(), ["write", "write", "write", "sync"]);
        assert!(!journal.pending());
    }
}

#[test]
fn a_group_is_one_write_and_one_sync_and_retries_as_a_unit() {
    let lines = group(2..=4);
    let whole: Vec<u8> = lines.concat();
    let events: Vec<Value> = lines.iter().map(|line| decode(line)).collect();
    // a write torn inside the group's second record, a write that fails
    // before any byte, and a failed sync after the whole group.
    for (fail_write_after, fail_sync) in [
        (Some(lines[0].len() + 9), false),
        (Some(0), false),
        (None, true),
    ] {
        let storage = FaultFile::default();
        let (bytes, calls) = (storage.bytes.clone(), storage.calls.clone());
        let mut journal = memory_journal(0, storage);
        journal
            .append(
                &serde_json::json!({"seq":1,"type":"before"}),
                AppendClass::Normal,
            )
            .unwrap();
        let prefix = bytes.lock().unwrap().clone();
        calls.lock().unwrap().clear();
        journal
            .append_lines(lines.clone(), AppendClass::Normal)
            .unwrap();
        assert_eq!(*calls.lock().unwrap(), ["write", "sync"]);
        assert_eq!(journal.len(), 4);
        assert_eq!(journal.lines()[1..].concat(), whole);
        assert_eq!(journal.lines()[3], lines[2]);
        assert_eq!(
            journal.ends()[1..],
            [
                prefix.len() as u64 + lines[0].len() as u64,
                prefix.len() as u64 + (lines[0].len() + lines[1].len()) as u64,
                (prefix.len() + whole.len()) as u64,
            ]
        );

        // the next group fails: none of it counts until all of it is durable.
        let durable = bytes.lock().unwrap().clone();
        let next = group(5..=7);
        journal.storage = Box::new(FaultFile {
            bytes: bytes.clone(),
            fail_sync,
            fail_write_after,
            calls: calls.clone(),
            ..FaultFile::default()
        });
        assert!(
            journal
                .append_lines(next.clone(), AppendClass::Normal)
                .is_err()
        );
        assert_eq!(journal.len(), 4);
        assert_eq!(journal.size, durable.len() as u64);
        assert_eq!(journal.pending.as_ref().unwrap().records.as_slice(), next);
        // another append waits for the repair.
        assert_eq!(
            journal
                .append_lines(group(5..=5), AppendClass::Normal)
                .unwrap_err()
                .code,
            ErrorCode::Unavailable
        );
        let (retried, lines): (Vec<_>, Vec<_>) = journal
            .retry()
            .unwrap()
            .map(|(event, line)| (Arc::unwrap_or_clone(event), line))
            .unzip();
        assert_eq!(
            retried,
            next.iter().map(|line| decode(line)).collect::<Vec<_>>()
        );
        assert_eq!(lines, next);
        let mut expected = durable.clone();
        expected.extend_from_slice(&next.concat());
        assert_eq!(*bytes.lock().unwrap(), expected);
        assert_eq!(journal.len(), 7);
        assert_eq!(journal.records(1).take(3).collect::<Vec<_>>(), events);
        assert!(!journal.pending());
    }
}
#[test]
fn a_group_checks_capacity_in_order_and_writes_nothing_past_it() {
    let storage = FaultFile::default();
    let bytes = storage.bytes.clone();
    let lines = group(1..=3);
    let mut journal = memory_journal(
        MAX_LOG_BYTES - (lines[0].len() + lines[1].len()) as u64,
        storage,
    );
    let error = journal
        .append_lines(lines.clone(), AppendClass::Normal)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(bytes.lock().unwrap().is_empty());
    assert_eq!(journal.len(), 0);
    assert!(!journal.pending());
    journal
        .append_lines(lines, AppendClass::Finalization)
        .unwrap();
    assert_eq!(journal.len(), 3);
}
#[test]
fn a_crash_inside_a_group_reopens_at_its_last_whole_record() {
    let dir = std::env::temp_dir().join(format!("ev-journal-group-{}", crate::new_id()));
    std::fs::create_dir(&dir).unwrap();
    let lines = group(2..=4);
    let first = encode(&serde_json::json!({"seq":1,"type":"before"})).unwrap();
    let whole = [&first[..], &lines.concat()].concat();
    let cut = |n: usize| (first.len() + lines[..n].iter().map(Bytes::len).sum::<usize>()) as u64;
    // what a crash between the group's write and its sync can leave: no
    // byte of it, a cut inside a record or between records, or all of it.
    for (size, kept) in [
        (cut(0), 1),
        (cut(1) - 1, 1),
        (cut(1), 2),
        (cut(2) + 5, 3),
        (cut(3) - 1, 3),
        (cut(3), 4),
    ] {
        let path = dir.join(format!("{size}.jsonl"));
        let mut journal = Journal::create(&path).unwrap();
        journal
            .append(&decode(&first), AppendClass::Normal)
            .unwrap();
        journal
            .append_lines(lines.clone(), AppendClass::Normal)
            .unwrap();
        drop(journal);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(size)
            .unwrap();
        let reopened = Journal::open(&path).unwrap();
        assert_eq!(reopened.len(), kept, "cut at {size}");
        assert_eq!(reopened.size, cut(kept - 1), "cut at {size}");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            whole[..usize::try_from(reopened.size).unwrap()]
        );
        // the records kept are the group's first ones, in order.
        for (n, record) in reopened.records(0).enumerate() {
            assert_eq!(record["seq"], n as u64 + 1);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
/// Storage whose syncs take the given times, the last one first; a
/// none, or a sync after them, fails.
struct Timed(Vec<Option<Duration>>);
impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Storage for Timed {
    fn truncate(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }
    fn sync(&mut self) -> io::Result<Duration> {
        self.0
            .pop()
            .flatten()
            .ok_or_else(|| io::Error::other("injected sync failure"))
    }
}
#[test]
fn the_worst_sync_is_the_longest_sync_of_written_records() {
    let ms = Duration::from_millis;
    let storage = Timed(vec![
        Some(ms(9)),
        None,
        Some(ms(2)),
        Some(ms(7)),
        Some(ms(3)),
    ]);
    let mut journal = Journal::from_parts(Box::new(storage), 0, Vec::new(), Vec::new());
    let worst = journal.worst_sync();
    assert_eq!(worst.load(Relaxed), 0);
    let event = Arc::new(serde_json::json!({"seq":1}));
    journal.append(&event, AppendClass::Normal).unwrap();
    assert_eq!(worst.load(Relaxed), 3_000_000);
    journal.append(&event, AppendClass::Normal).unwrap();
    journal.append(&event, AppendClass::Normal).unwrap();
    assert_eq!(worst.load(Relaxed), 7_000_000);
    // a failed sync is no sync of a written record; its retry is.
    assert!(journal.append(&event, AppendClass::Normal).is_err());
    assert_eq!(worst.load(Relaxed), 7_000_000);
    assert_eq!(journal.retry().unwrap().len(), 1);
    assert_eq!(worst.load(Relaxed), 9_000_000);
}
#[test]
fn appended_lines_are_kept_as_written_and_decode_on_read() {
    let mut journal = memory_journal(0, FaultFile::default());
    let event = Arc::new(serde_json::json!({"seq":1,"text":"kept line".repeat(1024)}));
    let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
    let written = journal.append_encoded(encoded).unwrap();
    // subscribers get the retained line, not a copy.
    assert_eq!(journal.lines()[0].as_ptr(), written.as_ptr());
    assert_eq!(
        journal.records(0).collect::<Vec<_>>(),
        [Value::clone(&event)]
    );
    assert_eq!(journal.len(), 1);
}
#[test]
fn uncertain_complete_write_is_replaced_before_retry() {
    let bytes = Arc::new(Mutex::new(Vec::new()));
    let mut journal = memory_journal(
        0,
        FaultFile {
            bytes: bytes.clone(),
            fail_sync: true,
            ..FaultFile::default()
        },
    );
    let event =
        Arc::new(serde_json::json!({"seq":1,"type":"session","future":{"secret":"preserved"}}));
    assert!(journal.append(&event, AppendClass::Normal).is_err());
    assert_eq!(journal.len(), 0);
    assert!(journal.pending());
    assert!(journal.append(&event, AppendClass::Normal).is_err());
    let mut repaired = journal.retry().unwrap();
    assert_eq!(repaired.len(), 1);
    let (retried, written) = repaired.next().unwrap();
    assert_eq!(retried, event);
    assert_eq!(written, encode(&event).unwrap());
    assert_eq!(
        bytes
            .lock()
            .unwrap()
            .iter()
            .fold(0usize, |count, byte| count + usize::from(*byte == b'\n')),
        1
    );
    assert_eq!(journal.len(), 1);
}
#[test]
fn torn_terminal_record_is_truncated_but_interior_damage_is_rejected() {
    let dir = std::env::temp_dir().join(format!(
        "ev-journal-test-{}-{}",
        std::process::id(),
        crate::new_id()
    ));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("log");
    std::fs::write(&path, b"{\"seq\":1}\n{\"seq\":2").unwrap();
    {
        let j = Journal::open(&path).unwrap();
        assert_eq!(j.len(), 1);
    }
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"seq\":1}\n");
    std::fs::write(&path, b"{\"seq\":1}\ninvalid\n{\"seq\":3}\n").unwrap();
    assert!(Journal::open(&path).is_err());
    // one write puts a line and its newline down together, so a whole
    // last line that does not decode is damage, not a torn write.
    for damaged in [&b"{\"seq\":1}\n{\"seq\":2,]\n"[..], b"invalid\n"] {
        std::fs::write(&path, damaged).unwrap();
        let error = Journal::open(&path).err().expect("damage is an error");
        assert_eq!(error.code, ErrorCode::Invalid);
        assert_eq!(std::fs::read(&path).unwrap(), damaged);
    }
    // a lost page reads as NUL bytes, even in the first record.
    std::fs::write(&path, b"{\"seq\":1\0\0\n").unwrap();
    assert_eq!(Journal::open(&path).unwrap().len(), 0);
    assert_eq!(std::fs::read(&path).unwrap(), b"");
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn a_nul_hole_in_unsynced_bytes_is_a_torn_tail_but_other_damage_is_not() {
    let dir = std::env::temp_dir().join(format!("ev-journal-hole-{}", crate::new_id()));
    std::fs::create_dir(&dir).unwrap();
    let record = |seq: u64| format!("{}\n", serde_json::json!({"seq":seq,"text":"x".repeat(40)}));
    // a page lost inside record 3: NULs over its middle, its end kept.
    let mut hole = record(3).into_bytes();
    hole[5..30].fill(0);
    let hole = String::from_utf8(hole).unwrap();
    let nuls = |n: usize| format!("{}\n", "\0".repeat(n));
    let base = format!("{}{}", record(1), record(2));
    let cases = [
        // the hole, then the group's later records.
        (format!("{base}{hole}{}{}", record(4), record(5)), Some(2)),
        // a hole over a newline: the next record is further on.
        (format!("{base}{hole}{}", record(5)), Some(2)),
        // holes with records between them, and a torn last record.
        (
            format!("{base}{hole}{}{}{}", record(4), nuls(9), &record(7)[..9]),
            Some(2),
        ),
        (format!("{base}{}", nuls(30)), Some(2)),
        (format!("{base}{hole}"), Some(2)),
        // a gap, a repeat, or a line that is not a record is damage.
        (format!("{base}{hole}{}{}", record(4), record(6)), None),
        (format!("{base}{hole}{}", record(2)), None),
        (format!("{base}{hole}hello\n{}", record(5)), None),
        (format!("{base}{hole}{{\"x\":1}}\n"), None),
        // damage without a NUL stays an error, as does a hole after
        // records without sequence numbers.
        (format!("{base}invalid\n{}", record(4)), None),
        (format!("{{\"t\":1}}\n{hole}{}", record(4)), None),
    ];
    for (n, (journal, kept)) in cases.into_iter().enumerate() {
        let path = dir.join(format!("{n}.jsonl"));
        std::fs::write(&path, &journal).unwrap();
        // a viewer of an unloaded journal stops where a load truncates.
        let read = Journal::read_after(&path, 0).map(|(_, next)| next);
        match (Journal::open(&path), kept) {
            (Ok(journal), Some(kept)) => {
                assert_eq!(journal.len(), kept, "case {n}");
                assert_eq!(std::fs::read(&path).unwrap(), base.as_bytes(), "case {n}");
                assert_eq!(read.unwrap(), kept as u64, "case {n}");
            }
            (Err(error), None) => assert_eq!(error.code, ErrorCode::Invalid, "case {n}"),
            (got, want) => panic!("case {n}: {:?} for {want:?}", got.map(|j| j.len())),
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn a_read_holds_only_its_records_and_fails_without_room_for_them() {
    let dir = std::env::temp_dir().join(format!("ev-read-room-{}", crate::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("journal.jsonl");
    let records = "{\"seq\":1}\n{\"seq\":2}\n{\"seq\":3}\n";
    std::fs::write(&path, format!("{records}{{\"seq\":")).unwrap();
    let (file, metadata) = open_bounded_with_metadata(&path).unwrap();
    let read = |limit, after| Journal::read_records(&file, 0, limit, 0, after, 0, |_, _| {});
    for after in 0..=3 {
        let (lines, next, _) = read(metadata.len(), after).unwrap();
        let skipped = 10 * usize::try_from(after).unwrap();
        assert_eq!(lines, &records.as_bytes()[skipped..]);
        assert_eq!((lines.capacity(), next), (lines.len(), 3));
    }
    // no allocator has room for this: an error, not an abort.
    assert_eq!(read(u64::MAX, 0).unwrap_err().code, ErrorCode::Unavailable);
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn a_cursor_past_a_line_no_read_checked_does_not_mark_it() {
    let dir = std::env::temp_dir().join(format!("ev-read-records-{}", crate::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("journal.jsonl");
    std::fs::write(&path, "{\"seq\":1}\n{\"seq\":2}\nhello\n{\"seq\":4}\n").unwrap();
    let (file, metadata) = open_bounded_with_metadata(&path).unwrap();
    let read = |after, checked| {
        let mut ends = Vec::new();
        let read =
            Journal::read_records(&file, 0, metadata.len(), 0, after, checked, |records, _| {
                ends.push(records);
            });
        (
            read.map(|(_, next, _)| next).map_err(|error| error.code),
            ends,
        )
    };
    // reading from the start stops at the line that is not a record.
    assert_eq!(read(0, 0), (Ok(2), vec![1, 2]));
    // a cursor beyond it is not taken on trust, so nothing past it is
    // reported as a record's end.
    assert_eq!(read(4, 2), (Err(ErrorCode::Cursor), vec![1, 2]));
    assert_eq!(read(3, 0), (Err(ErrorCode::Cursor), vec![1, 2]));
    // records already checked are counted as they are.
    assert_eq!(read(2, 2), (Ok(2), vec![1, 2]));
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn streamed_scans_match_the_line_by_line_scan() {
    let deep = |depth: usize| format!("{}{}\n", "[".repeat(depth), "]".repeat(depth)).into_bytes();
    let mut cases: Vec<Vec<u8>> = [
        &b""[..],
        b"{\"seq\":1}\n",
        b"{\"seq\":1}\n{\"seq\":2",
        b"{\"seq\":1}\n\n{\"seq\":3}\n",
        b"{\"seq\":1}\n\n",
        b"{\"seq\":1}\n  \n",
        b" {\"seq\":1} \r\n\t{\"seq\":2}\n",
        b"{\"seq\":1}{\"seq\":2}\n{\"seq\":3}\n",
        b"{\"seq\":\n1}\n{\"seq\":2}\n",
        b"{\"t\":\"a\\nb\\u00e9\\\"\"}\n{\"seq\":2}\ninvalid\n",
        b"{\"seq\":1}\ninvalid\n",
        b"{\"seq\":1}\ninvalid\n{\"seq\":3}\n",
        b"{\"seq\":1}\ninvalid\n{\"seq\":3",
        b"{\"t\":\"\xff\"}\n{\"seq\":2}\n",
        b"{\"seq\":1}\n{\"t\":\"\xc3\"}\n",
        b"1\n\"x\"\n[1,2]\nnull\n",
        b"{\"n\":123456789012345678901234567890,\"f\":1.5e300}\n",
        b"{\"seq\":1}\n{\"seq\":2}\n\0\0\n{\"seq\":4}\n",
        b"{\"seq\":1}\n\0\0\n{\"seq\":2}\n",
        // what only a Value refuses: lone surrogates, private tokens.
        b"{\"seq\":1}\n{\"t\":\"\\ud800\"}\n{\"seq\":3}\n",
        b"{\"seq\":1}\n{\"\\udc00\":1}\n",
        b"{\"seq\":1,\"t\":\"\\ud83d\\ude00\"}\n",
        b"{\"seq\":1}\n{\"$serde_json::private::Number\":\"x\"}\n",
        b"{\"seq\":1}\n{\"$serde_json::private::Number\":\"2\"}\n{\"seq\":3}\n",
        b"{\"seq\":1}\n{\"a\":{\"$serde_json::private::RawValue\":\"[1\"}}\n",
        b"{\"seq\":1}\n{\"a\":{\"$serde_json::private::RawValue\":\"[1]\"}}\n",
        b"{\"seq\":1,\"seq\":2}\n{\"seq\":3}\n",
        // a hole after records whose sequence numbers a Value reads its
        // own way: repeated, private, or not numbers.
        b"{\"seq\":1,\"seq\":2}\n\0\0\n{\"seq\":4}\n",
        b"{\"seq\":{\"$serde_json::private::Number\":\"1\"}}\n\0\0\n{\"seq\":3}\n",
        b"{\"seq\":\"1\"}\n\0\0\n{\"seq\":3}\n",
        b"{\"seq\":1}\n{\"seq\":2}\n{\"seq\":3\0\0",
        b"{\"seq\":1}\n{\"seq\":2\0\0\n",
    ]
    .map(<[u8]>::to_vec)
    .into();
    for depth in [127, 128, 129] {
        let mut journal = b"{\"seq\":1}\n".to_vec();
        journal.extend(deep(depth));
        journal.extend_from_slice(b"{\"seq\":3}\n");
        cases.push(journal);
    }
    let path = std::env::temp_dir().join(format!("ev-journal-scan-{}", crate::new_id()));
    for bytes in cases {
        std::fs::write(&path, &bytes).unwrap();
        let mut texts = Vec::new();
        let checked = scan_text(&File::open(&path).unwrap(), |text, line| {
            assert_eq!(text.as_bytes(), &line[..]);
            texts.push(line);
            Ok(())
        })
        .map_err(|e| e.message);
        let mut lined = Vec::new();
        let expected = scan_lines(
            &Bytes::from(bytes.clone()),
            0,
            Vec::new(),
            None,
            |event, line| {
                lined.push((event, line));
                Ok(())
            },
        )
        .map_err(|e| e.message);
        let shown = String::from_utf8_lossy(&bytes);
        assert_eq!(checked, expected, "{shown:?}");
        let kept: Vec<_> = lined.into_iter().map(|(_, line)| line).collect();
        assert_eq!(texts, kept, "{shown:?}");
    }
    std::fs::remove_file(path).unwrap();
}
#[test]
fn opening_an_intact_journal_keeps_its_modification_time() {
    let path = std::env::temp_dir().join(format!("ev-journal-mtime-{}", crate::new_id()));
    std::fs::write(&path, b"{\"seq\":1}\n").unwrap();
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1 << 30);
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(past)
        .unwrap();
    drop(Journal::open(&path).unwrap());
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), past);
    std::fs::remove_file(path).unwrap();
}
#[test]
fn writer_lock_excludes_another_session() {
    let path = std::env::temp_dir().join(format!("ev-journal-lock-{}", crate::new_id()));
    let j = Journal::create(&path).unwrap();
    assert!(Journal::open(&path).is_err());
    drop(j);
    assert!(Journal::open(&path).is_ok());
    std::fs::remove_file(path).unwrap();
}
#[cfg(unix)]
#[test]
fn symlink_journals_are_rejected() {
    let dir = std::env::temp_dir().join(format!("ev-journal-link-{}", crate::new_id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("target"), b"{}").unwrap();
    std::os::unix::fs::symlink(dir.join("target"), dir.join("link")).unwrap();
    assert!(Journal::open(&dir.join("link")).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
