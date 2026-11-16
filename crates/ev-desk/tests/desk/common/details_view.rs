//! The Details view as tests find it: its nodes right of the sidebar, and
//! a barrier for what reaches it after it shows. Its Memory section is
//! listed on the data plane once the view is on screen, and the answer
//! changes the section's height, moving every section under it: a
//! position read before the answer would be clicked after they moved.

use ev_draw::geom::Rect;

use super::Rig;

/// What the Memory section says once a source that keeps no memory
/// refused its listing.
pub const MEMORY_REFUSED: &str = "Could not load memory: this source keeps no memory";

/// The first node labeled `label` right of the sidebar: in the view.
pub fn node(rig: &Rig, label: &str) -> Option<Rect> {
    let from = rig.script.handler().app().sidebar_width();
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().x >= from)
        .map(|n| n.rect())
}

/// Pumps until the view draws a node labeled `label`.
pub fn wait_for(rig: &mut Rig, label: &str) {
    let started = std::time::Instant::now();
    loop {
        rig.pump();
        if node(rig, label).is_some() {
            return;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "never shown: {label:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Shows the Details view over a source that keeps no memory, and waits
/// until its Memory section has the refusal: the sections stay where they
/// are from then on, until the test changes something.
pub fn show(rig: &mut Rig) {
    rig.desk().show_details();
    rig.nudge();
    wait_for(rig, MEMORY_REFUSED);
}
