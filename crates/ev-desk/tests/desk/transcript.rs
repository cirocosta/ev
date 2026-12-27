//! The Transcript view: a turn's Context control opens it on what that
//! turn's first request had, and its lines are the journal's.

#[cfg(target_os = "macos")]
#[path = "transcript/lead.rs"]
mod lead;

use crate::common;

use common::Rig;
use ev_desk::chrome::transcript::{Lens, Page};
use ev_desk::feed::hit::Hit;
use ev_live::RowBody;
use ev_ui::Click;
use ev_ui::surface::SurfaceHit;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn journal() -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    // the whole first turn: its Context control is on its last line
    named(&text.lines().take(17).collect::<Vec<_>>().join("\n"))
}

/// The journal with what every session of today records: its identity, and
/// the request behind each reply.
fn named(journal: &str) -> String {
    journal
        .replacen(
            r#""type":"session","session":{"#,
            r#""type":"session","session":{"incarnation":"life","#,
            1,
        )
        .replace(
            r#""role":"assistant","#,
            r#""role":"assistant","call":{"start":"2026-10-18T10:00:00Z","model":"m","usage":{"input_tokens":100,"output_tokens":5}},"#,
        )
}

fn click_context(rig: &mut Rig) {
    // record-backed fixtures return before their journal has arrived.
    rig.settle("the Context control's turn end", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .any(|row| matches!(&*row.body, RowBody::TurnEnd(_)))
        })
    });
    let (index, id) = {
        let feed = rig.desk().feed().expect("feed");
        let rows = feed.snapshot().rows.clone();
        let at = (0..rows.len())
            .find(|&i| {
                rows.get(i)
                    .is_some_and(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
            })
            .expect("a turn end");
        (at, rows.get(at).expect("row").id.0)
    };
    let click = Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Context.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    rig.nudge();
}

