//! A first replay folded away from the drawing thread leaves the view as
//! folding it there does.

use super::following::{Fold, Prefolder, prefold};
use super::*;
use ev_client::Signal;

fn view(cx: &mut Context<SessionView>) -> SessionView {
    crate::session::test_view("test", "s", cx)
}

fn fixture(name: &str) -> Vec<ev_protocol::Event> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn fixtures() -> Vec<(String, Vec<ev_protocol::Event>)> {
    let dir = format!(
        "{}/../ev-protocol/tests/fixtures",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| {
            std::path::Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let events = fixture(&name);
            (name, events)
        })
        .collect()
}

/// A replay as a follow delivers it: connected, the log with an
/// unreadable line in its middle, and the live frame.
fn replay(events: &[ev_protocol::Event]) -> Vec<Followed> {
    let mut batch = vec![Followed::Signal(Signal::Connected)];
    let middle = events.len() / 2;
    for (i, e) in events.iter().enumerate() {
        if i == middle {
            let seq = events.get(i).map_or(1, |e| e.seq);
            batch.push(Followed::Signal(Signal::Unreadable(seq, "bad line".into())));
        }
        batch.push(Followed::Signal(Signal::Event(Box::new(e.clone()))));
    }
    let seq = events.last().map_or(0, |e| e.seq) + 1;
    let live = serde_json::json!({
        "type": "live", "seq": seq, "time": "2026-10-18T12:00:00Z",
        "live": {"controller": "terminal", "status": {"activity": "idle"}}
    });
    batch.push(Followed::Signal(Signal::Event(Box::new(
        serde_json::from_value(live).unwrap(),
    ))));
    batch
}

/// What applying a batch leaves in the view, beyond its rows and its
/// transcript, which compares whole.
fn state(view: &SessionView) -> String {
    let keys = |set: &rustc_hash::FxHashSet<Key>| {
        let mut keys: Vec<_> = set.iter().map(|k| (k.call, k.entry, k.item)).collect();
        keys.sort_unstable();
        keys
    };
    format!(
        "label {:?}\nactivity {:?} compaction {:?} replayed {} controller {:?}\nopen {:?}\nconnection {:?}\nauto {:?} preview {:?} full {:?}",
        view.label,
        view.activity,
        view.compaction,
        view.replayed,
        view.steering.controller,
        {
            let mut open: Vec<_> = view.folds.open.iter().copied().collect();
            open.sort_unstable();
            open
        },
        view.connection,
        keys(&view.folds.auto_full),
        keys(&view.folds.preview),
        keys(&view.folds.full),
    )
}

#[test]
fn prefolded_replays_leave_the_view_as_folding_here_does() {
    let mut cx = ev_gui::TestAppContext::single();
    for (name, events) in fixtures() {
        let here = cx.new(|cx| {
            let mut view = view(cx);
            view.apply_with(replay(&events), Fold::Here, cx);
            view
        });
        let away = cx.new(|cx| {
            let mut view = view(cx);
            view.apply_prefolded(prefold(replay(&events)), cx);
            view
        });
        let (here_transcript, here) =
            here.read_with(&cx, |view, _| (view.transcript.clone(), state(view)));
        let (away_transcript, away) =
            away.read_with(&cx, |view, _| (view.transcript.clone(), state(view)));
        assert!(
            here_transcript == away_transcript,
            "{name}: transcripts differ"
        );
        assert!(
            !here_transcript.entries.is_empty() || events.is_empty(),
            "{name}"
        );
        assert_same(&here, &away, &name);
    }
}

