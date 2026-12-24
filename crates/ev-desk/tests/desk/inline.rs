//! A call that started a child session shows the child inside its
//! parent's feed (`Hub::inline_child`), and a shell call copies the
//! transcript the data plane builds (`Hub::shell_transcript`).

use crate::common;

use common::{Rig, png};
use ev_desk::chrome::attach::State;
use ev_desk::feed::hit::Hit;
use ev_desk::pictures::Pictures;
use ev_desk::wiring::Mail;
use ev_draw::image::ImageState;
use ev_host::{Event, Host, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};
use ev_live::{RowBody, SessionKey};
use ev_protocol::child_id;
use ev_ui::Click;
use ev_ui::surface::SurfaceHit;
use serde_json::json;

fn line(seq: u64, kind: &str, payload: &serde_json::Value) -> String {
    json!({"seq": seq, "time": "2026-11-01T12:00:00Z", "type": kind, kind.replace('.', "_"): payload})
        .to_string()
}

/// A session that delegated a call.
pub(super) fn parent(id: &str, machine: &str) -> (String, String) {
    let child = child_id(id, "call");
    let lines = [
        line(
            1,
            "session",
            &json!({"id": id, "cwd": "/w", "incarnation": id}),
        ),
        line(2, "turn.start", &json!({"id": "t1"})),
        line(
            3,
            "message",
            &json!({"role": "user", "text": "delegate it"}),
        ),
        line(
            4,
            "message",
            &json!({"role":"assistant","tool_calls":[{"id":"call","name":"subagent",
                "arguments":{"task":"look it up"}}]}),
        ),
        line(
            5,
            "delegation",
            &json!({"action":"start","child":child,"call":"call","task":"work",
                "machine":machine,"permissions":"ask","status":"starting"}),
        ),
        line(
            6,
            "message",
            &json!({"role":"tool","tool_call_id":"call","text":"handle"}),
        ),
    ];
    (lines.join("\n"), child)
}

pub(super) fn child_journal(parent: &str, answer: &str) -> String {
    let id = child_id(parent, "call");
    [
        line(
            1,
            "session",
            &json!({"id": id, "cwd": "/w", "parent": {"session": parent, "call": "call"}}),
        ),
        line(2, "turn.start", &json!({"id": "ct1"})),
        line(
            3,
            "message",
            &json!({"role": "user", "text": "the child's task"}),
        ),
        line(4, "message", &json!({"role": "assistant", "text": answer})),
    ]
    .join("\n")
}

fn answers(rig: &mut Rig) -> Vec<String> {
    rig.desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Text(t) => Some(t.text.to_string()),
            _ => None,
        })
        .collect()
}

fn child_row(rig: &mut Rig, nth: usize) -> (usize, u64) {
    let feed = rig.desk().feed().expect("feed");
    let rows = feed.snapshot().rows.clone();
    let at = (0..rows.len())
        .filter(|&i| {
            rows.get(i)
                .is_some_and(|r| matches!(&*r.body, RowBody::Child(_)))
        })
        .nth(nth)
        .expect("a Child row");
    (at, rows.get(at).expect("row").id.0)
}

#[test]
fn a_click_on_a_child_row_opens_the_child_in_place_and_a_second_closes_it() {
    let (journal, _) = parent("fixture", "");
    let children = [(
        child_id("fixture", "call"),
        child_journal("fixture", "found it inside the child"),
    )];
    let list: Vec<(&str, &str)> = children
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (mut rig, _bus) = Rig::with_children(&journal, "", &list);
    assert!(
        !answers(&mut rig)
            .iter()
            .any(|t| t.contains("inside the child"))
    );
    let (index, id) = child_row(&mut rig, 0);
    rig.desk().toggle_inline_child(index, id);
    rig.settle("the child's rows are under the call", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot().rows.iter().any(
                |r| matches!(&*r.body, RowBody::Text(t) if t.text.contains("inside the child")),
            )
        })
    });
    // a second click closes it
    rig.desk().toggle_inline_child(index, id);
    rig.settle("the child's rows are gone", |desk| {
        desk.feed().is_some_and(|f| {
            !f.snapshot().rows.iter().any(
                |r| matches!(&*r.body, RowBody::Text(t) if t.text.contains("inside the child")),
            )
        })
    });
}