/// Pumps until a node with `label` is on screen.
pub(super) fn await_label(rig: &mut Rig, label: &str) {
    let started = std::time::Instant::now();
    while rig.center_of(label).is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the window never showed {label:?}"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Waits until the page has the whole journal, and gives the frame it shows.
fn read(rig: &mut Rig) {
    rig.settle("the page has every line", |desk| desk.transcript_loaded());
    rig.nudge();
}

fn page(rig: &mut Rig) -> &Page {
    rig.desk().views().transcript().expect("a Transcript page")
}

/// The turn whose request the page shows.
fn turn_shown(rig: &mut Rig) -> Option<u32> {
    let page = page(rig);
    Some(page.journal().requests()[page.request()?].turn)
}

#[test]
fn the_message_menu_opens_and_retargets_the_exact_journal_message() {
    // Two answers in one turn, and a turn end: none is interchangeable.
    let journal = common::journal(&[("prompt\n\ncontinued prompt", "first answer")])
        .replace(r#""seq":6"#, r#""seq":7"#)
        .lines()
        .flat_map(|line| {
            let extra = line
                .replace("first answer", "second answer\\n\\ncontinued answer")
                .replace(r#""seq":5"#, r#""seq":6"#);
            [
                Some(line.to_owned()),
                line.contains("first answer").then_some(extra),
            ]
            .into_iter()
            .flatten()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut rig = Rig::with_journal(&journal);
    let mut shown = None;
    for (text, seq) in [
        ("continued prompt", 4),
        ("first answer", 5),
        ("continued answer", 6),
    ] {
        click_answer(&mut rig, text);
        read(&mut rig);
        assert_eq!(page(&mut rig).lens(), Lens::Journal);
        assert_eq!(page(&mut rig).picked(), Some(seq));
        let current = rig.desk().views().shown.expect("shown Transcript");
        assert_eq!(*shown.get_or_insert(current), current);
        assert_eq!(rig.desk().views().len(), 1);
        rig.desk().activate_tab(0);
        rig.nudge();
    }
}

#[test]
fn an_attachment_only_prompt_selects_its_message_not_the_turn_cut() {
    let text = common::journal(&[("", "done")]);
    let mut records: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    records[3]["message"]["attachments"] = serde_json::json!([{"name":"notes.txt", "mime":"text/plain", "size":100, "ref":"a".repeat(64)}]);
    let text = records
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let mut rig = Rig::with_journal(&text);
    let feed = rig.desk().feed().unwrap();
    let id = feed
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Attachments(_)))
        .unwrap()
        .id
        .0;
    let row = feed
        .view()
        .surface()
        .shown_rows()
        .find(|r| r.id == id)
        .unwrap();
    let label = row.chunk.unwrap().texts().last().unwrap();
    let at = (
        row.rect.x + label.origin.x + 1.0,
        row.rect.y + label.origin.y + 2.0,
    );
    rig.right_click(at.0, at.1);
    rig.click_label("Show in Transcript");
    read(&mut rig);
    assert_eq!(page(&mut rig).picked(), Some(4));
}

fn click_answer(rig: &mut Rig, text: &str) {
    let row = rig
        .desk()
        .feed()
        .expect("conversation")
        .snapshot()
        .rows
        .iter()
        .find(|row| matches!(&*row.body, RowBody::Text(block) if &*block.text == text))
        .expect("message block")
        .id
        .0;
    rig.message_menu(row);
    rig.click_label("Show in Transcript");
}

#[test]
fn the_context_control_opens_what_the_turns_first_request_had() {
    let mut rig = Rig::with_journal(&journal());
    assert!(rig.center_of("Transcript").is_none(), "no view before");
    click_context(&mut rig);
    await_label(&mut rig, "Transcript");
    read(&mut rig);
    assert_eq!(page(&mut rig).lens(), Lens::Context);
    assert_eq!(turn_shown(&mut rig), Some(1));
    for label in ["Request 1 of 4", "Conversation", "You"] {
        assert!(rig.center_of(label).is_some(), "{label:?} shows");
    }
}

/// The fills of the header's choices and of the rows under them line up:
/// a row's words are its padding inside its fill.
#[test]
fn a_segmented_choice_starts_where_the_rows_fills_do() {
    let mut rig = Rig::with_journal(&journal());
    click_context(&mut rig);
    await_label(&mut rig, "Transcript");
    read(&mut rig);
    let x = |rig: &Rig, label: &str| rig.rect_of(label).expect(label).0;
    let fill = x(&rig, "Conversation") - ev_desk::theme::space::S8;
    assert!((x(&rig, "Context") - fill).abs() < 0.5, "{fill}");
    rig.click_label("Journal");
    rig.nudge();
    assert!((x(&rig, "All") - fill).abs() < 0.5, "{fill}");
}

#[test]
fn a_session_with_no_identity_says_why_there_are_no_lines() {
    let mut rig = Rig::with_journal(&journal().replacen(r#""incarnation":"life","#, "", 1));
    let key = rig.desk().active_key().cloned().expect("the session");
    rig.desk().open_transcript(&key, None);
    await_label(
        &mut rig,
        "Could not read the journal: an earlier version of ev recorded this session",
    );
}

#[test]
fn an_unreachable_sessions_transcript_says_why_and_loads_on_reconnect() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    let key = rig.desk().active_key().cloned().unwrap();
    bus.retire_follow();
    bus.connection(false);
    rig.settle("the session lost its route", |desk| {
        let snap = desk.tabs().active_tab().unwrap().data.slot().load();
        matches!(snap.status, ev_live::Status::Lost(_)) && snap.transcript_owner().is_none()
    });
    rig.desk().open_transcript(&key, None);
    rig.nudge();
    assert!(
        shows(&rig, "Could not read the journal: connection refused"),
        "the transcript should show the session's connection error"
    );
    bus.connection(true);
    read(&mut rig);
}

#[test]
fn a_transcript_read_to_its_end_stays_as_it_is_when_the_session_is_lost() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    let key = rig.desk().active_key().cloned().unwrap();
    rig.desk().open_transcript(&key, None);
    read(&mut rig);
    bus.retire_follow();
    bus.connection(false);
    rig.settle("the session lost its route", |desk| {
        let snap = desk.tabs().active_tab().unwrap().data.slot().load();
        matches!(snap.status, ev_live::Status::Lost(_)) && snap.transcript_owner().is_none()
    });
    rig.nudge();
    assert!(!shows(
        &rig,
        "Could not read the journal: connection refused"
    ));
}

#[test]
fn asking_again_retargets_the_one_view_and_closing_the_conversation_closes_it() {
    let mut rig = Rig::with_journal(&journal());
    click_context(&mut rig);
    read(&mut rig);
    let shown = rig
        .desk()
        .views()
        .shown
        .expect("the Transcript is on screen");
    // back to the conversation, and the control again: the same view
    rig.desk().activate_tab(0);
    rig.nudge();
    click_context(&mut rig);
    read(&mut rig);
    assert_eq!(rig.desk().views().shown, Some(shown));
    assert_eq!(rig.desk().views().len(), 1, "one Transcript per session");
    // it is the session's own: it goes with the conversation
    rig.desk().close_tab(0);
    rig.pump();
    assert!(rig.desk().views().is_empty());
}

#[test]
fn the_keyboard_walks_the_lines_and_the_requests_and_goes_back() {
    use ev_host::{Key, Modifiers, code};
    let mut rig = Rig::with_journal(&journal());
    let key = rig.desk().active_key().cloned().expect("the session");
    rig.desk().open_transcript(&key, None);
    rig.nudge();
    read(&mut rig);
    let last = page(&mut rig).journal().last_seq();
    assert_eq!(page(&mut rig).lens(), Lens::Journal);
    assert_eq!(page(&mut rig).picked(), Some(last), "the newest line first");
    assert_eq!(page(&mut rig).request(), Some(3), "and the last request");
    let press = |rig: &mut Rig, key, code| {
        rig.key(key, Modifiers::NONE, code);
        rig.nudge();
    };
    press(&mut rig, Key::Up, code::ARROW_UP);
    assert_eq!(page(&mut rig).picked(), Some(last - 1));
    press(&mut rig, Key::Home, code::HOME);
    assert_eq!(page(&mut rig).picked(), Some(1));
    press(&mut rig, Key::End, code::END);
    assert_eq!(page(&mut rig).picked(), Some(last));
    for request in [2, 1, 0, 0] {
        press(&mut rig, Key::Left, code::ARROW_LEFT);
        assert_eq!(page(&mut rig).request(), Some(request));
    }
    press(&mut rig, Key::Right, code::ARROW_RIGHT);
    assert_eq!(page(&mut rig).request(), Some(1));
    press(&mut rig, Key::Escape, code::ESCAPE);
    assert!(rig.desk().views().shown.is_none(), "back to the feed");
    assert_eq!(rig.desk().views().len(), 1, "the view stays open");
}

#[test]
fn what_the_server_records_next_joins_an_open_page() {
    let (mut rig, bus) = Rig::with_bus(&journal());
    let key = rig.desk().active_key().cloned().expect("the session");
    rig.desk().open_transcript(&key, None);
    rig.nudge();
    read(&mut rig);
    let last = page(&mut rig).journal().last_seq();
    bus.append(&format!(
        r#"{{"seq":{},"time":"2026-10-18T10:20:00Z","type":"input","input":{{"id":"late","text":"one more thing","mode":"queue"}}}}"#,
        last + 1
    ));
    rig.settle("the new line is on the page", |desk| {
        desk.views()
            .transcript()
            .is_some_and(|page| page.journal().last_seq() == last + 1)
    });
    // the reader's line stays: a new one does not pull the page to it
    assert_eq!(page(&mut rig).picked(), Some(last));
}

#[test]
fn a_line_shows_its_row_in_the_conversation() {
    let mut rig = Rig::with_journal(&journal());
    click_context(&mut rig);
    read(&mut rig);
    rig.click_label("You");
    rig.nudge();
    rig.click_label("Show in conversation");
    rig.settle("the conversation shows", |desk| {
        desk.views().shown.is_none()
    });
    // the turn's own lines have no row, and the page offers none
    let key = rig.desk().active_key().cloned().expect("the session");
    rig.desk().open_transcript(&key, None);
    rig.nudge();
    read(&mut rig);
    rig.click_label("Journal");
    rig.nudge();
    assert_eq!(page(&mut rig).picked(), Some(17), "the end of a turn");
    assert!(rig.center_of("Show in conversation").is_none());
}

#[test]
fn restart_selects_the_restorable_tab_after_the_transcript() {
    use ev_desk::views::Body;
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    click_context(&mut rig);
    let prompt = rig.desk().views().shown.unwrap();
    rig.desk().open_file("/tmp/after-prompt.txt", 0);
    rig.nudge();
    rig.desk().show_view(prompt);
    rig.nudge();
    rig.desk().shutdown();
    drop(rig);
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    let desk = rig.desk();
    assert!(matches!(
        desk.views()
            .shown
            .and_then(|id| desk.views().get(id))
            .map(|view| &view.body),
        Some(Body::File(_))
    ));
    assert!(
        !desk
            .views()
            .iter()
            .any(|view| matches!(view.body, Body::Transcript(_)))
    );
    desk.shutdown();
}

#[test]
fn restart_selects_the_transcripts_owner_when_no_restorable_tab_follows() {
    use ev_host::{Key, Modifiers, code};
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    rig.desk().open_details_view();
    rig.nudge();
    rig.key(
        Key::Left,
        Modifiers::META | Modifiers::ALT | Modifiers::SHIFT,
        code::ARROW_LEFT,
    );
    rig.desk().activate_tab(0);
    rig.nudge();
    click_context(&mut rig);
    rig.desk().shutdown();
    drop(rig);
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    assert!(rig.desk().views().shown.is_none());
    assert_eq!(rig.desk().tabs().len(), 1);
    rig.desk().shutdown();
}

#[test]
fn restart_of_a_transcript_only_pane_focuses_its_owner_without_duplicating_it() {
    use ev_host::{Key, Modifiers, code};
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    click_context(&mut rig);
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    assert_eq!(rig.desk().panes().panes().len(), 2);
    rig.desk().shutdown();
    drop(rig);
    let (mut rig, _bus) = Rig::with_records(&journal(), dir.path());
    assert_eq!(rig.desk().tabs().len(), 1);
    assert!(rig.desk().views().is_empty());
    assert!(
        rig.desk()
            .panes()
            .panes()
            .iter()
            .all(|pane| pane.tabs().len() <= 1)
    );
    assert_eq!(rig.desk().panes().selected().count(), 1);
    rig.desk().shutdown();
}

#[test]
fn the_context_control_of_a_later_turn_opens_that_turns_context() {
    let text = std::fs::read_to_string(format!("{FIXTURES}/multiturn.jsonl")).expect("fixture");
    let mut rig = Rig::with_journal(&named(&text));
    rig.settle("three turn ends", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .filter(|row| matches!(&*row.body, RowBody::TurnEnd(_)))
                .count()
                == 3
        })
    });
    let (index, id, turn) = {
        let rows = rig.desk().feed().expect("feed").snapshot().rows.clone();
        let at = (0..rows.len())
            .rev()
            .find(|&i| {
                rows.get(i)
                    .is_some_and(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
            })
            .expect("the last turn end");
        let RowBody::TurnEnd(end) = &*rows.get(at).expect("row").body else {
            unreachable!()
        };
        // the end names the third turn's own row, wherever it is above
        let third = rows
            .iter()
            .filter(|r| matches!(&*r.body, RowBody::Turn(_)))
            .nth(2)
            .expect("a third turn");
        assert_eq!(end.turn, third.id);
        (at, rows.get(at).expect("row").id.0, end.turn)
    };
    rig.desk().feed_click(&Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Context.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    });
    rig.nudge();
    read(&mut rig);
    assert_eq!(turn_shown(&mut rig), Some(3), "{turn:?}");
}

