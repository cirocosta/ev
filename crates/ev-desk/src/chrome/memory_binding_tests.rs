//! A recreated panel cannot consume a callback for its old incarnation.

use super::*;

fn writing(text: &str) -> (Panel, Send) {
    let mut panel = Panel::default();
    panel.start_remember();
    let edit = panel.edit.as_mut().expect("editor");
    edit.state.set_text(text);
    let send = Send {
        kind: Kind::Remember,
        act: MemoryAct::Remember { text: text.into() },
        id: "".into(),
        text: text.into(),
        generation: edit.generation,
    };
    (panel, send)
}

#[test]
fn an_old_incarnation_cannot_finish_a_new_panels_first_ticket() {
    let (mut old, send) = writing("first fact");
    let old_ticket = old.track(&send);
    let (mut new, send) = writing("second fact");
    let _new_ticket = new.track(&send);
    new.answered(&old_ticket, Ok(None), "this machine");
    assert_eq!(
        new.edit.as_ref().map(|edit| edit.state.text()),
        Some("second fact")
    );
    assert!(
        new.edit.as_ref().expect("new editor").saving,
        "the old answer cannot settle the new write"
    );
}

#[test]
fn every_pending_kind_stays_uncertain_and_old_tickets_cannot_hold_new_busy_state() {
    let source = Arc::new(ev_live::Firehose::new(ev_live::Params {
        sessions: 0,
        ..ev_live::Params::default()
    }));
    source.pause_live();
    let hub = Hub::new(
        source.clone(),
        ev_live::Wakes::new(|| {}),
        ev_live::Config::default(),
    );
    let connection = Arc::new(ev_live::MemoryConnection::from_source(
        source,
        "alpha".into(),
    ));
    for kind in [
        Kind::Remember,
        Kind::Edit,
        Kind::Forget,
        Kind::Undo,
        Kind::Restore,
        Kind::Move,
        Kind::Accept,
        Kind::Reject,
        Kind::UndoMerge,
    ] {
        let (mut panel, mut send) = writing("kept input");
        send.kind = kind;
        send.id = "f".into();
        let old = panel.track(&send);
        let _other_old = panel.track(&send);
        let old_source = Arc::new(ev_live::Firehose::new(ev_live::Params {
            sessions: 0,
            ..ev_live::Params::default()
        }));
        old_source.pause_live();
        let old_connection = Arc::new(ev_live::MemoryConnection::from_source(
            old_source,
            "alpha".into(),
        ));
        for sent in panel.sent.values_mut() {
            sent.origin = Origin::Stopped(Some(Arc::clone(&old_connection)));
        }
        panel.rebind(
            &hub,
            &MemoryScope::Machine("alpha".into()),
            Arc::clone(&connection),
        );
        assert!(panel.notices.changed, "{kind:?}");
        assert!(
            panel.snap.rows.is_empty(),
            "warning must outlive a missing row"
        );
        let current = panel.track(&send);
        let before = panel.moves;
        panel.answered(&old, Ok(None), "this machine");
        assert_eq!(
            panel.moves, before,
            "old {kind:?} may only consume its ticket"
        );
        assert!(panel.busy.contains("f"));
        panel.answered(&current, Ok(None), "this machine");
        assert!(
            !panel.busy.contains("f"),
            "old {kind:?} tickets cannot keep a current row busy"
        );
        assert!(panel.notices.changed);
    }
}
