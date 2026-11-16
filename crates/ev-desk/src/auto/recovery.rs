//! appearance-only recovery invokes the real consumer and synthetic provider reads.

use crate::{app::Desk, settings::Tab};
use ev_draw::geom::Rect;
use ev_live::Status;
use ev_ui::Ui;
use serde_json::Value;
use std::sync::Arc;

#[cfg(test)]
mod tests;

const NOTICE: &str = "Cannot open connection settings: the originating machine is unknown.";

pub(super) fn world_ready(desk: &mut Desk) -> bool {
    desk.sidebar_open()
        && desk.sidebar().snapshot().total == 3
        && desk.hub().projects().generation() == 3
        && !desk.hub().projects_asking()
        && desk
            .sidebar()
            .view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
        && desk.feed().is_some_and(|f| {
            let current = f.slot().load();
            matches!(current.status, Status::Live)
                && Arc::ptr_eq(f.snapshot(), &current)
                && Arc::ptr_eq(f.facts(), &current)
                && f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
        })
}

pub(super) fn pose(desk: &mut Desk, refused: bool) {
    desk.clear_views();
    desk.set_settings_tab(Tab::General);
    desk.recover_connection((!refused).then(|| Arc::from("beta")), Arc::from("router"));
}

pub(super) fn provider_ready(desk: &Desk, machine: &str) -> bool {
    let state = &desk.settings.providers;
    desk.settings_open()
        && desk.settings.tab == Tab::Providers
        && state.machine.as_deref() == Some(machine)
        && !state.busy
        && !state.recovery_pending()
        && state
            .reply
            .as_ref()
            .is_some_and(|r| r.snapshot.revision == "r1")
        && state
            .connection
            .and_then(|i| state.draft.connections.get(i))
            .is_some_and(|c| c.id == "router")
        && state.conn[0].text() == "Router"
        && state.conn[3].text() == "router"
        && state.key.is_empty()
        && !state.dirty
        && !state.invalid_budget
        && state.recovery_notice().is_none()
}

pub(super) fn finish(desk: &mut Desk) {
    // changing from beta forces a read from this world's alpha, rather
    // than reusing the prior world's retained provider configuration.
    desk.recover_connection(Some(Arc::from("alpha")), Arc::from("router"));
}

pub(super) fn ready(desk: &mut Desk, refused: bool) -> bool {
    // a showcase without file paths has no file read to await.
    let settings = &desk.settings;
    let files = !settings.busy
        && (settings.files.settings.is_none()
            || settings.snapshot.is_some()
            || !settings.status.is_empty())
        && !settings.shortcuts.busy
        && (settings.files.shortcuts.is_none()
            || settings.shortcuts.snap.is_some()
            || settings.shortcuts.error.is_some());
    if !world_ready(desk) || !files {
        return false;
    }
    if refused {
        desk.settings_open()
            && desk.settings.tab == Tab::General
            && desk.settings.providers.recovery_notice() == Some(NOTICE)
            && !desk.settings.providers.recovery_pending()
            && !desk.settings.providers.busy
    } else {
        provider_ready(desk, "alpha")
    }
}

fn bounds(layout: &Value, text: &str, width: f32, height: f32) -> Result<Rect, String> {
    let node = layout["nodes"]
        .as_array()
        .ok_or("missing nodes")?
        .iter()
        .find(|n| n["text"].as_str() == Some(text))
        .ok_or_else(|| format!("missing full declaration: {text}"))?;
    if node.get("cut").is_some() {
        return Err(format!("clipped declaration: {text}"));
    }
    let [x, y, w, h]: [f32; 4] =
        serde_json::from_value(node["rect"].clone()).map_err(|e| e.to_string())?;
    if x < 0.0 || y < 40.0 || w <= 0.0 || h <= 0.0 || x + w > width || y + h > height {
        return Err(format!(
            "declaration outside viewport: {text}: {:?}",
            [x, y, w, h]
        ));
    }
    Ok(Rect::new(x, y, w, h))
}

pub(super) fn check(desk: &mut Desk, ui: &Ui, refused: bool) -> Result<(), String> {
    if !ready(desk, refused) {
        return Err("recovery state changed after posing".into());
    }
    let layout: Value = serde_json::from_str(&ui.layout_json()).map_err(|e| e.to_string())?;
    let (width, height) = if refused {
        (640.0, 800.0)
    } else {
        (1440.0, 900.0)
    };
    let expected = if refused { [640, 800] } else { [1440, 900] };
    if layout["window"] != serde_json::json!(expected) || layout["scale"] != 2 {
        return Err(format!(
            "unexpected actual window/scale: {} @ {}",
            layout["window"], layout["scale"]
        ));
    }
    if refused {
        let _ = bounds(&layout, NOTICE, width, height)?;
    } else {
        let _ = bounds(&layout, "Connection details", width, height)?;
        let _ = bounds(&layout, "Name", width, height)?;
    }
    eprintln!(
        "synthetic recovery: actual{width}x{height}@2 refused={refused}; real private consumer, no footer input/native latency claim"
    );
    Ok(())
}