#[test]
fn a_running_turns_prompt_carries_its_context_and_collapse_actions() {
    use common::screen::{self, rows_where};

    // the first nine records: the turn runs, it has no end yet
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    let running = text.lines().take(9).collect::<Vec<_>>().join("\n");
    let mut rig = Rig::with_journal(&named(&running));
    rig.settle("the prompt is in", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot().rows.iter().any(|row| {
                matches!(&*row.body, RowBody::Text(b) if b.role == ev_live::row::model::Role::User)
            })
        })
    });
    let turn = rows_where(&mut rig, |b| matches!(b, RowBody::Turn(_)))[0];
    let prompt = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Text(t) if t.role == ev_live::row::model::Role::User),
    )[0];
    assert_eq!(
        rows_where(&mut rig, |b| matches!(b, RowBody::TurnEnd(_))),
        []
    );
    rig.message_menu(prompt.1);
    rig.click_label("Collapse Turn");
    rig.nudge();
    let open = |rig: &mut Rig| rig.desk().feed().unwrap().fold_open(turn.0);
    assert_eq!(open(&mut rig), Some(false), "the turn folds to its line");
    // the folded line opens it again
    let line = screen::row(&mut rig, turn.1).expect("the folded turn").rect;
    rig.click(line.x + line.w / 2.0, line.y + line.h - 9.0);
    rig.nudge();
    assert_eq!(open(&mut rig), Some(true));
    rig.message_menu(prompt.1);
    rig.click_label("Show Turn Context");
    rig.nudge();
    read(&mut rig);
    assert_eq!(page(&mut rig).lens(), Lens::Context);
}

#[test]
fn a_delegated_message_says_so_under_the_pointer_and_opens_what_was_sent() {
    use common::screen::{self, rows_where};
    use ev_host::{Event, Pointer, PointerKind};

    let records = [
        r#"{"type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"type":"input","input":{"id":"typed","text":"typed","mode":"steer"}}"#,
        r#"{"type":"turn.start","turn_start":{"id":"t1"}}"#,
        r#"{"type":"message","message":{"role":"user","text":"typed","input":"typed"}}"#,
        r#"{"type":"message","message":{"role":"assistant","text":"Read."}}"#,
        r#"{"type":"voice","voice":{"action":"utterance","room":"r","generation":1,"utterance_id":"1","role":"user","text":" run it"}}"#,
        r#"{"type":"input","input":{"id":"in1","text":"voice context","mode":"steer","voice":{"request":"in1","human":" run it","revision":1}}}"#,
        r#"{"type":"message","message":{"role":"user","text":"voice context","input":"in1"}}"#,
        r#"{"type":"message","message":{"role":"assistant","text":"Done."}}"#,
    ];
    let journal: Vec<String> = records
        .iter()
        .zip(1..)
        .map(|(record, seq)| {
            let head = format!(r#"{{"seq":{seq},"time":"2026-12-23T10:00:00Z","#);
            record.replacen('{', &head, 1)
        })
        .collect();
    let mut rig = Rig::with_journal(&named(&journal.join("\n")));
    let prompt =
        |b: &RowBody| matches!(b, RowBody::Text(t) if t.role == ev_live::row::model::Role::User);
    rig.settle("both messages are in", |desk| {
        desk.feed().is_some_and(|feed| {
            let rows = &feed.snapshot().rows;
            rows.iter().filter(|row| prompt(&row.body)).count() == 2
        })
    });
    let prompts = rows_where(&mut rig, prompt);
    let hover = |rig: &mut Rig, id: u64| {
        let rect = screen::row(rig, id).expect("the message on screen").rect;
        let at = (rect.x + rect.w / 2.0, rect.y + rect.h - 12.0);
        rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, at)));
        rig.pump();
        rig.pump();
    };
    let sent = "See what was sent";
    hover(&mut rig, prompts[0].1);
    assert!(
        rig.rect_of(sent).is_none(),
        "a typed message has no such line"
    );
    hover(&mut rig, prompts[1].1);
    let (x, y, w, h) = rig.rect_of(sent).expect("the line under it");
    // the pointer reaches it without the message letting go
    let link = (x + w / 2.0, y + h / 2.0);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, link)));
    rig.pump();
    rig.pump();
    rig.click_label(sent);
    rig.nudge();
    read(&mut rig);
    assert_eq!(page(&mut rig).lens(), Lens::Context);
    assert_eq!(turn_shown(&mut rig), Some(1));
}

#[test]
fn the_show_turn_context_command_opens_the_latest_turns_context() {
    let mut rig = Rig::with_journal(&journal());
    rig.settle("the turn is shown", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .any(|row| matches!(&*row.body, RowBody::TurnEnd(_)))
        })
    });
    // the keyboard's way to it: no hover, no click
    rig.desk().run(ev_desk::keys::Action::TurnContext);
    read(&mut rig);
    assert_eq!(page(&mut rig).lens(), Lens::Context);
    // the fixture has two turns: the latest is the second
    assert_eq!(turn_shown(&mut rig), Some(2));
}

