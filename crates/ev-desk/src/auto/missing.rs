//! synthetic Missing Details uses the real supervisor and Folder, without command requests.

use crate::app::Desk;
use ev_draw::geom::Rect;
use ev_live::{SessionKey, SessionStatus, Status};
use ev_ui::Ui;
use serde_json::Value;
use std::sync::Arc;

#[cfg(test)]
mod tests;

const WHY: &str = "no such session (404): alpha has not created its journal yet";
const DRAFT: &str = "Keep this draft while the session is unavailable.";

pub(super) fn source() -> (crate::staged::Staged, SessionKey) {
    let (source, key) = crate::staged::single(
        (crate::staged_feed::ID.to_owned(), Vec::new()),
        "Missing session (synthetic)",
        SessionStatus::Idle,
    );
    (source.missing_reason(WHY), key)
}

pub(super) fn world_ready(desk: &mut Desk) -> bool {
    if !desk.sidebar_open()
        || !desk
            .sidebar()
            .view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty())
        || desk.hub().projects().generation() == 0
        || desk.hub().projects_asking()
        || desk.pictures_pending() != 0
    {
        return false;
    }
    desk.feed().is_some_and(|f| {
        let latest = f.slot().load();
        matches!(&latest.status, Status::MissingReason(why) if &**why == WHY)
            && latest.seq == 0
            && latest.reset_epoch == 0
            && !latest.closed
            && latest.rows.is_empty()
            && latest.approval.is_none()
            && latest.question.is_none()
            && Arc::ptr_eq(f.snapshot(), &latest)
            && Arc::ptr_eq(f.facts(), &latest)
            && !f.composer.is_deciding()
            && f.composer.error().is_none()
            && f.view()
                .layout()
                .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    })
}

pub(super) fn pose(desk: &mut Desk) {
    desk.clear_views();
    if let Some(feed) = desk.feed() {
        feed.composer.field.set_text(DRAFT);
    }
    desk.show_details();
}

pub(super) fn ready(desk: &mut Desk) -> bool {
    world_ready(desk)
        && desk
            .active_key()
            .is_some_and(|key| desk.views.details_shown_of(key))
        && desk
            .feed()
            .is_some_and(|f| f.composer.field.text() == DRAFT)
}

fn bounds(layout: &Value, text: &str) -> Result<Rect, String> {
    let node = layout["nodes"]
        .as_array()
        .ok_or("missing layout nodes")?
        .iter()
        .find(|n| n["text"].as_str() == Some(text))
        .ok_or_else(|| format!("missing full declaration: {text}"))?;
    if node.get("cut").is_some() {
        return Err(format!("clipped declaration: {text}"));
    }
    let [x, y, w, h]: [f32; 4] =
        serde_json::from_value(node["rect"].clone()).map_err(|e| e.to_string())?;
    let rect = Rect::new(x, y, w, h);
    if x < crate::theme::size::INLINE_NAVIGATION
        || y < 40.0
        || w <= 0.0
        || h <= 0.0
        || x + w > 640.0
        || y + h > 800.0
    {
        return Err(format!(
            "declaration outside main viewport: {text}: {rect:?}"
        ));
    }
    let lines = node["lines"].as_u64().ok_or("missing wrapped line count")?;
    let line_height = node["line_height"].as_f64().ok_or("missing line height")?;
    #[allow(clippy::cast_precision_loss)]
    if lines == 0 || (lines as f64) * line_height > f64::from(h) + 0.5 {
        return Err(format!("line block exceeds declaration: {text}"));
    }
    Ok(rect)
}

pub(super) fn check(desk: &mut Desk, ui: &Ui) -> Result<(), String> {
    if !ready(desk) {
        return Err("Missing Details no longer matches its exact source".into());
    }
    // the previous presented frame is the stable pose, not this declaration.
    let layout: Value = serde_json::from_str(&ui.layout_json()).map_err(|e| e.to_string())?;
    if layout["window"] != serde_json::json!([640, 800]) || layout["scale"] != 2 {
        return Err(format!(
            "unexpected actual window/scale: {} @ {}",
            layout["window"], layout["scale"]
        ));
    }
    let state = bounds(&layout, "Stopped")?;
    let reason = bounds(&layout, WHY)?;
    if reason.x < state.x + state.w || reason.y < state.y - 0.5 {
        return Err("reason overlaps the state word".into());
    }
    eprintln!(
        "synthetic Missing Details: actual640x800@2, Stopped={state:?}, full reason={reason:?}; seq0/epoch0/closed=false, draft retained behind Details; no command requests"
    );
    Ok(())
}
