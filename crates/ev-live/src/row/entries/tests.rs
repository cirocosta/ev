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
    let edit = Note::FileEdit {
        time,
        edit: ev_protocol::FileEdit {
            client: "me".into(),
            edit: ev_protocol::EditFacts {
                path: "/work/a.rs".into(),
                added: 2,
                removed: 1,
                ..Default::default()
            },
        },
    };
    assert_eq!(
        &*note_row(&edit, None, "/work").text,
        "Human edit by me: ./a.rs (+2, -1)"
    );
}