#[test]
fn a_turn_with_no_prompt_bubble_keeps_context_on_its_end_line() {
    // a turn the reader typed nothing for: no bubble carries its controls
    let journal = [
        r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w","settings":{"model":"m","permissions":"ask"}}}"#,
        r#"{"seq":2,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#,
        r#"{"seq":3,"time":"2026-10-18T10:00:32Z","type":"message","message":{"role":"assistant","text":"Tests pass."}}"#,
        r#"{"seq":4,"time":"2026-10-18T10:00:32Z","type":"turn.end","turn_end":{"id":"t1","status":"done","usage":{"input_tokens":100,"output_tokens":10}}}"#,
    ]
    .join("\n");
    let mut rig = Rig::with_journal(&named(&journal));
    click_context(&mut rig);
    read(&mut rig);
    assert_eq!(page(&mut rig).lens(), Lens::Context);
    let end = rig
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::TurnEnd(end) => Some(end.prompt_here),
            _ => None,
        });
    assert_eq!(end, Some(true));
}

#[test]
fn a_prompt_sent_while_its_turn_runs_acts_on_that_turn() {
    use common::screen::rows_where;

    // the turn runs, and a second prompt steers it
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    let mut running = text.lines().take(9).collect::<Vec<_>>().join("\n");
    running.push_str(concat!(
        "\n",
        r#"{"seq":10,"time":"2026-10-18T10:00:33Z","type":"input","input":{"id":"i2","text":"also check the docs","mode":"steer"}}"#,
        "\n",
        r#"{"seq":11,"time":"2026-10-18T10:00:33Z","type":"message","message":{"role":"user","text":"also check the docs","input":"i2"}}"#,
    ));
    let mut rig = Rig::with_journal(&running);
    let users = |rig: &mut Rig| {
        rows_where(
            rig,
            |b| matches!(b, RowBody::Text(t) if t.role == ev_live::row::model::Role::User),
        )
    };
    rig.settle("both prompts are in", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .filter(|row| matches!(&*row.body, RowBody::Text(b) if b.role == ev_live::row::model::Role::User))
                .count()
                == 2
        })
    });
    let turn = rows_where(&mut rig, |b| matches!(b, RowBody::Turn(_)))[0];
    let steered = users(&mut rig)[1];
    rig.message_menu(steered.1);
    rig.click_label("Collapse Turn");
    rig.nudge();
    assert_eq!(
        rig.desk().feed().unwrap().fold_open(turn.0),
        Some(false),
        "the steered prompt's Collapse folds its turn"
    );
}

/// Two requests in one turn, with a prompt, two tools and two skills: a
/// reply that calls a tool, and the answer.
fn two_requests() -> String {
    [
        r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","incarnation":"life","cwd":"/w","settings":{"provider":"codex","model":"m","permissions":"full-access"},"skills":[{"name":"release","path":"/s/release/SKILL.md"},{"name":"triage","path":"/s/triage/SKILL.md"}]}}"#,
        r#"{"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i","text":"count them","mode":"queue"}}"#,
        r#"{"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"count them","input":"i"}}"#,
        r#"{"seq":5,"time":"2026-10-18T10:00:00Z","type":"prompt","prompt":{"turn":"t","scope":"system","instructions":"be brief","tools":[{"name":"shell","description":"Run a command"},{"name":"read","description":"Read a file"}]}}"#,
        r#"{"seq":6,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"assistant","text":"Counting now.","tool_calls":[{"id":"c","name":"shell","arguments":{"command":"ls | wc -l"}}],"call":{"start":"2026-10-18T10:00:00Z","model":"m","record_end":1,"usage":{"input_tokens":100,"output_tokens":5}}}}"#,
        r#"{"seq":7,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"tool","tool_call_id":"c","text":"212"}}"#,
        r#"{"seq":8,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"assistant","text":"212 files.","call":{"start":"2026-10-18T10:00:01Z","model":"m","record_end":3,"usage":{"input_tokens":120,"output_tokens":4}}}}"#,
        r#"{"seq":9,"time":"2026-10-18T10:00:00Z","type":"turn.end","turn_end":{"id":"t","status":"done","usage":{"input_tokens":220,"output_tokens":9}}}"#,
    ]
    .join("\n")
}

fn transcript(journal: &str, turn: Option<u32>) -> Rig {
    let mut rig = Rig::with_journal(journal);
    let key = rig.desk().active_key().cloned().expect("the session");
    rig.desk().open_transcript(&key, turn);
    rig.nudge();
    read(&mut rig);
    rig.nudge();
    rig
}

fn shows(rig: &Rig, label: &str) -> bool {
    rig.center_of(label).is_some()
}

fn right(rig: &mut Rig) {
    use ev_host::{Key, Modifiers, code};
    rig.key(Key::Right, Modifiers::NONE, code::ARROW_RIGHT);
    rig.nudge();
}

fn escape(rig: &mut Rig) {
    use ev_host::{Key, Modifiers, code};
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.nudge();
}

#[test]
fn the_context_lists_each_tool_and_says_what_was_sent_in_plain_words() {
    let mut rig = transcript(&two_requests(), Some(1));
    for label in [
        "System prompt",
        "shell",
        "read",
        "Skill files not loaded (2)",
        "Sizes are bytes of text; token counts come from the provider.",
        "Sent as the system prompt and tool definitions.",
    ] {
        assert!(shows(&rig, label), "{label:?} shows");
    }
    let (_, facts) = page(&mut rig).told();
    assert!(facts.contains("8 B sent"), "{facts}");
    assert!(facts.contains("B recorded line"), "{facts}");
    rig.click_label("Skill files not loaded (2)");
    rig.nudge();
    let (place, facts) = page(&mut rig).told();
    assert_eq!(
        place,
        "Not loaded: release, triage. Their names and descriptions are in the system prompt."
    );
    assert!(!facts.contains("B sent"), "{facts}");
}

#[test]
fn a_step_to_another_request_selects_its_first_new_row() {
    let mut rig = transcript(&two_requests(), Some(1));
    assert_eq!(page(&mut rig).picked(), Some(5), "all of the first is new");
    right(&mut rig);
    assert_eq!(page(&mut rig).picked(), Some(6), "the reply it had not");
    assert_eq!(page(&mut rig).told().0, "Sent as message 2 of 3.");
}

#[test]
fn request_navigation_jumps_to_endpoints_and_an_exact_number() {
    use ev_host::{Key, Modifiers, code};

    let mut rig = transcript(&journal(), None);
    rig.desk().toggle_sidebar();
    rig.resize(360.0, 800.0);
    rig.nudge();
    assert_eq!(page(&mut rig).request(), Some(3));
    rig.click_label("First request");
    rig.nudge();
    assert_eq!(page(&mut rig).request(), Some(0));
    rig.click_label("Request 1 of 4");
    rig.nudge();
    assert!(!shows(&rig, "Request 1 of 4"), "number editor did not open");
    rig.type_text("0");
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    assert_eq!(page(&mut rig).request(), Some(0));
    assert!(shows(&rig, "Enter a request from 1 to 4"));
    rig.type_text("3");
    rig.resize(800.0, 800.0);
    rig.nudge();
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    assert_eq!(page(&mut rig).request(), Some(2));
    rig.click_label("Context");
    rig.nudge();
    assert_eq!(page(&mut rig).request(), Some(2));
    rig.click_label("Latest request");
    rig.nudge();
    assert_eq!(page(&mut rig).request(), Some(3));
    assert_eq!(page(&mut rig).lens(), Lens::Context);
    rig.click_label("Request 4 of 4");
    rig.nudge();
    rig.type_text("2");
    escape(&mut rig);
    assert_eq!(page(&mut rig).request(), Some(3));
    assert!(shows(&rig, "Request 4 of 4"));
}

