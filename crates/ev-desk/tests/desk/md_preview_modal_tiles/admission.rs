use crate::common::image_queue::{free_slot, release_workers, saturate};
use crate::common::preview_expand::{fixture_source, wide_source};

use super::*;

fn deferred_overview() -> (TimelineRig, [mpsc::Sender<()>; 2]) {
    let mut rig = fixture_source(&wide_source());
    let held = saturate(&mut rig);
    let point = body(&mut rig);
    pointer(&mut rig, PointerKind::Down, Button::Left, point);
    pointer(&mut rig, PointerKind::Up, Button::Left, point);
    rig.pump();
    assert!(rig.script.handler().stats().render.images_missing > 0);
    (rig, held)
}

#[test]
fn visible_overview_retries_when_one_slot_opens() {
    let (mut rig, held) = deferred_overview();
    rig.images
        .insert_rgba(ImageKey::of(b"unrelated"), 1, 1, vec![0; 4])
        .unwrap();
    assert!(rig.script.wake_pending());
    assert_eq!(rig.pump(), 0, "unrelated image wake while still full");
    free_slot(&mut rig);
    assert_eq!(
        rig.images.stats().pending,
        1026,
        "retry the visible overview"
    );
    release_workers(&mut rig, held);
    assert_eq!(rig.script.handler().stats().render.images_missing, 0);
    assert_rests(&mut rig, "resumed modal overview");
}

#[test]
fn a_hidden_or_closed_overview_stays_idle_when_a_slot_opens() {
    for leave in [
        Event::Visibility(false),
        Event::Key(ev_host::KeyEvent::new(
            ev_host::KeyState::Down,
            ev_host::Key::Escape,
        )),
    ] {
        let (mut rig, held) = deferred_overview();
        rig.send(leave);
        rig.pump();
        let frames = rig.frames();
        free_slot(&mut rig);
        assert_eq!(rig.images.stats().pending, 1025);
        assert_eq!(rig.frames(), frames);
        assert!(!rig.script.window(rig.window).unwrap().frame_requested());
        release_workers(&mut rig, held);
    }
}

#[test]
fn visible_detail_retries_when_one_slot_opens() {
    let mut rig = fixture(None);
    let overview = modal_keys(&rig);
    let held = saturate(&mut rig);
    let at = anchor(&rig);
    rig.send(Event::Magnify(Magnify::new(7.0, at)));
    rig.pump();
    assert!(modal_keys(&rig).is_subset(&overview));
    free_slot(&mut rig);
    assert_eq!(rig.images.stats().pending, 1026, "retry the visible detail");
    release_workers(&mut rig, held);
    assert!(modal_keys(&rig).difference(&overview).next().is_some());
    assert_rests(&mut rig, "resumed modal detail");
}

#[test]
fn fitting_cancels_deferred_detail_before_a_slot_opens() {
    let mut rig = fixture(None);
    let held = saturate(&mut rig);
    let at = anchor(&rig);
    rig.send(Event::Magnify(Magnify::new(7.0, at)));
    rig.pump();
    fit(&mut rig);
    rig.pump();
    let frames = rig.frames();
    free_slot(&mut rig);
    assert_eq!(rig.images.stats().pending, 1025);
    assert_eq!(rig.frames(), frames, "a retired pose cannot force a retry");
    release_workers(&mut rig, held);
    assert_rests(&mut rig, "retired modal detail");
}
