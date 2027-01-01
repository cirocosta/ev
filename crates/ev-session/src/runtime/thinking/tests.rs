//! Reasoning deltas coalesce before the journal append: these tests
//! script the clock and check record boundaries, budgets, and every way
//! out of a segment.
use super::*;
use crate::{Arc, AtomicBool, PathBuf, text};
use ev_protocol::model::Usage;
use ev_protocol::{THINKING_BYTES, THINKING_DELTA_BYTES, THINKING_EVENTS, THINKING_TURN_BYTES};

#[test]
fn reasoning_cannot_displace_the_assistant_response_at_the_log_limit() {
    for with_reasoning in [false, true] {
        let fixture = Fixture::new();
        let message = json!({"role":"assistant","text":"The completed response."});
        {
            let mut owner = lock(&fixture.session.inner);
            let event = Session::next_event(&owner, "message", "message", message.clone());
            let length = crate::journal::encode(&event).unwrap().len() as u64;
            // spare bytes cover a different timestamp length, but not a reasoning record.
            owner.journal.limit = Some(owner.journal.size + length + 16);
        }
        let reasoning = with_reasoning.then(|| ev_protocol::Reasoning {
            turn: String::new(),
            duration_ms: 4321,
            text: Some("Optional summary".into()),
        });
        fixture
            .session
            .record_provider_response(Some(message), reasoning)
            .unwrap();
        assert_eq!(fixture.shape(), ["message"]);
    }
}

#[test]
fn reasoning_and_response_share_an_uncertain_write() {
    let fixture = Fixture::new();
    let message = json!({"role":"assistant","text":"The completed response."});
    let reasoning = ev_protocol::Reasoning {
        turn: String::new(),
        duration_ms: 4321,
        text: Some("Optional summary".into()),
    };
    lock(&fixture.session.inner).journal.fail_next_sync();
    assert!(
        fixture
            .session
            .record_provider_response(Some(message), Some(reasoning))
            .is_err()
    );
    assert_eq!(fixture.shape(), [] as [String; 0]);
    let mut owner = lock(&fixture.session.inner);
    let repaired = owner.journal.retry().unwrap();
    let kinds: Vec<_> = repaired
        .map(|(event, _)| text(&event, "type").to_owned())
        .collect();
    assert_eq!(kinds, ["reasoning", "message"]);
}

struct Fixture {
    root: PathBuf,
    manager: crate::Manager,
    session: Arc<Session>,
    /// When the scripted clock starts.
    start: Instant,
}
impl Fixture {
    /// A session with an open turn.
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-thinking-coalesce-{}", new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let session = manager
            .create_raw(
                json!({"id":new_id(),"cwd":root,"settings":{"provider":"codex","model":"test"}}),
                Vec::new(),
            )
            .unwrap();
        session
            .append(
                &mut lock(&session.inner),
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
        Self {
            root,
            manager,
            session,
            start: Instant::now(),
        }
    }
    /// A reasoning delta that arrives `ms` after the clock started.
    fn reason(&self, ms: u64, delta: &str) {
        self.session
            .reasoning(delta, self.start + Duration::from_millis(ms));
    }
    /// The records after the turn's start: a thinking delta as `+` and
    /// its text, a thinking end with its flags, any other as its type.
    fn shape(&self) -> Vec<String> {
        let events = self.session.events();
        let turn = events.iter().skip_while(|e| e["type"] != "turn.start");
        turn.skip(1)
            .map(|e| {
                let thinking = &e["thinking"];
                match text(thinking, "op") {
                    "delta" => format!("+{}", text(thinking, "delta")),
                    "end" => ["interrupted", "truncated"]
                        .into_iter()
                        .filter(|flag| thinking[flag] == true)
                        .fold("end".to_owned(), |end, flag| end + " " + flag),
                    _ => text(e, "type").to_owned(),
                }
            })
            .collect()
    }
    /// The text of each thinking delta record, in journal order.
    fn deltas(&self) -> Vec<String> {
        let shape = self.shape();
        let deltas = shape.iter().filter_map(|record| record.strip_prefix('+'));
        deltas.map(str::to_owned).collect()
    }
    /// The text captured but not yet journaled.
    fn pending(&self) -> String {
        let owner = lock(&self.session.inner);
        owner
            .thinking
            .as_ref()
            .map_or_else(String::new, |thinking| thinking.pending.clone())
    }
    fn syncs(&self) -> usize {
        lock(&self.session.inner).journal.syncs
    }
    fn end_turn(&self, error: Option<&str>, interrupted: bool) {
        self.session
            .end_turn(
                &mut lock(&self.session.inner),
                Usage::default(),
                error,
                interrupted,
            )
            .unwrap();
    }
    /// Load the session again from its journal, as a restarted server does.
    fn restart(self) -> Self {
        let Self {
            root,
            manager,
            session,
            start,
        } = self;
        let id = text(&lock(&session.inner).state.session, "id").to_owned();
        manager.shutdown().unwrap();
        // the journal has one writer: the first session lets go of it.
        drop(session);
        drop(manager);
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let session = manager.get(&id).unwrap();
        Self {
            root,
            manager,
            session,
            start,
        }
    }
    fn close(self) {
        // a test that broke the session's storage leaves it unsaved.
        let _ = self.manager.shutdown();
        std::fs::remove_dir_all(self.root).unwrap();
    }
}

