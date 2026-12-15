//! An image pasted with two session composers side by side goes to the
//! composer that has the keyboard, whichever pane it is in (#1242).

use crate::common;

use common::{Rig, journal_titled};
use ev_host::{Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};

const COMPOSER: &str = "Send a message, or / for commands";

/// The composers' left edges, left pane first.
fn composers(rig: &Rig) -> Vec<(f32, f32)> {
    // each composer has its field and, inside it, the placeholder: keep
    // the fields, the widest two
    let mut rects = rig.rects_of(COMPOSER);
    rects.sort_by(|a, b| b.2.total_cmp(&a.2));
    rects.truncate(2);
    let mut at: Vec<(f32, f32)> = rects
        .into_iter()
        .map(|(x, y, w, h)| (x + w / 2.0, y + h / 2.0))
        .collect();
    at.sort_by(|a, b| a.0.total_cmp(&b.0));
    at
}

/// How many attachment chips each pane holds, split at `middle`.
fn chips(rig: &Rig, middle: f32) -> (usize, usize) {
    let removes = rig.rects_of("Remove");
    let left = removes.iter().filter(|r| r.0 < middle).count();
    (left, removes.len() - left)
}

fn split() -> Rig {
    let journal = journal_titled("Left session", &[("hi", "hello")]);
    let neighbor = ev_live::SessionKey::new("alpha", "neighbor");
    let (mut rig, _) = Rig::with_children(&journal, "", &[("neighbor", &journal)]);
    rig.resize(1200.0, 800.0);
    rig.desk().set_sidebar_open(false);
    let left = rig.desk().panes().command();
    rig.desk().open_session_beside(left, &neighbor);
    rig.nudge();
    rig.settle("the neighbor is live", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().status == ev_live::Status::Live)
    });
    for _ in 0..4 {
        rig.nudge();
    }
    rig
}

#[test]
fn a_pasted_image_goes_to_the_focused_composer_in_either_pane() {
    let mut rig = split();
    let at = composers(&rig);
    assert_eq!(at.len(), 2, "two composers: {at:?}");
    let middle = f32::midpoint(at[0].0, at[1].0);
    for (n, (x, y)) in at.iter().enumerate() {
        rig.click(*x, *y);
        rig.pump();
        rig.queue_paste(None, Some(common::png(16, 16)));
        rig.queue_paste(None, Some(common::png(8, 8)));
        // the chips appear once the attachment worker has read the images
        let want = if n == 0 { (2, 0) } else { (2, 2) };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while chips(&rig, middle) != want && std::time::Instant::now() < deadline {
            rig.nudge();
        }
        assert_eq!(chips(&rig, middle), want, "after pasting in pane {n}");
    }
}

#[test]
fn expanding_a_draft_does_not_take_the_next_panes_typing() {
    let mut rig = split();
    let at = composers(&rig);
    rig.click(at[0].0, at[0].1);
    let left = rig.desk().active_key().unwrap().clone();
    rig.type_text("left");
    rig.queue_paste(None, Some(common::png(8, 8)));
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('g'))
            .with_modifiers(Modifiers::CTRL)
            .with_code(code::G),
    ));
    assert!(rig.script.frame(rig.window));

    // the other pane takes focus before the first editor declaration
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, at[1]).with_button(Button::Left),
        ));
    }
    rig.type_text("right");
    rig.type_text(" pane");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "right pane"
    );
    let tabs = rig.desk().tabs();
    let composer = &tabs.get(tabs.find(&left).unwrap()).unwrap().data.composer;
    assert_eq!(composer.attach.chips().len(), 1);
    assert_eq!(
        composer.draft.as_ref().unwrap().host.editor().text(),
        "left"
    );
}