#[test]
fn retained_child_rows_cannot_be_opened_during_reset_replay() {
    use common::connection_display::{Harness, live};
    use ev_desk::staged_feed::ID;
    use ev_live::{Signal, Status};

    let (journal, _) = parent(ID, "");
    let events = || {
        journal
            .lines()
            .map(|line| Signal::Event(Box::new(serde_json::from_str(line).expect("event"))))
    };
    let mut initial = vec![Signal::Connected];
    initial.extend(events());
    initial.push(live());
    let mut h = Harness::with_initial(initial, |s| s.status == Status::Live && s.seq == 6);

    h.send(vec![Signal::Reset], |s| s.reset_epoch == 1);
    h.rig.settle("the feed shows its retained rows", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().reset_epoch == 1)
    });
    let (index, id) = child_row(&mut h.rig, 0);
    h.rig.desk().toggle_inline_child(index, id);
    assert!(!h.rig.desk().feed().unwrap().inline_open.contains(&id));

    let mut replay: Vec<_> = events().collect();
    replay.push(live());
    h.send(replay, |s| s.status == Status::Live && s.seq == 6);
    h.rig.settle("the feed shows its replayed rows", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().status == Status::Live)
    });
    let (index, id) = child_row(&mut h.rig, 0);
    h.rig.desk().toggle_inline_child(index, id);
    assert!(h.rig.desk().feed().unwrap().inline_open.contains(&id));
}

fn picture_journal(id: &str, reference: &str) -> String {
    [
        line(1, "session", &json!({"id": id, "cwd": "/w"})),
        line(2, "turn.start", &json!({"id": "leaf"})),
        line(
            3,
            "message",
            &json!({"role":"user","text":"leaf image","attachments":[{
                "ref":reference,"name":"leaf.png","mime":"image/png","size":256,
                "width":320,"height":160
            }]}),
        ),
    ]
    .join("\n")
}

#[test]
#[allow(clippy::too_many_lines)] // the nested fetch and parent copy share the same attachment
fn a_nested_attachment_fetches_from_the_child_and_attaches_a_copy_to_the_parent() {
    const BLOB: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let (root, child) = parent("fixture", "beta");
    let (middle, leaf) = parent(&child, "gamma");
    let picture = picture_journal(&leaf, BLOB);
    let (mut rig, bus) = Rig::with_children(&root, "", &[(&child, &middle), (&leaf, &picture)]);
    let source = SessionKey::new("gamma", &leaf);
    bus.set_blob_for(source.clone(), BLOB, png(320, 160));
    let (index, id) = child_row(&mut rig, 0);
    rig.desk().toggle_inline_child(index, id);
    rig.settle("the middle session's child row", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .any(|r| matches!(&*r.body, RowBody::Child(child) if child.key.as_ref() == leaf.as_str()))
        })
    });
    let (index, id) = child_row(&mut rig, 1);
    rig.desk().toggle_inline_child(index, id);
    rig.settle("the leaf attachment row", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot()
                .rows
                .iter()
                .any(|r| matches!(&*r.body, RowBody::Attachments(_)))
        })
    });
    let feed = rig.desk().feed().expect("root feed");
    let (index, row) = feed
        .snapshot()
        .rows
        .iter()
        .enumerate()
        .find(|(_, r)| matches!(&*r.body, RowBody::Attachments(_)))
        .expect("attachment row");
    let RowBody::Attachments(attachments) = &*row.body else {
        unreachable!();
    };
    assert_eq!(attachments.source.as_ref(), Some(&source));
    let id = row.id.0;
    feed.show_row(id);
    rig.nudge();
    settle_image(&mut rig, Pictures::thumbnail_key(BLOB));
    rig.desk().feed_click(&Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Preview(0).id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    });
    assert_eq!(rig.desk().preview().expect("preview").session, source);
    assert_eq!(
        rig.desk().active_key().expect("root tab").machine.as_ref(),
        "alpha"
    );
    let overview = rig.desk().preview_overview_key().unwrap();
    settle_image(&mut rig, overview);
    let destination = rig.desk().active_key().expect("parent session").clone();

    retry_after_blocked_gestures(&mut rig, &bus, source, BLOB);
    let attach_enabled = |rig: &Rig| {
        rig.script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.label() == "Attach copy" && node.interactive())
    };
    assert!(rig.center_of("Attach copy").is_some());
    assert!(!attach_enabled(&rig), "neither blocked drag left a mark");
    crate::canvas::draw_arrow(&mut rig);
    assert!(attach_enabled(&rig), "the ready photo accepts a mark");
    rig.click_label("Attach copy");
    rig.settle("the parent composer has an annotated copy", |desk| {
        desk.feed().is_some_and(|feed| {
            matches!(feed.composer.attach.chips(), [chip] if matches!(&chip.state,
                State::Ready(attachment) if attachment.reference != BLOB))
        })
    });
    let (owner, image) = bus.last_upload().expect("the annotated copy");
    assert_eq!(owner, destination);
    assert_eq!(bus.uploads_entered(), 1);
    assert_eq!(image.name, "leaf-annotated.png");
    assert_eq!(image.mime, "image/png");
    let raster = ev_raster::decode::decode(
        &image.bytes,
        &ev_raster::decode::Limits::default(),
        ev_raster::decode::Target::default(),
        |_, _| {},
    )
    .unwrap();
    assert_eq!((raster.width, raster.height), (320, 160));
    assert_eq!(&raster.rgba[..4], &[0, 0, 90, 255]);
    assert_eq!(
        &raster.rgba[(80 * 320 + 160) * 4..][..4],
        &[239, 68, 68, 255]
    );
    assert!(rig.desk().feed().unwrap().snapshot().rows.iter().any(|row| {
        matches!(&*row.body, RowBody::Attachments(row) if row.items[0].blob.as_ref() == BLOB)
    }));
}