#[test]
fn a_burst_inside_one_window_is_two_records() {
    let f = Fixture::new();
    let syncs = f.syncs();
    let mut input = String::new();
    for n in 0..100 {
        let delta = format!("word{n} ");
        f.reason(n, &delta);
        input.push_str(&delta);
    }
    // the first text does not wait.
    assert_eq!(f.shape(), ["+word0 "]);
    f.session.finish_thinking(false).unwrap();
    let tail = format!("+{}", &input["word0 ".len()..]);
    assert_eq!(f.shape(), ["+word0 ", tail.as_str(), "end"]);
    // one write and one sync a record.
    assert_eq!(f.syncs() - syncs, 3);
    f.close();
}

#[test]
fn text_waits_for_the_window_and_a_burst_starts_at_once() {
    let f = Fixture::new();
    f.reason(0, "a");
    f.reason(50, "b");
    f.reason(199, "c");
    assert_eq!(f.shape(), ["+a"]);
    assert_eq!(f.pending(), "bc");
    // the window counts from the last record.
    f.reason(200, "d");
    assert_eq!(f.shape(), ["+a", "+bcd"]);
    f.reason(399, "e");
    assert_eq!(f.shape(), ["+a", "+bcd"]);
    // text after a quiet spell is journaled at once, with what waited.
    f.reason(5_000, "f");
    assert_eq!(f.shape(), ["+a", "+bcd", "+ef"]);
    // a new segment has its own leading edge, however soon it starts.
    f.session.progress(Progress::Text("answer".into()));
    f.reason(5_001, "g");
    f.reason(5_002, "h");
    assert_eq!(f.shape(), ["+a", "+bcd", "+ef", "end", "+g"]);
    f.session.finish_thinking(false).unwrap();
    assert_eq!(f.shape(), ["+a", "+bcd", "+ef", "end", "+g", "+h", "end"]);
    f.close();
}

#[test]
fn a_full_record_does_not_wait_for_the_window() {
    let f = Fixture::new();
    let chunk = "x".repeat(1000);
    for _ in 0..6 {
        f.reason(0, &chunk);
    }
    let lengths: Vec<_> = f.deltas().iter().map(String::len).collect();
    assert_eq!(lengths, [1000, THINKING_DELTA_BYTES, 904]);
    assert_eq!(f.pending(), "");
    f.close();
}

#[test]
fn any_stream_is_journaled_whole_and_in_order() {
    let f = Fixture::new();
    let pieces = ["a", "界", "é", " \n", "🙂", "word "];
    let mut seed = 0x9e37_79b9_u32;
    let mut next = |bound: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % bound
    };
    let (mut input, mut ms, mut count) = (String::new(), 0, 0);
    while count < 2000 {
        // mostly small deltas close together, with some long ones and some
        // quiet spells.
        let length = match next(50) {
            0 => 500 + next(2500),
            _ => 1 + next(12),
        };
        let delta: String = (0..length).map(|_| pieces[next(6) as usize]).collect();
        ms += match next(40) {
            0 => 200 + next(400),
            _ => next(30),
        };
        f.reason(u64::from(ms), &delta);
        input.push_str(&delta);
        count += 1;
    }
    f.session.finish_thinking(false).unwrap();
    let deltas = f.deltas();
    assert_eq!(deltas.concat(), input);
    // a record that split a character would not have been a string.
    assert!(
        deltas
            .iter()
            .all(|delta| !delta.is_empty() && delta.len() <= THINKING_DELTA_BYTES)
    );
    assert!(deltas.len() < count / 4, "{} records", deltas.len());
    assert_eq!(f.shape().last().unwrap(), "end");
    f.close();
}

