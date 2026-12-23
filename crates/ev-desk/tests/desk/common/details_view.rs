//! The Details view as tests find it: its nodes right of the sidebar.

use ev_draw::geom::Rect;

use super::Rig;

/// The first node labeled `label` right of the sidebar: in the view.
pub fn node(rig: &Rig, label: &str) -> Option<Rect> {
    let from = rig.script.handler().app().sidebar_width();
    super::screen::node_from(rig, label, from)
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