fn settle_canvas(rig: &mut Rig) {
    let started = std::time::Instant::now();
    while rig.center_of("Loading image…").is_some()
        || !rig
            .rect_of("Drawing surface")
            .is_some_and(|(_, _, w, h)| (w - 2.0 * h).abs() < 1.0)
    {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "source canvas is ready"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn retry_after_blocked_gestures(rig: &mut Rig, bus: &common::Bus, source: SessionKey, blob: &str) {
    // the preview already has its texture. withhold the bytes from the
    // fresh canvas fetch until the first gesture has gone through.
    assert!(bus.blobs.lock().expect("blobs").remove(blob).is_some());
    rig.click_label("Annotate");
    assert!(rig.center_of("Loading image…").is_some());
    crate::canvas::draw_arrow(rig);

    bus.fail_blob(blob, "fixture photo unavailable");
    assert!(
        rig.images.wait_idle(std::time::Duration::from_secs(20)),
        "the canvas source refused the fetch"
    );
    rig.pump();
    assert!(rig.center_of("fixture photo unavailable").is_some());
    crate::canvas::draw_arrow(rig);

    bus.set_blob_for(source, blob, png(320, 160));
    rig.click_label("Retry image");
    settle_canvas(rig);
}

fn settle_image(rig: &mut Rig, key: ev_draw::image::ImageKey) {
    let started = std::time::Instant::now();
    loop {
        rig.pump();
        match rig.images.peek(key) {
            ImageState::Ready(_) => return,
            ImageState::Failed(reason) if reason.as_ref() != "the image was not requested" => {
                panic!("image load failed: {reason}");
            }
            _ => {}
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

const SHELL_JOURNAL: &str = include_str!("../../../ev-protocol/tests/fixtures/shell.jsonl");

fn request_shell_copy(rig: &mut Rig) {
    let id = common::screen::rows_where(
        rig,
        |body| matches!(body, RowBody::Tool(line) if &*line.name == "shell"),
    )[0]
    .1;
    let rect = common::screen::painted(rig, id).rect;
    rig.desk().focus_feed();
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
    )));
    rig.pump();
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('c'))
            .with_modifiers(Modifiers::META)
            .with_code(code::C),
    ));
    // Deliver the activation without letting the next frame drain the reply.
    assert!(rig.script.frame(rig.window));
}