#[test]
fn a_request_bar_closes_the_number_editor_and_updates_the_header() {
    let mut rig = transcript(&journal(), None);
    rig.click_label("Request 4 of 4");
    rig.nudge();
    assert!(!shows(&rig, "Request 4 of 4"));
    rig.click_label("Request 2 \u{b7} 100 input tokens");
    assert_eq!(page(&mut rig).request(), Some(1));
    assert!(shows(&rig, "Request 2 of 4"));
}

#[test]
fn a_request_number_remains_single_line() {
    let mut rig = transcript(&journal(), None);
    rig.click_label("Request 4 of 4");
    rig.nudge();
    rig.type_text("0");
    rig.enter(true);
    rig.type_text("3");
    rig.enter(false);
    assert_eq!(page(&mut rig).request(), Some(2));
}

#[test]
fn request_paste_rejects_multiple_values_and_recovers_from_overflow() {
    let mut rig = transcript(&journal(), None);
    rig.click_label("Request 4 of 4");
    rig.nudge();
    for invalid in ["1\r\n2", "999,999,999,999,999,999,999"] {
        rig.script.host_mut().clipboard = Some(invalid.into());
        rig.cmd('v', ev_host::code::V);
        rig.enter(false);
        rig.nudge();
        assert_eq!(page(&mut rig).request(), Some(3));
        assert!(shows(&rig, "Enter a request from 1 to 4"));
    }
    rig.script.host_mut().clipboard = Some("2\r\n".into());
    rig.cmd('v', ev_host::code::V);
    rig.enter(false);
    assert_eq!(page(&mut rig).request(), Some(1));
}

#[test]
fn a_row_the_reader_chose_stays_through_a_step() {
    let mut rig = transcript(&two_requests(), Some(1));
    rig.click_label("You");
    rig.nudge();
    right(&mut rig);
    assert_eq!(page(&mut rig).request(), Some(1));
    assert_eq!(page(&mut rig).picked(), Some(4));
}

#[test]
fn the_journal_says_what_each_line_was_to_the_request() {
    let rig = transcript(&two_requests(), None);
    for label in [
        "4 of 9 lines sent, 1 partly",
        "sent as line 4",
        "partly sent",
        "reply to #2",
        "Sent",
        "Not sent",
    ] {
        assert!(shows(&rig, label), "{label:?} shows");
    }
}

#[test]
fn find_filters_the_journal_and_escape_clears_then_closes() {
    use ev_host::code;
    let mut rig = transcript(&two_requests(), Some(1));
    // from the context, find goes to the journal
    rig.cmd('f', code::F);
    rig.nudge();
    assert_eq!(page(&mut rig).lens(), Lens::Journal);
    assert!(rig.desk().views().shown.is_some(), "not the chat's search");
    rig.type_text("WC -L");
    rig.nudge();
    assert_eq!(page(&mut rig).picked(), Some(6), "the one match, any case");
    assert!(shows(&rig, "1 of 1"));
    assert!(!shows(&rig, "turn.end"));
    rig.type_text(" nothing");
    rig.nudge();
    assert!(shows(&rig, "No matches"));
    assert!(shows(&rig, "No lines match \"WC -L nothing\"."));
    assert!(shows(&rig, "Not sent"), "the filters stay");
    escape(&mut rig);
    assert_eq!(page(&mut rig).searched(), Some(""), "emptied first");
    assert_eq!(page(&mut rig).picked(), Some(6), "the line it was on");
    escape(&mut rig);
    assert_eq!(page(&mut rig).searched(), None, "then closed");
    assert!(rig.desk().views().shown.is_some());
    escape(&mut rig);
    assert!(rig.desk().views().shown.is_none(), "then back to the feed");
}

#[test]
fn escape_in_find_clears_the_query_without_dismissing_a_request_edit() {
    let mut rig = transcript(&two_requests(), None);
    rig.cmd('f', ev_host::code::F);
    rig.nudge();
    rig.type_text("WC -L");
    rig.nudge();
    rig.click_label("Request 2 of 2");
    rig.nudge();
    assert!(!shows(&rig, "Request 2 of 2"));
    rig.click_label("Search the journal");
    rig.nudge();
    escape(&mut rig);
    assert_eq!(page(&mut rig).searched(), Some(""));
    assert!(!shows(&rig, "Request 2 of 2"));
}

#[test]
fn enter_in_find_steps_through_the_matches_around_the_ends() {
    use ev_host::{Key, Modifiers, code};
    let mut rig = transcript(&two_requests(), None);
    rig.cmd('f', code::F);
    rig.nudge();
    rig.type_text("212");
    rig.nudge();
    assert_eq!(page(&mut rig).picked(), Some(7));
    for (modifiers, at) in [
        (Modifiers::NONE, 8),
        (Modifiers::NONE, 7),
        (Modifiers::SHIFT, 8),
    ] {
        rig.key(Key::Enter, modifiers, code::RETURN);
        rig.nudge();
        assert_eq!(page(&mut rig).picked(), Some(at));
    }
}

fn list_bottom(rig: &Rig) -> f32 {
    let (_, y, _, h) = rig.rect_of("Lines").expect("presented list");
    y + h
}

fn drag_split(rig: &mut Rig, dy: f32) {
    use ev_host::PointerKind::{Down, Moved, Up};

    let (x, _, w, _) = rig.rect_of("Lines").expect("presented list");
    let x = x + w / 2.0;
    let y = list_bottom(rig) + 4.0;
    rig.left_pointer(Down, (x, y));
    rig.left_pointer(Moved, (x, y + dy * 0.5));
    rig.left_pointer(Up, (0.0, y + dy));
    rig.nudge();
}

