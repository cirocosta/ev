use ev_protocol::{ForkCreated, ForkOrigin, ModeTransition, Time, Voice};

use super::*;

#[test]
#[allow(clippy::too_many_lines)] // a table of every note
fn every_note_has_a_row_with_the_products_words() {
    let time = Time::default();
    let mail = ev_protocol::peer::Mail {
        from: ev_protocol::peer::PeerAddress {
            machine: String::new(),
            session: "abcdefghijklmnopqrstuvwxyz".into(),
        },
        text: "hello there".into(),
        ..Default::default()
    };
    let notes = [
        (
            Note::ModeTransition {
                time,
                transition: ModeTransition::PlanEntered,
            },
            NoteKind::Mode,
            "Entered Plan mode",
        ),
        (
            Note::PeerMail {
                time,
                mail: Box::new(mail),
                delivered: true,
            },
            NoteKind::Mail,
            "Mail from session abcdefghijkl",
        ),
        (
            Note::PeerMailHistory {
                time,
                text: "old".into(),
            },
            NoteKind::Mail,
            "Mail",
        ),
        (
            Note::ForkCreated {
                time,
                fork: ForkCreated {
                    title: "T".into(),
                    ..Default::default()
                },
                anchor: None,
            },
            NoteKind::Fork,
            "Created fork: T",
        ),
        (
            Note::ForkOrigin {
                time,
                origin: ForkOrigin {
                    title: "O".into(),
                    ..Default::default()
                },
            },
            NoteKind::Fork,
            "Forked from O",
        ),
        (
            Note::DiagramRepair(Box::default()),
            NoteKind::Diagram,
            "Diagram repair update",
        ),
        (
            Note::Discard {
                time,
                text: "x".into(),
                reason: "restarted".into(),
                input: String::new(),
            },
            NoteKind::Discard,
            "Discarded \"x\": restarted",
        ),
        (
            Note::CompactRequested { time },
            NoteKind::CompactRequested,
            "/compact",
        ),
        (
            Note::Compact {
                time,
                summary: String::new(),
                call: None,
                tokens: (0, 0),
            },
            NoteKind::Compact,
            "Earlier messages compacted for the model",
        ),
        (Note::Close { time }, NoteKind::Close, "Session closed"),
        (
            Note::Voice {
                time,
                voice: Voice {
                    action: ev_protocol::VOICE_START.into(),
                    ..Default::default()
                },
                pending: false,
                delegated: false,
                lasted: None,
            },
            NoteKind::Voice,
            "Live voice",
        ),
        (
            Note::Error(ev_protocol::FoldError {
                seq: 7,
                message: "bad".into(),
            }),
            NoteKind::Error,
            "Could not read event 7: bad",
        ),
    ];
    for (note, kind, text) in notes {
        let row = note_row(&note, None, "/work");
        assert_eq!((row.kind, &*row.text), (kind, text), "{note:?}");
    }
    let edit = |client: &str| Note::FileEdit {
        time,
        edit: ev_protocol::FileEdit {
            client: client.into(),
            edit: ev_protocol::EditFacts {
                path: "/work/a.rs".into(),
                added: 2,
                removed: 1,
                ..Default::default()
            },
        },
    };
    // a viewer's save is the reader's own edit; the id of the client is
    // not shown, and the counts are drawn by the row, not in its text
    for viewer in ["ev-desk-10ce-18e85754e3232ba8", "ev-view-1-2"] {
        let row = note_row(&edit(viewer), None, "/work");
        assert_eq!(&*row.text, "You edited ./a.rs", "{viewer}");
        assert_eq!(row.lines, (2, 1));
    }
    let other = note_row(&edit("ev-cli-7"), None, "/work");
    assert_eq!(&*other.text, "Edited outside the session: ./a.rs");
    assert_eq!(other.lines, (2, 1));
}

#[test]
fn query_projection_keeps_source_and_inline_semantics() {
    use crate::row::SpanStyle;

    let source = "  Use **this** and `--locked`, see [the guide](https://example.com).  ";
    let query = query_row(
        &Query {
            question: source.into(),
            ..Query::default()
        },
        None,
    );
    assert_eq!(query.question.as_ref(), source);
    assert_eq!(query.words(), "Use this and --locked, see the guide.");
    let (words, spans) = query.inline().expect("styled paragraph");
    let styled = spans
        .iter()
        .map(|span| {
            (
                &words[span.range.start as usize..span.range.end as usize],
                span.style.0,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        styled,
        [("this", SpanStyle::BOLD), ("--locked", SpanStyle::CODE)]
    );
    assert!(
        spans
            .iter()
            .all(|span| span.link.is_none() && span.target.is_none())
    );

    for (source, expected) in [
        ("  Plain question?  ", "Plain question?"),
        (
            "First paragraph.\n\nSecond **paragraph**.",
            "First paragraph.\n\nSecond **paragraph**.",
        ),
        ("- first\n- second", "- first\n- second"),
    ] {
        let query = query_row(
            &Query {
                question: source.into(),
                ..Query::default()
            },
            None,
        );
        assert_eq!(query.question.as_ref(), source);
        assert_eq!(query.words(), expected);
        assert!(query.inline().is_none());
    }
    let linked = query_row(
        &Query {
            question: "See [the guide](https://example.com).".into(),
            ..Query::default()
        },
        None,
    );
    let (words, spans) = linked.inline().expect("link text transformed");
    assert_eq!(words, "See the guide.");
    assert_eq!(spans, []);
    // The public helper still preserves a parsed block's trailing-space trim.
    assert_eq!(
        crate::row::inline_paragraph("Plain question? ")
            .unwrap()
            .0
            .as_ref(),
        "Plain question?"
    );
}