fn hold_shell_reply(rig: &mut Rig) -> (ev_ui::ClipboardRequest, String) {
    request_shell_copy(rig);
    let inbox = rig.desk().inbox().clone();
    let started = std::time::Instant::now();
    loop {
        if let Some(mail) = inbox.pop() {
            let Mail::ShellCopy(request, Ok(text)) = mail else {
                panic!("expected a shell transcript");
            };
            assert!(text.starts_with("$ pwd"));
            return (request, text);
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn copying_a_shell_call_puts_its_whole_transcript_on_the_clipboard() {
    let mut rig = Rig::with_journal(SHELL_JOURNAL);
    request_shell_copy(&mut rig);
    let started = std::time::Instant::now();
    while rig.script.host().clipboard.is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "nothing reached the clipboard"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let text = rig.script.host().clipboard.clone().expect("a copy");
    assert!(text.starts_with("$ pwd; command -v luna"), "{text:?}");
    assert!(
        text.contains("23200") || text.contains(".agi.local"),
        "the output: {text:?}"
    );
}

#[test]
fn a_held_shell_transcript_cannot_overwrite_a_newer_copy() {
    let mut rig = Rig::with_journal(SHELL_JOURNAL);
    let inbox = rig.desk().inbox().clone();
    let (request, text) = hold_shell_reply(&mut rig);

    rig.desk().focus_composer();
    rig.nudge();
    rig.type_text("newer copy");
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("newer copy"));

    inbox.push(
        Mail::ShellCopy(request, Ok(text)),
        &rig.script.host().waker(),
    );
    rig.pump();
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("newer copy"));
}

#[test]
fn shell_replies_drained_together_keep_the_newer_intent() {
    let mut rig = Rig::with_journal(SHELL_JOURNAL);
    let (old, _) = hold_shell_reply(&mut rig);
    let (new, text) = hold_shell_reply(&mut rig);
    let inbox = rig.desk().inbox().clone();
    let waker = rig.script.host().waker();
    inbox.push(Mail::ShellCopy(new, Ok(text.clone())), &waker);
    inbox.push(Mail::ShellCopy(old, Ok("earlier result".into())), &waker);
    rig.pump();
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(text.as_str()));
}

#[test]
fn a_newer_copy_suppresses_a_shell_error_in_the_same_frame() {
    let mut rig = Rig::with_journal(SHELL_JOURNAL);
    let (request, _) = hold_shell_reply(&mut rig);
    let inbox = rig.desk().inbox().clone();
    rig.desk().focus_composer();
    rig.nudge();
    rig.type_text("newer copy");
    rig.cmd('a', code::A);

    inbox.push(
        Mail::ShellCopy(
            request,
            Err((ev_desk::app::NoticeHost::Window, "stale shell reply".into())),
        ),
        &rig.script.host().waker(),
    );
    rig.cmd('c', code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("newer copy"));
    assert!(rig.center_of("Could not copy: stale shell reply").is_none());
}

#[test]
fn a_shell_reply_leaves_an_already_sampled_paste_intact() {
    let mut rig = Rig::with_journal(SHELL_JOURNAL);
    let (request, transcript) = hold_shell_reply(&mut rig);
    let inbox = rig.desk().inbox().clone();
    rig.desk().focus_composer();
    rig.nudge();
    rig.script.host_mut().clipboard = Some("pasteboard sample".into());
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('v'))
            .with_modifiers(Modifiers::META)
            .with_code(code::V),
    ));
    inbox.push(
        Mail::ShellCopy(request, Ok(transcript.clone())),
        &rig.script.host().waker(),
    );
    rig.pump();

    assert_eq!(
        rig.desk().feed().expect("feed").composer.field.text(),
        "pasteboard sample"
    );
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(transcript.as_str())
    );
}

#[test]
fn a_click_on_the_row_outside_its_regions_toggles_the_child() {
    let (journal, _) = parent("fixture", "");
    let (mut rig, _bus) = Rig::with_children(&journal, "", &[]);
    let (index, id) = child_row(&mut rig, 0);
    let click = ev_ui::Click {
        hit: ev_ui::surface::SurfaceHit {
            index,
            id,
            present: true,
            hit: None,
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    assert!(rig.desk().feed().expect("feed").inline_open.contains(&id));
    // the row knows, so it draws its chevron open
    assert!(rig.desk().feed().expect("feed").inline_shown(id));
    rig.desk().feed_click(&click);
    assert!(!rig.desk().feed().expect("feed").inline_open.contains(&id));
    assert!(!rig.desk().feed().expect("feed").inline_shown(id));
}