fn splitter_at(width: f32) {
    let mut rig = transcript(&two_requests(), Some(1));
    rig.resize(width, 720.0);
    for lens in [Lens::Context, Lens::Journal] {
        if lens == Lens::Journal {
            rig.click_label("Journal");
            rig.nudge();
        }
        assert_eq!(page(&mut rig).lens(), lens);
        let start = list_bottom(&rig);
        let (_, _, list_width, _) = rig.rect_of("Lines").unwrap();
        assert_eq!(list_width > 860.0, width > 860.0);
        let (_, detail, _, _) = rig.rect_of("Readable").expect("presented detail");
        assert!(
            detail > start,
            "{lens:?} at {width}: detail must be below the list"
        );

        let pick = page(&mut rig).picked();
        drag_split(&mut rig, -60.0);
        let raised = list_bottom(&rig);
        assert!(
            (raised - start + 60.0).abs() < 1.0,
            "upward drag: {start} → {raised}"
        );
        drag_split(&mut rig, 40.0);
        let chosen = list_bottom(&rig);
        assert!(
            (chosen - raised - 40.0).abs() < 1.0,
            "downward drag: {raised} → {chosen}"
        );
        assert_eq!(page(&mut rig).picked(), pick);

        let other = {
            let current = format!("Line {},", pick.unwrap());
            let (_, top, _, _) = rig.rect_of("Lines").unwrap();
            let geometry = rig.script.handler().geometry();
            (0..geometry.len())
                .filter_map(|at| geometry.node(at))
                .find(|node| {
                    let rect = node.rect();
                    node.label().starts_with("Line ")
                        && !node.label().starts_with(&current)
                        && rect.y >= top
                        && rect.y + rect.h <= chosen
                })
                .expect("another visible transcript row")
                .rect()
        };
        rig.click(other.x + other.w / 2.0, other.y + other.h / 2.0);
        rig.nudge();
        assert_ne!(page(&mut rig).picked(), pick);
        assert!((list_bottom(&rig) - chosen).abs() < 1.0);

        rig.resize(width, 320.0);
        let (_, _, _, list) = rig.rect_of("Lines").expect("list at small height");
        assert!(list > 0.0);
        rig.resize(width, 720.0);
        assert!((list_bottom(&rig) - chosen).abs() < 1.0);

        drag_split(&mut rig, -1000.0);
        let upper = list_bottom(&rig);
        let (_, _, _, list) = rig.rect_of("Lines").expect("list at upper limit");
        assert!(
            list >= 60.0 && upper < chosen,
            "upper limit: {upper}, list: {list}"
        );
        drag_split(&mut rig, 1000.0);
        let lower = list_bottom(&rig);
        assert!(lower > chosen && lower < 600.0, "lower limit: {lower}");
        assert!(shows(&rig, "Copy"), "detail actions remain visible");
        drag_split(&mut rig, -100.0);
    }
    let chosen = list_bottom(&rig);
    rig.cmd('f', ev_host::code::F);
    rig.nudge();
    rig.type_text("not a fixture line");
    rig.nudge();
    assert!(shows(&rig, "No matches"));
    assert!(!shows(&rig, "Readable"));
    assert!(
        list_bottom(&rig) > 719.0,
        "the list fills the empty detail's space"
    );
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
    rig.nudge();
    assert!((list_bottom(&rig) - chosen).abs() < 1.0);
}

#[test]
fn narrow_transcript_stacks_and_resizes_both_lenses() {
    splitter_at(620.0);
}

#[test]
fn wide_transcript_stacks_and_resizes_both_lenses() {
    splitter_at(1280.0);
}

#[test]
fn holding_a_clamped_splitter_during_resize_preserves_the_preference() {
    use ev_host::PointerKind::{Down, Moved, Up};

    let mut rig = transcript(&two_requests(), None);
    rig.resize(620.0, 720.0);
    drag_split(&mut rig, -60.0);
    let chosen = list_bottom(&rig);
    rig.resize(620.0, 320.0);
    let (x, y, w, h) = rig.rect_of("Lines").expect("presented list");
    let grip = (x + w / 2.0, y + h + 4.0);
    rig.left_pointer(Down, grip);
    // start capture without changing the split
    let across = (grip.0 + 16.0, grip.1);
    rig.left_pointer(Moved, across);
    rig.resize(620.0, 720.0);
    rig.left_pointer(Up, across);
    rig.nudge();
    let restored = list_bottom(&rig);
    assert!(
        (restored - chosen).abs() < 1.0,
        "resizing without pointer motion: expected {chosen}, got {restored}"
    );
}

#[test]
fn scrolling_one_journal_row_reuses_the_other_rows() {
    use ev_desk::theme::height;
    use ev_host::{Event, Scroll, ScrollUnit};

    let text = "the same long summary fills the width of the transcript ".repeat(3);
    let mut rig = transcript(
        &common::journal(&[(text.as_str(), text.as_str()); 24]),
        None,
    );
    let picked = page(&mut rig).picked();
    let center = rig.center_of("Lines").unwrap();
    let mut scroll = |dy| {
        rig.send(Event::Scroll(
            Scroll::new((0.0, dy), ScrollUnit::Pixels).with_position((center.x, center.y)),
        ));
        assert!(rig.frame_once());
        let emitted = rig.script.handler().stats().instances_emitted;
        rig.pump();
        let geometry = rig.script.handler().geometry();
        let first = (0..geometry.len())
            .filter_map(|at| geometry.node(at))
            .find(|node| node.label().starts_with("Line "))
            .expect("a journal row");
        (emitted, first.label().to_owned())
    };
    // Compare a whole new viewport with admitting just one row at its edge.
    let (full, before) = scroll(40.0 * height::CONTROL);
    let (step, after) = scroll(height::CONTROL);
    assert_ne!(before, after);
    assert!(
        step < full / 2,
        "one row emitted {step}, a full page {full}"
    );
    assert_eq!(page(&mut rig).picked(), picked);
}

#[cfg(target_os = "macos")]
#[test]
fn transcript_lead_stops_on_input_after_idle_and_on_tab_switch() {
    use ev_host::{Event, Scroll, ScrollUnit, TextEvent};
    use std::time::Duration;

    let mut rig = transcript(&common::journal(&[("question", "answer"); 24]), None);
    rig.script
        .set_refresh_interval(Duration::from_nanos(16_666_667));
    let lead = |rig: &Rig| rig.script.window(rig.window).unwrap().frame_lead();
    let normal = Some(Duration::from_millis(3));
    let scroll = |rig: &mut Rig| {
        let center = rig.center_of("Lines").unwrap();
        rig.send(Event::Scroll(
            Scroll::new((0.0, 36.0), ScrollUnit::Pixels).with_position((center.x, center.y)),
        ));
        assert!(rig.frame_once());
        assert_eq!(lead(rig), Some(Duration::from_millis(6)));
    };

    scroll(&mut rig);
    let frames = rig.frames();
    rig.script.advance(Duration::from_millis(200));
    assert_eq!(rig.frames(), frames);
    rig.send(Event::Text(
        TextEvent::Commit("x".into()),
        ev_host::Time::default(),
    ));
    // the host samples the lead before dispatching the next frame
    assert_eq!(lead(&rig), normal);
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), normal);

    scroll(&mut rig);
    let point = rig.center_of("Lines").unwrap();
    for kind in [ev_host::PointerKind::Down, ev_host::PointerKind::Up] {
        rig.send(Event::Pointer(
            ev_host::Pointer::new(kind, (point.x, point.y)).with_button(ev_host::Button::Left),
        ));
        assert_eq!(lead(&rig), normal);
    }
    assert!(rig.frame_once());

    scroll(&mut rig);
    rig.desk().activate_tab(0);
    rig.send(Event::Visibility(true));
    assert!(rig.frame_once());
    assert!(rig.desk().views().shown.is_none());
    assert_eq!(lead(&rig), normal);
}