/// Every way out of a segment journals the pending text before the
/// record that follows it.
#[test]
fn every_exit_journals_the_tail_first() {
    type Exit = fn(&Fixture);
    let retry: Exit = |f| {
        f.session.progress(Progress::Retry {
            attempt: 2,
            delay: Duration::from_secs(1),
            error: "overloaded".into(),
            limit: Some(5),
            reason: ev_protocol::RetryReason::Overloaded,
        });
    };
    let cancel: Exit = |f| {
        lock(&f.session.inner).cancel = Some(Arc::new(AtomicBool::new(true)));
        f.session.finish_thinking(false).unwrap();
        lock(&f.session.inner).cancel = None;
    };
    let message: Exit = |f| {
        f.session
            .record(json!({"role":"assistant","text":"answer"}))
            .unwrap();
    };
    let exits: [(&str, Exit, &[&str]); 9] = [
        (
            "answer text",
            |f| f.session.progress(Progress::Text("answer".into())),
            &["end"],
        ),
        ("retry", retry, &["end interrupted"]),
        (
            "model call end",
            |f| f.session.finish_thinking(false).unwrap(),
            &["end"],
        ),
        (
            "model call error",
            |f| f.session.finish_thinking(true).unwrap(),
            &["end interrupted"],
        ),
        ("cancel", cancel, &["end interrupted"]),
        ("message", message, &["end", "message"]),
        (
            "turn end",
            |f| f.end_turn(None, false),
            &["end", "turn.end"],
        ),
        (
            "turn error",
            |f| f.end_turn(Some("failed"), false),
            &["end interrupted", "turn.end"],
        ),
        (
            "turn interrupted",
            |f| f.end_turn(None, true),
            &["end interrupted", "turn.end"],
        ),
    ];
    for (name, exit, after) in exits {
        let f = Fixture::new();
        f.reason(0, "first ");
        f.reason(10, "second ");
        f.reason(20, "third");
        assert_eq!(f.pending(), "second third", "{name}");
        exit(&f);
        let mut expected = vec!["+first ", "+second third"];
        expected.extend(after);
        assert_eq!(f.shape(), expected, "{name}");
        assert!(lock(&f.session.inner).thinking.is_none(), "{name}");
        f.close();
    }
}

#[test]
fn the_byte_budget_cuts_a_stream_at_the_same_byte() {
    let f = Fixture::new();
    let delta = "界".repeat(100);
    let mut input = String::new();
    for ms in 0..4200 {
        f.reason(ms, &delta);
        input.push_str(&delta);
    }
    assert!(input.len() > THINKING_BYTES);
    assert_eq!(f.pending(), "");
    let records = f.shape().len();
    f.reason(10_000, "later");
    assert_eq!(f.shape().len(), records);
    assert_eq!(f.pending(), "");
    f.session.finish_thinking(false).unwrap();
    // the last whole character inside the budget, as one record per
    // delta gave.
    let kept = input.floor_char_boundary(THINKING_BYTES);
    assert_eq!(f.deltas().concat(), input[..kept]);
    assert_eq!(f.shape().last().unwrap(), "end truncated");
    f.close();
}

#[test]
fn the_byte_budget_counts_pending_text() {
    let f = Fixture::new();
    f.reason(0, &"x".repeat(THINKING_BYTES - 10));
    f.reason(1, "界界");
    f.reason(2, "界界界");
    assert_eq!(f.pending(), "界界界界界");
    f.session.finish_thinking(false).unwrap();
    let deltas = f.deltas();
    // ten bytes were left: three characters of three bytes.
    assert_eq!(deltas.last().unwrap(), "界界界");
    assert_eq!(
        deltas.iter().map(String::len).sum::<usize>(),
        THINKING_BYTES - 1
    );
    assert_eq!(f.shape().last().unwrap(), "end truncated");
    f.close();
}

#[test]
fn an_end_counts_its_tail_in_the_turn_budget() {
    let f = Fixture::new();
    let full = "x".repeat(THINKING_BYTES);
    for segment in 0..3 {
        f.reason(segment, &full);
        f.session.progress(Progress::Text("answer".into()));
    }
    f.reason(10, &full[..THINKING_BYTES - 6]);
    f.reason(11, "abcdef");
    assert_eq!(f.pending(), "abcdef");
    f.session.finish_thinking(false).unwrap();
    // the tail spends the turn's budget exactly: nothing is cut, and the
    // end says no more fits, as it did after a delta of its own record.
    let deltas = f.deltas();
    assert_eq!(deltas.last().unwrap(), "abcdef");
    assert_eq!(
        deltas.iter().map(String::len).sum::<usize>(),
        THINKING_TURN_BYTES
    );
    assert_eq!(f.shape().last().unwrap(), "end truncated");
    f.close();
}

#[test]
fn the_event_budget_cuts_pending_text() {
    let f = Fixture::new();
    // a delta a window after the last is its own record, as before.
    for n in 0..THINKING_EVENTS as u64 {
        f.reason(n * 200, "x");
    }
    assert_eq!(f.deltas().len(), THINKING_EVENTS);
    f.reason(THINKING_EVENTS as u64 * 200 - 199, "y");
    assert_eq!(f.pending(), "y");
    f.session.finish_thinking(false).unwrap();
    assert_eq!(f.deltas().len(), THINKING_EVENTS);
    assert_eq!(f.shape().last().unwrap(), "end truncated");
    f.close();
}

