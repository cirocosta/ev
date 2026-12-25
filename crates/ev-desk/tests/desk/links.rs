//! The links of an answer by what the server's marks say they are: a file
//! of the workspace, another session, a shell run the answer cites. The
//! journal is the data plane's `refs` fixture, with the run far above the
//! answer so a scroll to it can be seen.

use crate::common;

use common::Rig;
use ev_desk::feed::hit::Hit;
use ev_desk::views::Body;
use ev_live::RowBody;
use ev_live::row::model::LinkTarget;
use ev_ui::Click;
use ev_ui::surface::SurfaceHit;
use serde_json::Value;

const REFS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../ev-live/tests/fixtures/refs.jsonl"
);

/// The `refs` journal with `filler` answers of the same turn between the
/// shell run and the answer that cites it.
fn journal(filler: usize) -> String {
    let text = std::fs::read_to_string(REFS).expect("the refs fixture");
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).expect("an event"))
        .collect();
    // 1..=5: session, turn start, prompt, the call and its result;
    // 6: the answer with marks; 7: the turn's end
    let mut out: Vec<Value> = lines[..5].to_vec();
    for n in 0..filler {
        out.push(serde_json::json!({
            "type": "message",
            "message": {"role": "assistant", "text": format!("An answer in between, number {n}.")},
            "time": "2026-10-20T12:00:02Z"
        }));
    }
    out.extend(lines[5..].iter().cloned());
    out.iter()
        .enumerate()
        .map(|(n, e)| {
            let mut e = e.clone();
            e["seq"] = (n + 1).into();
            e.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The index of the answer that holds the links, and its spans by target.
fn linked(rig: &mut Rig) -> (usize, Vec<(usize, Option<LinkTarget>)>) {
    let feed = rig.desk().feed().expect("feed");
    feed.snapshot()
        .rows
        .iter()
        .enumerate()
        .find_map(|(at, r)| match &*r.body {
            RowBody::Text(t) if t.spans.iter().any(|s| s.link.is_some()) => Some((
                at,
                t.spans
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.link.is_some())
                    .map(|(n, s)| (n, s.target.as_deref().cloned()))
                    .collect(),
            )),
            _ => None,
        })
        .expect("the answer with links")
}

fn click_span(rig: &mut Rig, index: usize, span: usize) {
    let (id, _) = {
        let feed = rig.desk().feed().expect("feed");
        (feed.row(index).expect("row").id.0, 0)
    };
    let click = Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(Hit::Link(u32::try_from(span).expect("small")).id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    rig.nudge();
}

fn span_of(spans: &[(usize, Option<LinkTarget>)], pick: impl Fn(&LinkTarget) -> bool) -> usize {
    spans
        .iter()
        .find(|(_, t)| t.as_ref().is_some_and(&pick))
        .expect("a span with that target")
        .0
}

#[test]
fn right_click_copies_the_address_of_the_rendered_link() {
    copy_link_addresses(false);
}

#[test]
fn a_batched_right_click_replaces_an_open_link_menu() {
    copy_link_addresses(true);
}

fn copy_link_addresses(replace: bool) {
    use ev_host::{Button, Event, Pointer, PointerKind};

    let mut rig = Rig::with_journal(&common::journal(&[(
        "links",
        "[local label](file:///tmp/a%20b.md#L2) and [web label](https://example.com/a?q=1#b)",
    )]));
    let (index, spans) = linked(&mut rig);
    assert_eq!(spans.len(), 2);
    for ((span, _), expected) in spans
        .into_iter()
        .zip(["file:///tmp/a%20b.md#L2", "https://example.com/a?q=1#b"])
        .rev()
    {
        let point = {
            use ev_draw::geom::Point;
            let surface = rig.desk().feed().expect("feed").view().surface();
            let row = surface
                .shown_rows()
                .find(|r| r.index == index)
                .expect("shown");
            let hit = Hit::Link(u32::try_from(span).expect("small")).id();
            let steps = |end| {
                std::iter::successors(Some(1.0), |n| Some(n + 2.0)).take_while(move |&n| n < end)
            };
            steps(row.rect.h)
                .flat_map(|y| {
                    steps(row.rect.w).map(move |x| Point::new(row.rect.x + x, row.rect.y + y))
                })
                .find(|&p| surface.hit(p).is_some_and(|h| h.hit == Some(hit)))
                .expect("drawn link")
        };
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (point.x, point.y),
        )));
        rig.pump();
        for kind in [PointerKind::Down, PointerKind::Up] {
            let mut pointer = Pointer::new(kind, (point.x, point.y));
            pointer.button = Some(Button::Right);
            pointer.clicks = 1;
            rig.send(Event::Pointer(pointer));
            if kind == PointerKind::Down && !replace {
                rig.pump();
            }
        }
        // Hover at frame time is elsewhere; only the routed release names the link.
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (point.x, point.y + 200.0),
        )));
        rig.pump();
        assert!(
            rig.center_of("Copy Link Address").is_some(),
            "menu for {expected}"
        );
        if replace && expected.starts_with("https:") {
            // Leave the first menu open. The next link is to its left.
            continue;
        }
        rig.click_label("Copy Link Address");
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
        assert_eq!(rig.opened(), Vec::<String>::new());
        assert!(rig.desk().file_tabs().is_empty());
    }
}

