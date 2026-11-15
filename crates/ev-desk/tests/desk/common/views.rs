//! Finding things in the views the window opens over a conversation.

use ev_draw::geom::Rect;

use super::Rig;

/// The first node labeled `label` that lies below the strip and the Files
/// view's location row: a row of the tree, not a tab of the strip.
pub fn tree_node(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().y >= 90.0)
        .map(|n| n.rect())
}