/// The authoritative fold accepts a journal of coalesced records and one
/// of a record per delta, and both give the same thinking text.
#[test]
fn coalesced_and_per_delta_journals_fold_alike() {
    let f = Fixture::new();
    let input: Vec<String> = (0..300).map(|n| format!("界{n} ")).collect();
    for (n, delta) in input.iter().enumerate() {
        f.reason(n as u64 * 7, delta);
    }
    f.session.progress(Progress::Text("answer".into()));
    f.session
        .record(json!({"role":"assistant","text":"answer"}))
        .unwrap();
    let f = f.restart();
    let coalesced = f.session.events();
    let deltas = f.deltas();
    assert!(deltas.len() < 20, "{} records", deltas.len());
    // the journal as it was written before: one record per delta.
    let mut per_delta = Vec::new();
    let mut written = false;
    for event in &coalesced {
        if event["thinking"]["op"] != "delta" {
            per_delta.push(event.clone());
        } else if !std::mem::replace(&mut written, true) {
            per_delta.extend(input.iter().map(|delta| {
                let mut event = event.clone();
                event["thinking"]["delta"] = json!(delta);
                event
            }));
        }
    }
    for (seq, event) in per_delta.iter_mut().enumerate() {
        event["seq"] = json!(seq + 1);
    }
    assert_eq!(
        per_delta.len(),
        coalesced.len() - deltas.len() + input.len()
    );
    for journal in [&coalesced, &per_delta] {
        let mut state = ev_protocol::authority::AuthoritativeState::default();
        let mut events = Vec::new();
        for record in journal {
            state.apply(record).unwrap();
            events.push(serde_json::from_value::<ev_protocol::Event>(record.clone()).unwrap());
        }
        let transcript = ev_protocol::Transcript::from_events(&events);
        let turn = transcript.turns().next().unwrap();
        assert!(matches!(
            &turn.items[0],
            ev_protocol::Item::Thinking { text, ended: true, truncated: false, interrupted: false, .. }
                if *text == input.concat()
        ));
    }
    f.close();
}

#[test]
fn a_failed_write_of_pending_text_repairs_once_in_order() {
    // the write that the window made due fails.
    let f = Fixture::new();
    f.reason(0, "a");
    f.reason(1, "b");
    lock(&f.session.inner).journal.fail_next_sync();
    f.reason(300, "c");
    assert!(lock(&f.session.inner).broken.is_some());
    // a fenced session captures nothing.
    f.reason(600, "d");
    f.session
        .repair_storage(&mut lock(&f.session.inner))
        .unwrap();
    assert_eq!(f.shape()[..3], ["+a", "+bc", "end interrupted"]);
    assert_eq!(f.shape().last().unwrap(), "turn.end");
    f.close();

    // the first of two due records fails: the repair writes it, and the
    // text after it leaves with the end.
    let f = Fixture::new();
    f.reason(0, "a");
    f.reason(1, &"b".repeat(100));
    lock(&f.session.inner).journal.fail_next_sync();
    f.reason(2, &"c".repeat(5000));
    assert_eq!(f.pending().len(), 5100 - THINKING_DELTA_BYTES);
    f.session
        .repair_storage(&mut lock(&f.session.inner))
        .unwrap();
    let deltas = f.deltas();
    let lengths: Vec<_> = deltas.iter().map(String::len).collect();
    assert_eq!(
        lengths,
        [1, THINKING_DELTA_BYTES, 5100 - THINKING_DELTA_BYTES]
    );
    assert_eq!(
        deltas.concat(),
        format!("a{}{}", "b".repeat(100), "c".repeat(5000))
    );
    assert_eq!(f.shape()[3], "end interrupted");
    f.close();

    // the write of the tail fails as the segment ends, at its sync or
    // part way through.
    for partial in [false, true] {
        let f = Fixture::new();
        f.reason(0, "a");
        f.reason(1, "b");
        {
            let mut owner = lock(&f.session.inner);
            if partial {
                owner.journal.fail_next_write_after(10);
            } else {
                owner.journal.fail_next_sync();
            }
        }
        assert!(f.session.finish_thinking(false).is_err());
        assert_eq!(f.pending(), "");
        f.session
            .repair_storage(&mut lock(&f.session.inner))
            .unwrap();
        // the repair writes the tail, and the turn's end closes the segment.
        let shape = f.shape();
        assert_eq!(shape[..3], ["+a", "+b", "end interrupted"], "{partial}");
        assert_eq!(f.deltas().len(), 2);
        assert_eq!(shape.iter().filter(|r| r.starts_with("end")).count(), 1);
        assert_eq!(shape.last().unwrap(), "turn.end");
        f.close();
    }
}