#[test]
fn a_file_link_opens_the_file_in_a_tab() {
    let (mut rig, bus) = Rig::with_bus(&journal(0));
    let (index, spans) = linked(&mut rig);
    let span = span_of(&spans, |t| matches!(t, LinkTarget::File { .. }));
    click_span(&mut rig, index, span);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    assert_eq!(bus.file_calls()[0].0, "x.go");
    assert_eq!(rig.desk().file_tabs().len(), 1);
    assert_eq!(rig.desk().notice(), None);
    assert_eq!(rig.opened(), Vec::<String>::new(), "no URL opened");
}

#[test]
fn a_session_link_waits_for_a_machine_to_list_that_session() {
    let mut rig = Rig::with_journal(&journal(0));
    let (index, spans) = linked(&mut rig);
    let span = span_of(&spans, |t| matches!(t, LinkTarget::Session { .. }));
    assert!(!rig.desk().wants("abc123"));
    click_span(&mut rig, index, span);
    assert!(
        rig.desk().wants("abc123"),
        "the session the mark names is wanted"
    );
    assert_eq!(rig.opened(), Vec::<String>::new());
}

#[test]
fn a_shell_ref_scrolls_to_the_row_of_its_call_and_an_unresolved_one_does_nothing() {
    let mut rig = Rig::with_journal(&journal(80));
    let (index, spans) = linked(&mut rig);
    let span = span_of(&spans, |t| {
        matches!(t, LinkTarget::Shell { row: Some(_), .. })
    });
    let LinkTarget::Shell {
        row: Some(call), ..
    } = spans
        .iter()
        .find_map(|(n, t)| (*n == span).then(|| t.clone()).flatten())
        .expect("target")
    else {
        unreachable!()
    };
    // the reader is at the answer, far below the call
    let call_index = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .position(|r| r.id == call)
            .expect("the call's row")
    };
    rig.click_label("Jump to latest");
    rig.settle("the answer is in view", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .layout()
                .is_some_and(|l| l.rows_in_view.contains(&index))
        })
    });
    {
        let feed = rig.desk().feed().expect("feed");
        let layout = feed.view().layout().expect("laid out");
        assert!(
            !layout.rows_in_view.contains(&call_index),
            "the call is out of view before the click"
        );
    }
    click_span(&mut rig, index, span);
    rig.settle("the call is in view", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .layout()
                .is_some_and(|l| l.rows_in_view.contains(&call_index))
        })
    });
    // a reference the session holds no call for opens nothing
    let unresolved = spans
        .iter()
        .find_map(|(n, t)| t.is_none().then_some(*n))
        .expect("the reference the server did not resolve");
    click_span(&mut rig, index, unresolved);
    assert_eq!(rig.opened(), Vec::<String>::new(), "`ev:` is no URL");
    assert_eq!(rig.desk().notice(), None);
}

#[test]
fn only_web_and_mail_links_reach_the_system_and_a_bare_path_is_a_file() {
    let (_, journal) = (
        0,
        common::journal(&[(
            "links",
            "[web](https://example.com/a) [mail](mailto:me@example.com) \
         [js](javascript:alert(1)) [local](file:///etc/passwd) [ref](ev:ref/sh9) \
         [guide](docs/guide.md#L3)",
        )]),
    );
    let mut rig = Rig::with_journal(&journal);
    let (index, spans) = linked(&mut rig);
    assert_eq!(spans.len(), 6, "{spans:?}");
    let mut notices = Vec::new();
    for (n, _) in &spans {
        click_span(&mut rig, index, *n);
        notices.push(rig.desk().notice().map(str::to_owned));
    }
    assert_eq!(
        rig.opened(),
        vec![
            "https://example.com/a".to_owned(),
            "mailto:me@example.com".to_owned()
        ],
        "javascript:, file: and ev: are never handed to the system"
    );
    // the bare path is the file action, with its line
    assert_eq!(notices.last().cloned().flatten(), None);
    let desk = rig.desk();
    let views = desk.views();
    let source = desk
        .preview_source(views.shown.unwrap())
        .expect("expected a preview tab");
    let Body::File(tab) = &views.get(source).unwrap().body else {
        panic!("expected its source tab");
    };
    assert_eq!(tab.identity.path, "docs/guide.md");
}

#[test]
fn a_link_to_a_file_at_a_line_or_with_an_escape_opens_the_file() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[(
        "links",
        "[a](main.go:12) [b](src/main.go:12:5) [c](docs/my%20notes.txt) [d](localhost:3000) \
         [e](lib.rs:3-9) [f](Makefile:7) [g](HTTPS://a.test:80)",
    )]));
    let (index, spans) = linked(&mut rig);
    for (span, _) in &spans {
        click_span(&mut rig, index, *span);
    }
    let files: Vec<_> = bus.file_calls().into_iter().map(|call| call.0).collect();
    assert_eq!(
        files,
        [
            "main.go",
            "src/main.go",
            "docs/my notes.txt",
            "lib.rs",
            "Makefile"
        ]
    );
    assert_eq!(rig.opened(), Vec::<String>::new());
}