#[cfg(target_os = "macos")]
#[test]
fn transcript_lead_expires_on_the_next_frame_and_respects_refresh_changes() {
    use ev_host::{Event, Scroll, ScrollUnit};
    use std::time::Duration;

    let mut rig = transcript(&common::journal(&[("question", "answer"); 24]), None);
    let center = rig.center_of("Lines").unwrap();
    let wheel = || {
        Event::Scroll(
            Scroll::new((0.0, 36.0), ScrollUnit::Pixels).with_position((center.x, center.y)),
        )
    };
    let lead = |rig: &Rig| rig.script.window(rig.window).unwrap().frame_lead();
    let normal = Some(Duration::from_millis(3));
    let early = Some(Duration::from_millis(6));

    rig.script
        .set_refresh_interval(Duration::from_nanos(16_666_666));
    rig.send(wheel());
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), early);
    rig.script.advance(Duration::from_millis(50));
    rig.send(Event::Visibility(true));
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), early);

    // a non-input wake can still latch the previous lead once
    rig.script.advance(Duration::from_millis(100));
    rig.send(Event::Visibility(true));
    assert_eq!(lead(&rig), early);
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), normal);

    rig.send(wheel());
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), early);
    rig.script
        .set_refresh_interval(Duration::from_nanos(8_333_333));
    rig.send(wheel());
    assert!(rig.frame_once());
    assert_eq!(lead(&rig), normal);
}

#[test]
fn dragging_the_splitter_does_not_scroll_back_to_the_pick() {
    use ev_host::{Event, Key, Modifiers, Scroll, ScrollUnit, code};

    let (mut rig, bus) = Rig::with_bus(&two_requests());
    let key = rig.desk().active_key().cloned().expect("the session");
    rig.desk().open_transcript(&key, None);
    rig.resize(620.0, 720.0);
    read(&mut rig);
    for seq in 10..=80 {
        bus.append(&format!(
            r#"{{"seq":{seq},"time":"2026-10-18T10:01:00Z","type":"input","input":{{"id":"i{seq}","text":"queued line {seq}","mode":"queue"}}}}"#
        ));
    }
    has_line(&mut rig, 80);
    rig.key(Key::End, Modifiers::NONE, code::END);
    rig.nudge();
    assert_eq!(page(&mut rig).picked(), Some(80));
    let first = |rig: &Rig| {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|at| geometry.node(at))
            .find(|node| node.label().starts_with("Line 1,"))
            .map(|node| node.rect().y)
    };
    assert!(first(&rig).is_none(), "the selection starts near the end");
    let center = rig.center_of("Lines").unwrap();
    rig.send(Event::Scroll(
        Scroll::new((0.0, 10_000.0), ScrollUnit::Pixels).with_position((center.x, center.y)),
    ));
    rig.nudge();
    let first_y = first(&rig).expect("manual scroll shows the beginning");
    drag_split(&mut rig, -60.0);
    assert_eq!(page(&mut rig).picked(), Some(80));
    assert!(first(&rig).is_some_and(|y| (y - first_y).abs() < 1.0));
}

#[test]
fn a_request_bar_is_a_target_that_says_what_it_is_under_the_pointer() {
    use ev_host::{Event, Pointer, PointerKind};
    let mut rig = Rig::with_journal(&journal());
    click_context(&mut rig);
    read(&mut rig);
    rig.nudge();
    let label = "Request 2 \u{b7} 100 input tokens";
    let (x, y, w, h) = rig.rect_of(label).expect("the second bar");
    assert!(w >= 12.0 && h >= 24.0, "{w} by {h}");
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (x + w / 2.0, y + h / 2.0),
    )));
    rig.nudge();
    assert!(shows(&rig, "Request 2 \u{b7} 100 input tokens"));
}

/// A page with its lines, whose next read fails.
fn cut_page() -> (Rig, common::Bus, u64) {
    let (mut rig, bus) = Rig::with_bus(&journal());
    let key = rig.desk().active_key().cloned().expect("the session");
    rig.desk().open_transcript(&key, None);
    rig.nudge();
    read(&mut rig);
    let last = page(&mut rig).journal().last_seq();
    *bus.unreadable.lock().unwrap() = Some("the server went away".into());
    bus.append(&format!(
        r#"{{"seq":{},"time":"2026-10-18T10:20:00Z","type":"input","input":{{"id":"late","text":"one more thing","mode":"queue"}}}}"#,
        last + 1
    ));
    (rig, bus, last)
}

fn has_line(rig: &mut Rig, seq: u64) {
    rig.settle("the new line is on the page", |desk| {
        desk.views()
            .transcript()
            .is_some_and(|page| page.journal().last_seq() == seq)
    });
}

#[test]
fn a_failed_read_of_a_page_with_lines_says_why_and_can_be_retried() {
    let (mut rig, bus, last) = cut_page();
    await_label(&mut rig, "Could not read the journal: the server went away");
    *bus.unreadable.lock().unwrap() = None;
    rig.click_label("Retry");
    has_line(&mut rig, last + 1);
    assert!(rig.center_of("Retry").is_none(), "nothing left to say");
}

#[test]
fn an_answer_target_on_a_failed_journal_is_selected_and_revealed_after_retry() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("prompt", "old answer")]));
    click_answer(&mut rig, "old answer");
    read(&mut rig);
    assert!(shows(&rig, "Copy"));
    assert!(shows(&rig, "Show in conversation"));

    *bus.unreadable.lock().unwrap() = Some("the next page failed".into());
    bus.append(&common::more_turns(1, &[("last prompt", "target answer")]));
    await_label(&mut rig, "Could not read the journal: the next page failed");
    assert_eq!(page(&mut rig).journal().last_seq(), 6);

    rig.desk().activate_tab(0);
    rig.settle("the new answer is visible", |desk| {
        desk.feed().is_some_and(|feed| {
            let id = feed.snapshot().rows.iter().find_map(|row| {
                matches!(&*row.body, RowBody::Text(text) if &*text.text == "target answer")
                    .then_some(row.id.0)
            });
            feed.view()
                .layout()
                .is_some_and(|layout| !layout.needs_frame && layout.placeholders == 0)
                && id.is_some_and(|id| feed.view().surface().row_rect(id).is_some())
        })
    });
    click_answer(&mut rig, "target answer");
    rig.nudge();
    let target = 10;
    assert_eq!(page(&mut rig).picked(), Some(target));
    assert!(shows(&rig, "Retry"));
    assert!(!shows(&rig, "Copy"));
    assert!(!shows(&rig, "Show in conversation"));

    *bus.unreadable.lock().unwrap() = None;
    rig.click_label("Retry");
    read(&mut rig);
    assert_eq!(page(&mut rig).picked(), Some(target));
    assert!(shows(&rig, "Copy"));
    assert!(shows(&rig, "Show in conversation"));
    let geometry = rig.script.handler().geometry();
    assert!(
        (0..geometry.len())
            .filter_map(|at| geometry.node(at))
            .any(|node| { node.label().starts_with("Line 10,") && node.rect().h > 0.0 }),
        "the target row was scrolled into view"
    );
}