#[test]
fn a_long_tail_left_by_a_failed_write_is_journaled_whole() {
    let f = Fixture::new();
    f.reason(0, "a");
    f.reason(1, "b");
    lock(&f.session.inner).journal.fail_next_sync();
    // three records are due; the first fails and the rest stays buffered.
    f.reason(2, &"c".repeat(10_000));
    assert_eq!(f.pending().len(), 10_001 - THINKING_DELTA_BYTES);
    f.session
        .repair_storage(&mut lock(&f.session.inner))
        .unwrap();
    let deltas = f.deltas();
    let lengths: Vec<_> = deltas.iter().map(String::len).collect();
    assert_eq!(
        lengths,
        [1, THINKING_DELTA_BYTES, THINKING_DELTA_BYTES, 1809]
    );
    assert_eq!(deltas.concat(), format!("ab{}", "c".repeat(10_000)));
    assert_eq!(f.shape()[4], "end interrupted");
    f.close();
}

#[test]
fn a_long_tail_spends_the_byte_budget_record_by_record() {
    let f = Fixture::new();
    f.reason(0, &"x".repeat(THINKING_BYTES - 10_000));
    f.reason(1, "b");
    lock(&f.session.inner).journal.fail_next_sync();
    f.reason(2, &"c".repeat(10_000));
    f.session
        .repair_storage(&mut lock(&f.session.inner))
        .unwrap();
    // one byte more than the segment may hold was buffered: the second
    // record of the tail is cut where one record per delta was.
    let deltas = f.deltas();
    assert_eq!(
        deltas.iter().map(String::len).sum::<usize>(),
        THINKING_BYTES
    );
    assert_eq!(deltas.last().unwrap().len(), 1808);
    let shape = f.shape();
    let end = shape.iter().find(|record| record.starts_with("end"));
    assert_eq!(end.unwrap(), "end interrupted truncated");
    f.close();
}

#[test]
fn a_long_tail_leaves_the_headroom_to_the_closing_records() {
    let f = Fixture::new();
    f.reason(0, "a");
    f.reason(1, "b");
    lock(&f.session.inner).journal.fail_next_sync();
    // a control character takes six bytes in a record, so the text left
    // behind is more than the headroom holds.
    f.reason(2, &"\u{1}".repeat(300_000));
    let mut owner = lock(&f.session.inner);
    owner.journal.size = crate::journal::MAX_LOG_BYTES - 100;
    f.session.repair_storage(&mut owner).unwrap();
    assert!(owner.state.turn.is_none());
    drop(owner);
    // the repaired record, then no more text: the turn still ends.
    let shape = f.shape();
    assert_eq!(f.deltas().len(), 2);
    assert_eq!(shape[2], "end interrupted truncated");
    assert_eq!(shape.last().unwrap(), "turn.end");
    f.close();
}

/// A tail that a failed write left, as long as two records, with room in
/// the journal for one: the end says that text was cut, whichever write
/// fails first.
#[test]
fn a_tail_cut_at_the_size_limit_is_reported_after_a_failed_write() {
    let limit = crate::journal::MAX_LOG_BYTES;
    let headroom = crate::journal::ENDING_HEADROOM;
    let cases = [
        // no text fits, and the write of the end fails.
        (limit + headroom - 5000, 1, "end truncated"),
        // the first record fits and its write fails; the second is refused.
        (limit - 5000, 2, "end interrupted truncated"),
    ];
    for (size, deltas, end) in cases {
        let f = Fixture::new();
        f.reason(0, "a");
        {
            let mut owner = lock(&f.session.inner);
            owner.thinking.as_mut().unwrap().pending = "c".repeat(5904);
            owner.journal.size = size;
            owner.journal.fail_next_sync();
        }
        assert!(f.session.finish_thinking(false).is_err());
        f.session
            .repair_storage(&mut lock(&f.session.inner))
            .unwrap();
        let shape = f.shape();
        let ended = shape.iter().find(|record| record.starts_with("end"));
        assert_eq!(ended.unwrap(), end, "{size}");
        assert_eq!(f.deltas().len(), deltas, "{size}");
        assert_eq!(shape.last().unwrap(), "turn.end");
        f.close();
    }
}

#[test]
fn text_refused_at_the_size_limit_is_reported_as_cut() {
    let f = Fixture::new();
    f.reason(0, "a");
    f.reason(1, "b");
    f.reason(2, "c");
    lock(&f.session.inner).journal.size = crate::journal::MAX_LOG_BYTES;
    // the due record is refused at the size limit and fences the session.
    f.reason(300, "d");
    assert!(lock(&f.session.inner).broken.is_some());
    assert_eq!(f.pending(), "bcd");
    f.session
        .repair_storage(&mut lock(&f.session.inner))
        .unwrap();
    // the limit still refuses the text, so the end says it was cut.
    assert_eq!(f.shape()[..2], ["+a", "end interrupted truncated"]);
    assert_eq!(f.shape().last().unwrap(), "turn.end");
    f.close();
}

