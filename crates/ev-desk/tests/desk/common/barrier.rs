//! A barrier for "nothing was sent": the bus records commands off the UI
//! thread, so reading it right after an action proves nothing. The helper
//! queues one marker through the hub and waits until it arrives; the
//! hub keeps one session's commands in order, so a send the action caused
//! would be recorded before the marker.

use super::{Bus, Rig};
use ev_live::Command;

/// Asserts that no command was sent before this call. It ends by sending
/// a marker message, so call it last in a test.
pub fn nothing_was_sent(rig: &mut Rig, bus: &Bus) {
    let sending = rig.desk().feed().is_some_and(|f| f.composer.sending());
    assert!(!sending, "the box is sending something");
    // Don't drive the field: it may be absent, and the marker must not
    // depend on the draft's image uploads or focus.
    let key = rig.desk().active_key().unwrap().clone();
    rig.desk().hub().request(
        &key,
        Command::Submit {
            text: "marker".into(),
            id: "test-no-send-barrier".into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
            take_control: false,
        },
    );
    rig.settle("the marker reached the source", |_| {
        bus.sent()
            .iter()
            .any(|c| matches!(c, Command::Submit { id, .. } if id == "test-no-send-barrier"))
    });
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