#[test]
fn a_failed_read_is_tried_again_when_the_session_reconnects() {
    let (mut rig, bus, last) = cut_page();
    await_label(&mut rig, "Could not read the journal: the server went away");
    bus.connection(false);
    rig.settle("the connection dropped", |desk| {
        desk.tabs()
            .active_tab()
            .is_some_and(|tab| tab.data.slot().load().status != ev_live::Status::Live)
    });
    *bus.unreadable.lock().unwrap() = None;
    bus.connection(true);
    has_line(&mut rig, last + 1);
}

#[test]
fn a_rows_accessible_label_says_the_line_its_kind_and_whether_it_was_sent() {
    let mut rig = Rig::with_journal(&journal());
    let key = rig.desk().active_key().cloned().expect("the session");
    rig.desk().open_transcript(&key, None);
    rig.nudge();
    read(&mut rig);
    let page = page(&mut rig);
    let journal = page.journal();
    let at = page.request().expect("a request");
    let last = journal.lines().len();
    let spoken: Vec<String> = journal.lines()[last - 8..]
        .iter()
        .map(|line| {
            let status = journal.status(line, at);
            let mut words = format!("Line {}, {}, {status}", line.seq, line.kind);
            if !line.summary.is_empty() {
                words = format!("{words}, {}", line.summary);
            }
            words
        })
        .collect();
    for words in spoken {
        assert!(rig.rect_of(&words).is_some(), "no row says {words:?}");
    }
}

/// Lines after one the fold refuses still show, but no request says what it
/// had of them: the page says from where on.
#[test]
fn a_journal_the_fold_refuses_says_from_where_its_requests_are_unknown() {
    let journal = format!(
        "{}\n{}",
        journal(),
        r#"{"seq":18,"time":"2026-10-18T10:10:00Z","type":"turn.end","turn_end":{"id":"another","status":"done"}}"#
    );
    let rig = transcript(&journal, None);
    let geometry = rig.script.handler().geometry();
    let said = "What the model had from line 18 on is not known: ";
    assert!(
        (0..geometry.len())
            .filter_map(|at| geometry.node(at))
            .any(|node| node.label().starts_with(said))
    );
}

#[cfg(target_os = "macos")]
#[test]
fn later_clamped_list_does_not_hide_earlier_movement() {
    two_list_batch(None);
}

#[cfg(target_os = "macos")]
#[test]
fn interrupt_blocks_only_lists_already_touched_in_the_batch() {
    two_list_batch(Some(0));
    two_list_batch(Some(1));
}

#[cfg(target_os = "macos")]
fn split_transcripts() -> Rig {
    use ev_live::SessionKey;
    use std::time::Duration;
    let history = common::journal(&[("question", "answer"); 48]);
    let (mut rig, _) = Rig::with_children(&history, "", &[("neighbor", &history)]);
    let pane = rig.desk().panes().command();
    let a = SessionKey::new("alpha", "fixture");
    let b = SessionKey::new("alpha", "neighbor");
    rig.resize(1600., 800.);
    rig.desk().open_session_beside(pane, &b);
    rig.nudge();
    let lines = history.lines().count();
    for key in [&a, &b] {
        rig.desk().open_transcript(key, None);
        rig.nudge();
        // `read` checks the first Transcript, even when another pane is loading.
        rig.settle("this pane has the full fixture journal", |desk| {
            desk.views().iter().any(|view| {
                view.owner == *key
                    && matches!(&view.body, ev_desk::views::Body::Transcript(transcript)
                        if transcript.journal().lines().len() == lines)
            })
        });
        rig.nudge();
    }
    rig.script
        .set_refresh_interval(Duration::from_nanos(16_666_667));
    rig
}

// `after` is the list receiving a wheel after the interrupt, if any.
#[cfg(target_os = "macos")]
fn two_list_batch(after: Option<usize>) {
    use ev_draw::geom::Point;
    use ev_host::{Event, Scroll, ScrollUnit};
    let mut rig = split_transcripts();
    let mut rects: Vec<_> = rig
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|n| n.label() == "Lines")
        .map(|n| n.rect().intersect(n.clip()))
        .filter(|r| !r.is_empty())
        .collect();
    assert_eq!(rects.len(), 2);
    rects.sort_by(|a, b| a.x.total_cmp(&b.x));
    let centers = rects
        .iter()
        .map(|r| Point::new(r.x + r.w / 2., r.y + r.h / 2.))
        .collect::<Vec<_>>();
    let first = |rig: &Rig| {
        rects
            .iter()
            .map(|r| {
                rig.script
                    .handler()
                    .geometry()
                    .iter()
                    .find_map(|n| {
                        let row = n.rect();
                        let center = Point::new(row.x + row.w / 2., row.y + row.h / 2.);
                        if !r.contains(center) {
                            return None;
                        }
                        n.label()
                            .strip_prefix("Line ")?
                            .split(',')
                            .next()?
                            .parse::<u64>()
                            .ok()
                    })
                    .unwrap()
            })
            .collect::<Vec<_>>()
    };
    let wheel = |rig: &mut Rig, i: usize, dy: f32| {
        rig.send(Event::Scroll(
            Scroll::new((0., dy), ScrollUnit::Pixels).with_position((centers[i].x, centers[i].y)),
        ));
    };
    let lead = |rig: &Rig| {
        rig.script
            .window(rig.window)
            .unwrap()
            .frame_lead()
            .unwrap()
            .as_millis()
    };
    // Put both lists at the top, then reset any boost before the measured batch.
    for i in 0..2 {
        wheel(&mut rig, i, 100_000.);
        rig.nudge();
    }
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("x".into()),
        ev_host::Time::default(),
    ));
    rig.nudge();
    let before = first(&rig);
    assert_eq!(before, [1, 1], "both lists start at the top");
    assert_eq!(lead(&rig), 3);
    let g = rig.script.handler().geometry();
    let ids = centers
        .iter()
        .map(|&p| g.wheel_target(p).unwrap().id())
        .collect::<Vec<_>>();
    assert_ne!(ids[0], ids[1]);
    if let Some(i) = after {
        wheel(&mut rig, 0, -100_000.); // A moves to its end before the interrupt.
        rig.send(Event::Text(
            ev_host::TextEvent::Commit("x".into()),
            ev_host::Time::default(),
        ));
        wheel(&mut rig, i, -72.); // clamped on A, independent movement on B
    } else {
        wheel(&mut rig, 0, -72.);
        wheel(&mut rig, 1, 72.);
    }
    assert!(rig.frame_once());
    let moved_b = after == Some(1);
    let expected = if after == Some(0) { 3 } else { 6 };
    let after = first(&rig);
    eprintln!(
        "wheel targets {ids:?}, first visible rows {before:?} -> {after:?}, final lead {} ms",
        lead(&rig)
    );
    assert_ne!(before[0], after[0]);
    assert_eq!(before[1] != after[1], moved_b);
    assert_eq!(lead(&rig), expected);
}