#[test]
fn a_long_first_replay_folds_away_and_later_batches_follow_in_order() {
    let mut cx = ev_gui::TestAppContext::single();
    let recorded = fixture("multiturn.jsonl");
    // enough copies to fold away; each keeps its own sequence numbers.
    let mut long = Vec::new();
    while long.len() < 2 * following::PREFOLD_FROM {
        for e in &recorded {
            let mut copy = e.clone();
            copy.seq = long.len() as u64 + 1;
            long.push(copy);
        }
    }
    let (replayed, after) = long.split_at(long.len() - 3);
    // the live frame is not in the log; later events go on from it.
    let later = || -> Vec<Followed> {
        (replayed.len() as u64 + 1..)
            .zip(after)
            .map(|(seq, e)| {
                let mut e = e.clone();
                e.seq = seq;
                Followed::Signal(Signal::Event(Box::new(e)))
            })
            .collect()
    };
    let here = cx.new(|cx| {
        let mut view = view(cx);
        view.apply_with(replay(replayed), Fold::Here, cx);
        view.apply_with(later(), Fold::Here, cx);
        view
    });
    let away = cx.new(|cx| {
        let mut view = view(cx);
        view.apply(replay(replayed), cx);
        assert!(view.transcript.entries.is_empty(), "folds away");
        view.apply(later(), cx);
        view
    });
    cx.run_until_parked();
    let (here_transcript, here) =
        here.read_with(&cx, |view, _| (view.transcript.clone(), state(view)));
    let (away_transcript, away) = away.read_with(&cx, |view, _| {
        assert!(view.prefolding.is_none());
        (view.transcript.clone(), state(view))
    });
    assert!(
        here_transcript == away_transcript,
        "long: transcripts differ"
    );
    assert_eq!(here_transcript.state.last_seq, long.len() as u64);
    assert_same(&here, &away, "long");
}

#[test]
fn replays_folded_as_they_arrive_leave_the_view_as_folding_here_does() {
    let mut cx = ev_gui::TestAppContext::single();
    for (name, events) in fixtures() {
        let (replayed, after) = events.split_at(events.len() - events.len().min(2));
        // the replay handed over whole, with what came after it.
        let batch = |replay: Vec<Followed>| {
            let mut batch = vec![Followed::Replay(replay)];
            batch.extend((replayed.len() as u64 + 1..).zip(after).map(|(seq, e)| {
                let mut e = e.clone();
                e.seq = seq;
                Followed::Signal(Signal::Event(Box::new(e)))
            }));
            batch
        };
        let here = cx.new(|cx| {
            let mut view = view(cx);
            let batch = Followed::flatten(batch(replay(replayed)));
            view.apply_with(batch, Fold::Here, cx);
            view
        });
        let away = cx.new(|cx| {
            let mut view = view(cx);
            // the follow's thread moves what the fold takes of each event.
            let mut folder = Prefolder::default();
            let rest = replay(replayed)
                .into_iter()
                .map(|message| folder.push_owned(message))
                .collect();
            view.apply_replay(batch(rest), folder.finish(), cx);
            view
        });
        cx.run_until_parked();
        let (here_transcript, here) =
            here.read_with(&cx, |view, _| (view.transcript.clone(), state(view)));
        let (away_transcript, away) =
            away.read_with(&cx, |view, _| (view.transcript.clone(), state(view)));
        assert!(
            here_transcript == away_transcript,
            "{name}: transcripts differ"
        );
        assert_same(&here, &away, &name);
    }
}

/// A closed session's stream stops with no live frame; every row of its
/// replay shows all the same, on a view a reconnect's reset laid out too.
#[test]
fn a_replay_with_no_live_frame_lays_out_as_folding_here_does() {
    let mut cx = ev_gui::TestAppContext::single();
    for (name, events) in fixtures() {
        let stopped = || {
            let mut replay = replay(&events);
            replay.pop();
            replay
        };
        let here = cx.new(|cx| {
            let mut view = view(cx);
            view.apply(vec![Followed::Signal(Signal::Reset)], cx);
            let mut batch = stopped();
            batch.push(Followed::Ended(None));
            view.apply_with(batch, Fold::Here, cx);
            view
        });
        let away = cx.new(|cx| {
            let mut view = view(cx);
            view.apply(vec![Followed::Signal(Signal::Reset)], cx);
            let mut folder = Prefolder::default();
            let rest = stopped()
                .into_iter()
                .map(|message| folder.push_owned(message))
                .collect();
            let batch = vec![Followed::Replay(rest), Followed::Ended(None)];
            view.apply_replay(batch, folder.finish(), cx);
            view
        });
        cx.run_until_parked();
        let here = here.read_with(&cx, |view, _| view.rows.clone());
        let away = away.read_with(&cx, |view, _| view.rows.clone());
        assert_eq!(here, away, "{name}");
    }
}

