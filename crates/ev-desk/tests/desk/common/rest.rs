//! Whether the window rests: what it was given is drawn and it asks for
//! no frame. A failure names the cause of the last frame drawn, as the
//! trace line does.

use super::Rig;

/// Draws what is pending and fails unless the window then asks for no
/// frame; `after` says what came before, for the message.
pub fn assert_rests(rig: &mut Rig, after: &str) {
    let drawn = rig.pump();
    let asks = rig
        .script
        .window(rig.window)
        .is_some_and(ev_host::ScriptWindow::frame_requested);
    let cause = rig.script.handler().stats().cause;
    assert!(
        !asks && drawn < 400,
        "{after}: the window keeps drawing ({drawn} frames, the last for {cause})"
    );
}
