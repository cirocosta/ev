//! A barrier for "nothing was sent": the bus records commands off the UI
//! thread, so reading it right after an action proves nothing. The helper
//! sends one marker message from the box and waits until it arrived; the
//! hub keeps one session's commands in order, so a send the action caused
//! would be recorded before the marker.

use super::{Bus, Rig};
use ev_live::Command;

/// Asserts that no command was sent before this call. It ends by sending
/// a marker message, so call it last in a test.
pub fn nothing_was_sent(rig: &mut Rig, bus: &Bus) {
    let sending = rig.desk().feed().is_some_and(|f| f.composer.sending());
    assert!(!sending, "the box is sending something");
    // the box holds a send back while an image above it is still being
    // prepared or uploaded, and nothing sends it again: on a slow machine
    // the marker was refused and never arrived. wait for the images first
    rig.settle("the box's images are ready to go", |desk| {
        desk.feed()
            .is_none_or(|f| f.composer.attach.ready().is_ok())
    });
    if let Some(feed) = rig.desk().feed() {
        feed.composer.set_box("marker");
    }
    // a change made outside a frame needs a frame to be seen
    rig.nudge();
    rig.enter(false);
    rig.settle("the marker reached the source", |_| !bus.sent().is_empty());
    let texts: Vec<String> = bus
        .sent()
        .into_iter()
        .map(|command| match command {
            Command::Submit { text, .. } => text,
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(texts, ["marker"], "something was sent before the marker");
}
