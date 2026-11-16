//! Search follows only accepted preview revisions, including edits made
//! while the preview is visible and a superseded derivation is pending.

use crate::common::Rig;
use crate::md_preview::{shown, toggle, with_file};
use ev_host::{Key, KeyEvent, KeyState, TextEvent, code};

fn insert(rig: &mut Rig, text: &str) {
    let doc = rig
        .desk()
        .shown_file_tab_mut()
        .expect("file")
        .host
        .editor_mut()
        .document_mut();
    let cx = ev_edit::doc::Cx::default();
    doc.key(&KeyEvent::new(KeyState::Down, Key::char('i')), &cx);
    doc.text_event(&TextEvent::Commit(text.into()), &cx);
    doc.key(&KeyEvent::new(KeyState::Down, Key::Escape), &cx);
}

fn scan_finished(rig: &mut Rig) {
    rig.settle("search is current for the accepted preview", |desk| {
        desk.shown_preview_mut()
            .and_then(|p| p.search())
            .is_some_and(|s| !s.scanning() && !s.is_stale())
    });
}

#[test]
fn search_rescans_accepted_edits_and_ignores_a_superseded_document() {
    let (mut rig, _bus) = with_file("README.md", "needle old\n");
    toggle(&mut rig);
    shown(&mut rig);
    rig.cmd('f', code::F);
    rig.type_text("needle");
    scan_finished(&mut rig);
    let (epoch, row) = {
        let search = rig
            .desk()
            .shown_preview_mut()
            .and_then(|p| p.search())
            .expect("search");
        assert_eq!(search.set().len(), 1);
        (
            search.set().epoch(),
            search.set().get(0).expect("match").row,
        )
    };
    rig.desk().md_gate().hold(true);
    insert(&mut rig, "needle ");
    rig.nudge();
    rig.settle("the edited document is requested", |desk| {
        desk.shown_preview()
            .is_some_and(ev_desk::md_preview::MdPreview::asking)
    });
    insert(&mut rig, "needle ");
    let consumed = rig.desk().md_previews_consumed();
    rig.desk().md_gate().pass(1);
    rig.settle("the superseded answer was consumed", |desk| {
        desk.md_previews_consumed() > consumed
    });
    {
        let search = rig
            .desk()
            .shown_preview_mut()
            .and_then(|p| p.search())
            .expect("search");
        assert_eq!(
            search.set().epoch(),
            epoch,
            "a rejected document cannot invalidate the search"
        );
        assert_eq!(search.set().get(0).expect("match").row, row);
    }
    rig.desk().md_gate().hold(false);
    shown(&mut rig);
    scan_finished(&mut rig);
    let preview = rig.desk().shown_preview_mut().expect("preview");
    let ids: Vec<_> = preview.document().rows.iter().map(|r| r.id.0).collect();
    let search = preview.search().expect("search");
    assert_eq!(
        search.set().len(),
        3,
        "accepted edits refresh the match count"
    );
    assert_ne!(search.set().epoch(), epoch);
    for at in 0..search.set().len() {
        let found = search.set().get(at).expect("match");
        assert_ne!(found.row, row, "the old content id must not survive");
        assert!(
            ids.contains(&found.row),
            "every match belongs to the accepted document"
        );
    }
}