/// A moved endpoint's follow replays the whole log, whatever the view
/// held or was folding away when the follow changed.
#[test]
fn a_new_follow_keeps_the_text_of_its_replay() {
    let mut cx = ev_gui::TestAppContext::single();
    let recorded = fixture("multiturn.jsonl");
    let mut events = Vec::new();
    while events.len() < 2 * following::PREFOLD_FROM {
        for e in &recorded {
            let mut copy = e.clone();
            copy.seq = events.len() as u64 + 1;
            events.push(copy);
        }
    }
    let answers = |view: &SessionView| -> Vec<String> {
        (view.transcript.entries.iter())
            .filter_map(|entry| match entry {
                ev_protocol::Entry::Turn(turn) => Some(&turn.items),
                _ => None,
            })
            .flatten()
            .filter_map(|item| match item {
                ev_protocol::Item::Assistant { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };
    let here = cx.new(|cx| {
        let mut view = view(cx);
        view.apply_with(vec![Followed::Signal(Signal::Reset)], Fold::Here, cx);
        view.apply_with(replay(&events), Fold::Here, cx);
        view
    });
    let (here_transcript, here_answers, here) = here.read_with(&cx, |view, _| {
        (view.transcript.clone(), answers(view), state(view))
    });
    assert!(here_answers.iter().any(|text| !text.is_empty()));
    for folding_away in [true, false] {
        let view = cx.new(|cx| {
            let mut view = view(cx);
            if folding_away {
                view.apply(replay(&events), cx);
                assert!(view.prefolding.is_some());
            } else {
                view.apply_with(replay(&events), Fold::Here, cx);
                assert!(view.replayed);
            }
            let moved = ev_client::Endpoint::Socket("/moved/s".into());
            view.refresh_client(&ev_client::Client::new(moved, "test"), cx);
            // the test hands over what the new follow would.
            view.follow_task = Task::ready(());
            let mut folder = Prefolder::default();
            let rest = replay(&events)
                .into_iter()
                .map(|message| folder.push_owned(message))
                .collect();
            view.apply_replay(vec![Followed::Replay(rest)], folder.finish(), cx);
            view
        });
        cx.run_until_parked();
        let (transcript, away_answers, away) = view.read_with(&cx, |view, _| {
            assert!(view.prefolding.is_none());
            (view.transcript.clone(), answers(view), state(view))
        });
        assert_eq!(here_answers, away_answers, "folding away: {folding_away}");
        assert!(
            here_transcript == transcript,
            "folding away: {folding_away}"
        );
        assert_same(&here, &away, "new follow");
    }
}

/// A voice line can land while the first replay is on its way. The replay
/// is the whole log, so its fold takes the view; a line only this client
/// has heard shows again once the log records it.
#[test]
fn a_line_spoken_before_the_first_replay_yields_to_the_log() {
    let mut cx = ev_gui::TestAppContext::single();
    let events = fixture("multiturn.jsonl");
    let here = cx.new(|cx| {
        let mut view = view(cx);
        view.apply_with(replay(&events), Fold::Here, cx);
        view
    });
    let (here_transcript, here_rows, here) = here.read_with(&cx, |view, _| {
        (view.transcript.clone(), view.rows.clone(), state(view))
    });
    let line = "spoken while replaying";
    let voiced = |view: &SessionView| {
        (view.transcript.entries.iter()).any(|entry| {
            matches!(entry, ev_protocol::Entry::Note(ev_protocol::Note::Voice { voice, .. })
                if voice.text == line)
        })
    };
    cx.new(|cx| {
        let mut view = view(cx);
        let now = chrono::Utc::now().fixed_offset();
        view.transcript.spoken(now, "user", line);
        view.relayout(false);
        assert!(voiced(&view), "the line shows at once");
        let mut folder = Prefolder::default();
        let rest = replay(&events)
            .into_iter()
            .map(|message| folder.push_owned(message))
            .collect();
        view.apply_replay(vec![Followed::Replay(rest)], folder.finish(), cx);
        assert!(view.transcript == here_transcript, "the log's text");
        assert_eq!(view.rows, here_rows);
        assert_same(&here, &state(&view), "spoken before replay");
        let recorded = serde_json::json!({
            "type": "voice", "seq": view.transcript.state.last_seq + 1,
            "time": "2026-10-18T12:00:00Z",
            "voice": {"action": "utterance", "role": "user", "text": line}
        });
        let recorded = Box::new(serde_json::from_value(recorded).unwrap());
        view.apply(vec![Followed::Signal(Signal::Event(recorded))], cx);
        assert!(voiced(&view), "the log's record shows the line");
        view
    });
}

/// Fails at the first difference, with a little of each side around it.
fn assert_same(here: &str, away: &str, name: &str) {
    if let Some(at) = here.bytes().zip(away.bytes()).position(|(a, b)| a != b) {
        let from = at.saturating_sub(300);
        let near = |s: &str| {
            s.get(from..(at + 300).min(s.len()))
                .unwrap_or("")
                .to_string()
        };
        panic!(
            "{name} differs at {at}:\nhere: {}\naway: {}",
            near(here),
            near(away)
        );
    }
    assert_eq!(here.len(), away.len(), "{name}");
}

#[test]
fn whole_replay_preserves_latest_answer_defaults_and_live_collapse() {
    use serde_json::json;
    let mut cx = ev_gui::TestAppContext::single();
    let event = |mut raw: serde_json::Value, seq: u64| {
        raw["seq"] = seq.into();
        raw["time"] = "2026-10-25T00:00:00Z".into();
        Followed::Signal(Signal::Event(Box::new(
            serde_json::from_value(raw).unwrap(),
        )))
    };
    let count = following::PREFOLD_FROM + 8;
    let replay = || {
        let mut replay = vec![
            event(json!({"type":"session","session":{"id":"s","cwd":"/w"}}), 1),
            event(json!({"type":"turn.start","turn_start":{"id":"old"}}), 2),
        ];
        for n in 0..count {
            replay.push(event(
            json!({"type":"message","message":{"role":"assistant","text":if n + 1 == count { "large answer paragraph.\n\n".repeat(13000) } else { format!("answer {n}") }}}),
            n as u64 + 3,
        ));
        }
        replay.push(event(
            json!({"type":"turn.end","turn_end":{"id":"old","status":"done"}}),
            count as u64 + 3,
        ));
        replay.push(event(json!({"type":"live","live":{}}), 0));
        replay
    };
    let here = cx.new(|cx| {
        let mut view = view(cx);
        view.apply_with(replay(), Fold::Here, cx);
        view
    });
    let away = cx.new(|cx| {
        let mut view = view(cx);
        view.apply(vec![Followed::Replay(replay())], cx);
        assert!(view.prefolding.is_some());
        view
    });
    let owned = cx.new(|cx| {
        let mut view = view(cx);
        let mut folder = Prefolder::default();
        let rest = replay()
            .into_iter()
            .map(|message| folder.push_owned(message))
            .collect();
        view.apply_replay(vec![Followed::Replay(rest)], folder.finish(), cx);
        view
    });
    let first_live = || {
        vec![
            event(
                json!({"type":"turn.start","turn_start":{"id":"next"}}),
                count as u64 + 4,
            ),
            event(
                json!({"type":"text","text":{"turn":"next","offset":0,"delta":"stream"}}),
                0,
            ),
        ]
    };
    here.update(&mut cx, |view, cx| view.apply(first_live(), cx));
    away.update(&mut cx, |view, cx| view.apply(first_live(), cx));
    owned.update(&mut cx, |view, cx| view.apply(first_live(), cx));
    cx.run_until_parked();
    for entity in [&here, &away, &owned] {
        entity.update(&mut cx, |view, cx| {
            assert!(view.prefolding.is_none());
            assert!(!view.folds.text_full(Key::top(0, 0)));
            assert!(view.folds.text_full(Key::top(0, count - 1)));
            assert!(view.folds.text_full(Key::top(1, 0)));
            view.toggle_full(Key::top(1, 0), cx);
            view.apply(vec![
                event(json!({"type":"text","text":{"turn":"next","offset":6,"delta":" done"}}), 0),
                event(json!({"type":"message","message":{"role":"assistant","text":"stream done"}}), count as u64 + 5),
                event(json!({"type":"turn.end","turn_end":{"id":"next","status":"done"}}), count as u64 + 6),
            ], cx);
            assert!(view.folds.text_full(Key::top(1, 0)));
            assert!(view.folds.text_full(Key::top(0, count - 1)));
        });
    }
    let (here_folds, here_state) = here.read_with(&cx, |view, _| (view.folds.clone(), state(view)));
    let (away_folds, away_state) = away.read_with(&cx, |view, _| (view.folds.clone(), state(view)));
    assert_eq!(here_folds, away_folds);
    let (owned_folds, owned_state) =
        owned.read_with(&cx, |view, _| (view.folds.clone(), state(view)));
    assert_eq!(here_folds, owned_folds);
    assert_same(&here_state, &owned_state, "owned whole replay");
    assert_same(&here_state, &away_state, "whole replay");
}
