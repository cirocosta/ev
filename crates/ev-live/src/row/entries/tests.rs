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
            },
            NoteKind::Voice,
            "Voice started",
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
fn recall_rows_fold_every_fact_under_one_closed_line() {
    let source = "café\n".repeat(250);
    for count in [0, 1, 3, 4] {
        let recall = Recall {
            facts: (0..count)
                .map(|_| ev_protocol::Fact {
                    level: "project".into(),
                    text: source.clone(),
                    ..Default::default()
                })
                .collect(),
            more: 2,
            ..Default::default()
        };
        let mut pieces = Vec::new();
        memory_rows(std::iter::once(&recall), &mut pieces);
        let RowBody::Memory(head) = &pieces[0].body else {
            panic!("recall heading");
        };
        assert_eq!(
            head.available.as_deref(),
            Some("2 other memories available")
        );
        // the heading starts closed: a recall takes one line of the feed
        let fold = if count == 0 { Fold::None } else { Fold::Closed };
        assert_eq!(pieces[0].fold, fold);

        let mut facts = 0;
        let mut rebuilt = String::new();
        for piece in &pieces[1..] {
            let RowBody::MemoryFact(fact) = &piece.body else {
                panic!("unexpected recall row");
            };
            let text = fact.text();
            assert!(text.len() <= 1200 && text.lines().count() <= 40);
            if fact.range.start == 0 {
                facts += 1;
            }
            assert_eq!(piece.depth, 1);
            rebuilt.push_str(text);
        }
        assert_eq!(facts, count);
        assert_eq!(rebuilt, source.repeat(count));
    }
}

#[test]
fn recall_byte_limit_keeps_graphemes_that_fit() {
    for (prefix, cluster) in [(1199, "e\u{301}"), (1194, "👩‍💻"), (1199, " \u{301}")] {
        let source = format!("{}{cluster}z", "a".repeat(prefix));
        assert_eq!(fact_piece_end(&source), prefix, "{cluster:?}");
    }

    let source = format!("e{}", "\u{301}".repeat(1000));
    assert_eq!(fact_piece_end(&source), source.floor_char_boundary(1200));
}

#[test]
fn recall_rows_compare_only_the_piece_they_display() {
    let piece = |source: &str| MemoryFact {
        level: "project".into(),
        source: source.into(),
        range: 5..10,
    };
    assert_eq!(piece("old: café"), piece("new: café"));
    assert_ne!(piece("old: café"), piece("old: abced"));
}
