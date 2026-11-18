//! Appearance-only staging shares the ready scene constructor with real input.

use crate::app::Desk;

#[cfg(test)]
mod tests;

const SOURCE: &str = "```mermaid\nflowchart TB\nSource[Unsaved editor text] --> Parse[Bounded Markdown worker]\nParse --> Rows[Accepted preview rows]\nRows --> Diagram[Ready Mermaid canvas]\nDiagram --> Modal[Independent window fit]\n```\n\nThe document remains available behind the expanded diagram.\n";

pub(super) fn pose(desk: &mut Desk) {
    desk.reset_expansion_pose();
    desk.stage_file("README.md", SOURCE, crate::file_tabs::Staged::Normal);
    desk.toggle_file_preview();
}

pub(super) fn ready(desk: &mut Desk) -> bool {
    // sampling comes before the current-revision check, just as it does
    // before ordinary declaration and mail's empty-queue early return.
    desk.observe_expansion();
    let Some(tab) = desk
        .views
        .shown_file()
        .filter(|tab| tab.mode.shows_preview())
    else {
        return false;
    };
    let serial = tab.serial;
    let Some(preview) = tab.preview.as_ref() else {
        return false;
    };
    if preview.shown().is_none() || preview.asking() || !preview.drawn() {
        return false;
    }
    let Some(&row) = preview.document().ids.first() else {
        return false;
    };
    let Some(key) = preview.expansion_key(row) else {
        return false;
    };
    if let Some(view) = &preview.expanded {
        return desk.expansion_pose_owned(serial) && view.pose_ready(key, preview.document());
    }
    if desk.open_ready_expansion(serial, row) {
        desk.again = true;
    }
    false
}

pub(super) fn check(desk: &mut Desk) -> Result<(), String> {
    if !ready(desk) {
        return Err("expanded pose has no current ready canvas".into());
    }
    desk.shown_preview()
        .and_then(|preview| preview.expanded.as_ref())
        .ok_or("expanded owner absent")?
        .check_pose()
}
