//! An image pasted with two session composers side by side goes to the
//! composer that has the keyboard, whichever pane it is in (#1242).

use crate::common;

use common::{Rig, journal_titled};
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers};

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

#[test]
fn a_pasted_image_goes_to_the_focused_composer_in_either_pane() {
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
    let at = composers(&rig);
    assert_eq!(at.len(), 2, "two composers: {at:?}");
    let middle = f32::midpoint(at[0].0, at[1].0);
    for (n, (x, y)) in at.iter().enumerate() {
        rig.click(*x, *y);
        rig.pump();
        rig.script.host_mut().clipboard_image = Some(common::png(16, 16));
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::char('v')).with_modifiers(Modifiers::META),
        ));
        // the chip appears once the attachment worker has read the image
        let want = if n == 0 { (1, 0) } else { (1, 1) };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while chips(&rig, middle) != want && std::time::Instant::now() < deadline {
            rig.nudge();
        }
        assert_eq!(chips(&rig, middle), want, "after pasting in pane {n}");
    }
}