#[test]
fn a_tail_at_the_size_limit_is_cut_and_the_segment_still_ends() {
    let limit = crate::journal::MAX_LOG_BYTES;
    // at the normal limit, and with room past it for the end alone.
    for size in [limit, limit + crate::journal::ENDING_HEADROOM - 600] {
        let f = Fixture::new();
        f.reason(0, "a");
        f.reason(1, &"b".repeat(1000));
        lock(&f.session.inner).journal.size = size;
        // an end must not fail for its text.
        f.session.finish_thinking(false).unwrap();
        assert_eq!(f.shape(), ["+a", "end truncated"], "{size}");
        f.close();
    }
    // nothing new is journaled past the limit.
    let f = Fixture::new();
    lock(&f.session.inner).journal.size = limit;
    f.reason(0, "c");
    assert!(lock(&f.session.inner).broken.is_some());
    assert_eq!(f.shape(), [] as [&str; 0]);
    f.close();
}

#[test]
fn exact_turn_capture_limits_are_visible_before_later_reasoning() {
    for (chunk, per_segment, segments) in [
        ("x".repeat(ev_protocol::THINKING_BYTES), 1, 4),
        ("x".into(), ev_protocol::THINKING_EVENTS, 4),
        ("界".repeat(ev_protocol::THINKING_BYTES / 3), 1, 5),
    ] {
        let root = std::env::temp_dir().join(format!("ev-thinking-exact-{}", new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let session = manager
            .create_raw(
                json!({"id":new_id(),"cwd":root,"settings":{"provider":"codex","model":"test"}}),
                Vec::new(),
            )
            .unwrap();
        session
            .append(
                &mut lock(&session.inner),
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
        // a delta a window after the last is its own record, so the
        // one-character deltas spend the event budgets as records do.
        let mut now = Instant::now();
        for _ in 0..segments {
            for _ in 0..per_segment {
                now += THINKING_WINDOW;
                session.reasoning(&chunk, now);
            }
            session.progress(Progress::Text("answer".into()));
        }
        let events = session.events();
        assert_eq!(events.last().unwrap()["thinking"]["truncated"], true);
        for _ in 0..100 {
            session.progress(Progress::Reasoning("later".into()));
            session.progress(Progress::Text("answer".into()));
        }
        assert_eq!(session.events().len(), events.len());
        assert!(lock(&session.inner).thinking.is_none());
        session
            .record(json!({"role":"assistant","text":"answer"}))
            .unwrap();
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn alternating_thinking_is_bounded_without_stopping_work() {
    let root = std::env::temp_dir().join(format!("ev-thinking-turn-{}", new_id()));
    let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
    let session = manager
        .create_raw(
            json!({"id":new_id(),"cwd":root,"settings":{"provider":"codex","model":"test"}}),
            Vec::new(),
        )
        .unwrap();
    session
        .append(
            &mut lock(&session.inner),
            "turn.start",
            "turn_start",
            json!({"id":"t"}),
            AppendClass::Normal,
        )
        .unwrap();
    for _ in 0..ev_protocol::THINKING_TURN_SEGMENTS + 100 {
        session.progress(Progress::Reasoning("evidence".into()));
        session.progress(Progress::Text("answer".into()));
    }
    session
        .record(json!({"role":"assistant","text":"answer"}))
        .unwrap();
    let events = session.events();
    let ends = events
        .iter()
        .filter(|e| e["type"] == "thinking" && e["thinking"]["op"] == "end")
        .collect::<Vec<_>>();
    assert_eq!(ends.len(), ev_protocol::THINKING_TURN_SEGMENTS);
    assert_eq!(ends.last().unwrap()["thinking"]["truncated"], true);
    assert!(lock(&session.inner).broken.is_none());
    session
        .end_turn(&mut lock(&session.inner), Usage::default(), None, false)
        .unwrap();
    assert!(lock(&session.inner).state.turn.is_none());
    assert_eq!(
        lock(&session.inner).state.view.thinking_budget.segments,
        ev_protocol::THINKING_TURN_SEGMENTS
    );
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn retry_resets_partial_text_and_interrupts_reasoning() {
    let root = std::env::temp_dir().join(format!("ev-retry-{}", new_id()));
    let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
    let session = manager
        .create_raw(
            json!({"id":new_id(),"cwd":root,"settings":{"provider":"codex","model":"test"}}),
            Vec::new(),
        )
        .unwrap();
    session
        .append(
            &mut lock(&session.inner),
            "turn.start",
            "turn_start",
            json!({"id":"t"}),
            AppendClass::Normal,
        )
        .unwrap();
    let subscription = session.subscribe(0).unwrap();
    session.progress(Progress::Text("discard".into()));
    session.progress(Progress::Reasoning("interrupted reasoning".into()));
    session.progress(Progress::Retry {
        attempt: 2,
        delay: std::time::Duration::from_secs(2),
        error: "provider overloaded [request ID: req-123]".into(),
        limit: Some(5),
        reason: ev_protocol::RetryReason::Overloaded,
    });
    assert_eq!(lock(&session.inner).partial, "");
    assert!(lock(&session.inner).state.view.thinking.is_none());
    let reset = subscription
        .receiver
        .try_iter()
        .find(|e| e["type"] == "live")
        .unwrap();
    assert_eq!(reset["live"]["text"], "");
    let announced = &reset["live"]["status"]["provider_retry"];
    assert!(announced["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(announced["delay_ms"], 2000);
    assert_eq!(announced["limit"], 5);
    assert_eq!(
        reset["live"]["lineage"],
        subscription.live["live"]["lineage"]
    );
    assert!(
        reset["live"]["status"]["activity"]
            .as_str()
            .unwrap()
            .contains("attempt 2,")
    );
    let late = session.subscribe(0).unwrap();
    let retry = &late.live["live"]["status"]["provider_retry"];
    assert_eq!(retry["id"], announced["id"]);
    assert_eq!(retry["attempt"], 2);
    assert_eq!(retry["reason"], "overloaded");
    assert!(
        retry["delay_ms"]
            .as_u64()
            .is_some_and(|delay| delay > 0 && delay <= 2000)
    );
    let events = session.events();
    assert!(events.iter().any(|e| e["thinking"]["interrupted"] == true));
    session.progress(Progress::Text("replacement".into()));
    assert_eq!(lock(&session.inner).partial, "replacement");
    assert!(session.subscribe(0).unwrap().live["live"]["status"]["provider_retry"].is_null());
    // a full subscriber must reconnect rather than miss the offset reset.
    for _ in 0..1024 {
        session.broadcast(
            &mut lock(&session.inner),
            frame("status", "status", json!({"activity":"busy"})),
        );
    }
    session.progress(Progress::Retry {
        attempt: 3,
        delay: std::time::Duration::from_secs(4),
        error: "overloaded".into(),
        limit: Some(5),
        reason: ev_protocol::RetryReason::Overloaded,
    });
    assert!(lock(&session.subscribers).senders.is_empty());
    let reattached = session.subscribe(0).unwrap();
    assert_eq!(reattached.live["live"]["text"], "");
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn thinking_capacity_refusal_repairs_partial_answer_and_reopens() {
    let root = std::env::temp_dir().join(format!("ev-thinking-capacity-{}", new_id()));
    let id = new_id();
    let config = crate::Config::new(root.join("sessions"));
    let manager = crate::Manager::open(config.clone()).unwrap();
    let session = manager
        .create_raw(
            json!({"id":id,"cwd":root,"settings":{"provider":"codex","model":"test"}}),
            Vec::new(),
        )
        .unwrap();
    session
        .append(
            &mut lock(&session.inner),
            "turn.start",
            "turn_start",
            json!({"id":"t"}),
            AppendClass::Normal,
        )
        .unwrap();
    session.progress(Progress::Text("prefix".into()));
    session.progress(Progress::Reasoning("evidence".into()));
    // exercise the same capacity gate without writing 64 MiB of filler.
    lock(&session.inner).journal.size = crate::journal::MAX_LOG_BYTES;
    // a window later the text is due, and its record is refused.
    session.reasoning("refused", Instant::now() + THINKING_WINDOW);
    assert!(lock(&session.inner).broken.is_some());
    session.repair_storage(&mut lock(&session.inner)).unwrap();
    assert!(lock(&session.inner).state.turn.is_none());
    assert!(lock(&session.inner).state.view.thinking.is_none());
    assert!(
        session
            .events()
            .iter()
            .any(|e| e["message"]["text"] == "prefix")
    );
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = crate::Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    assert!(lock(&session.inner).state.turn.is_none());
    assert!(lock(&session.inner).state.view.thinking.is_none());
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn thinking_end_uses_finalization_headroom_without_runtime_clock() {
    let root = std::env::temp_dir().join(format!("ev-thinking-headroom-{}", new_id()));
    let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
    let session = manager
        .create_raw(
            json!({"id":new_id(),"cwd":root,"settings":{"provider":"codex","model":"test"}}),
            Vec::new(),
        )
        .unwrap();
    session
        .append(
            &mut lock(&session.inner),
            "turn.start",
            "turn_start",
            json!({"id":"t"}),
            AppendClass::Normal,
        )
        .unwrap();
    session.progress(Progress::Reasoning("evidence".into()));
    {
        let mut owner = lock(&session.inner);
        owner.journal.size = crate::journal::MAX_LOG_BYTES;
        owner.thinking = None;
    }
    session.finish_thinking(false).unwrap();
    let events = session.events();
    let end = &events.last().unwrap()["thinking"];
    assert_eq!(end["interrupted"], true);
    assert!(end["duration_ms"].is_null());
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_thinking_end_retains_identity_for_storage_repair() {
    let root = std::env::temp_dir().join(format!("ev-thinking-repair-{}", new_id()));
    let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
    let session = manager
        .create_raw(
            json!({"id":new_id(),"cwd":root,"settings":{"provider":"codex","model":"test"}}),
            Vec::new(),
        )
        .unwrap();
    session
        .append(
            &mut lock(&session.inner),
            "turn.start",
            "turn_start",
            json!({"id":"t"}),
            AppendClass::Normal,
        )
        .unwrap();
    session.progress(Progress::Text("prefix".into()));
    session.progress(Progress::Reasoning("evidence".into()));
    lock(&session.inner).journal.fail_next_sync();
    assert!(session.finish_thinking(false).is_err());
    assert!(lock(&session.inner).thinking.is_some());
    session.repair_storage(&mut lock(&session.inner)).unwrap();
    assert!(lock(&session.inner).state.turn.is_none());
    assert!(lock(&session.inner).thinking.is_none());
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| e["type"] == "thinking" && e["thinking"]["op"] == "end")
            .count(),
        1
    );
    assert!(
        session
            .events()
            .iter()
            .any(|e| e["message"]["text"] == "prefix")
    );
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn thinking_lifecycle_is_durable_bounded_and_excluded_from_context() {
    let root = std::env::temp_dir().join(format!("ev-thinking-{}", new_id()));
    let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
    let session = manager
        .create_raw(
            json!({"id":new_id(),"cwd":root,"settings":{"provider":"codex","model":"test"}}),
            Vec::new(),
        )
        .unwrap();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    session.progress(Progress::Reasoning(" \n".into()));
    session.progress(Progress::Reasoning("readable reasoning".into()));
    session.progress(Progress::Text("answer".into()));
    session
        .record(json!({"role":"assistant","text":"answer"}))
        .unwrap();
    let events = session.events();
    let thinking = events
        .iter()
        .filter(|e| e["type"] == "thinking")
        .collect::<Vec<_>>();
    assert_eq!(thinking.len(), 3);
    assert_eq!(thinking[0]["thinking"]["delta"], " \n");
    assert_eq!(
        thinking[0]["thinking"]["segment"],
        thinking[2]["thinking"]["segment"]
    );
    assert_eq!(thinking[2]["thinking"]["op"], "end");
    assert!(thinking[2]["thinking"]["duration_ms"].is_u64());
    let owner = lock(&session.inner);
    assert_eq!(owner.state.message_records.len(), 1);
    assert!(!format!("{:?}", owner.state.message_records).contains("readable reasoning"));
    drop(owner);
    session.progress(Progress::Reasoning(
        "界".repeat(ev_protocol::THINKING_BYTES),
    ));
    session.finish_thinking(false).unwrap();
    let events = session.events();
    let end = &events.last().unwrap()["thinking"];
    assert_eq!(end["truncated"], true);
    assert!(lock(&session.inner).broken.is_none());
    let decoded = events
        .iter()
        .map(|v| serde_json::from_value::<ev_protocol::Event>(v.clone()).unwrap())
        .collect::<Vec<_>>();
    let t = ev_protocol::Transcript::from_events(&decoded);
    assert!(
        t.entries
            .iter()
            .all(|e| !matches!(e, ev_protocol::Entry::Note(ev_protocol::Note::Error(_))))
    );
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn reopened_thinking_segment_is_interrupted_without_invented_duration() {
    let root = std::env::temp_dir().join(format!("ev-thinking-reopen-{}", new_id()));
    let id = new_id();
    let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
    let session = manager
        .create_raw(
            json!({"id":id,"cwd":root,"settings":{"provider":"codex","model":"test"}}),
            Vec::new(),
        )
        .unwrap();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    session.progress(Progress::Reasoning("unfinished readable evidence".into()));
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
    let session = manager.get(&id).unwrap();
    let events = session
        .events()
        .iter()
        .map(|e| serde_json::from_value::<ev_protocol::Event>(e.clone()).unwrap())
        .collect::<Vec<_>>();
    let transcript = ev_protocol::Transcript::from_events(&events);
    let turn = transcript.turns().next().unwrap();
    assert!(turn.end.is_some());
    assert!(matches!(
        &turn.items[0],
        ev_protocol::Item::Thinking {
            interrupted: true,
            duration_ms: None,
            ..
        }
    ));
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn thinking_append_failure_latches_and_fences_recording() {
    let root = std::env::temp_dir().join(format!("ev-thinking-error-{}", new_id()));
    let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
    let session = manager
        .create_raw(
            json!({"id":new_id(),"cwd":root,"settings":{"provider":"codex","model":"test"}}),
            Vec::new(),
        )
        .unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
        owner.cancel = Some(cancel.clone());
        owner.journal.fail_next_sync();
    }
    session.progress(Progress::Reasoning("reasoning".into()));
    assert!(cancel.load(Ordering::Acquire));
    assert!(lock(&session.inner).broken.is_some());
    assert!(session.record(json!({"role":"assistant","tool_calls":[{"id":"unsafe","name":"shell","arguments":{}}]})).is_err());
    lock(&session.inner).cancel = None;
    let _ = manager.shutdown();
    std::fs::remove_dir_all(root).unwrap();
}
