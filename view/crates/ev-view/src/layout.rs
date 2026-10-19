//! How the window splits: the sidebar's width, the inspector's width and
//! whether it shows, shared by every session and kept across launches.

use std::path::PathBuf;

use gpui::{App, Global};
use serde::{Deserialize, Serialize};

gpui::actions!(ev_view, [ToggleInspector]);

/// The inspector's width when nothing chose another.
pub const INSPECTOR: f32 = 280.;
const NARROWEST: f32 = 220.;
const WIDEST: f32 = 640.;
/// A drag that leaves the inspector narrower than this hides it.
const FOLD_BELOW: f32 = 150.;
/// The least the transcript keeps while the inspector widens.
const TRANSCRIPT: f32 = 420.;
/// The sidebar's width when nothing chose another, and its bounds.
pub const SIDEBAR: f32 = 272.;
const SIDEBAR_NARROWEST: f32 = 200.;
const SIDEBAR_WIDEST: f32 = 480.;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Panes {
    pub sidebar: f32,
    pub inspector: f32,
    pub inspector_open: bool,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Default for Panes {
    fn default() -> Self {
        Self {
            sidebar: SIDEBAR,
            inspector: INSPECTOR,
            inspector_open: true,
            path: None,
        }
    }
}

impl Global for Panes {}

impl Panes {
    /// The record in `$EV_STATE`, or the defaults.
    pub fn load() -> Self {
        let path = ev_client::default_socket()
            .parent()
            .map(|dir| dir.join("view-layout.json"));
        let mut panes = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Panes>(&bytes).ok())
            .unwrap_or_default();
        panes.inspector = panes.inspector.clamp(NARROWEST, WIDEST);
        panes.sidebar = panes.sidebar.clamp(SIDEBAR_NARROWEST, SIDEBAR_WIDEST);
        panes.path = path;
        panes
    }

    /// The panes as they stand, or the defaults where none were set, as in
    /// tests.
    pub fn of(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    /// The width the inspector takes now: none while hidden.
    pub fn inspector_width(cx: &App) -> f32 {
        let panes = Self::of(cx);
        if panes.inspector_open {
            panes.inspector
        } else {
            0.
        }
    }

    /// Shows or hides the inspector.
    pub fn toggle(cx: &mut App) {
        Self::change(cx, |p| p.inspector_open = !p.inspector_open);
    }

    /// Sizes the inspector to `width` in a pane `room` wide, in a drag
    /// that started at `from`: past the fold point it hides, keeping
    /// `from` for when it shows again, and dragging back out shows it.
    pub fn drag_to(width: f32, room: f32, from: f32, cx: &mut App) {
        Self::change(cx, |p| {
            if width < FOLD_BELOW {
                p.inspector_open = false;
                p.inspector = from;
                return;
            }
            p.inspector_open = true;
            p.inspector = width.clamp(NARROWEST, WIDEST.min(room - TRANSCRIPT).max(NARROWEST));
        });
    }

    /// The sidebar's width now.
    pub fn sidebar_width(cx: &App) -> f32 {
        Self::of(cx).sidebar
    }

    /// Sizes the sidebar to `width`, within its bounds.
    pub fn drag_sidebar_to(width: f32, cx: &mut App) {
        Self::change(cx, |p| {
            p.sidebar = width.clamp(SIDEBAR_NARROWEST, SIDEBAR_WIDEST);
        });
    }

    /// The sidebar back to its default width.
    pub fn reset_sidebar(cx: &mut App) {
        Self::change(cx, |p| p.sidebar = SIDEBAR);
    }

    /// Back to the default width.
    pub fn reset(cx: &mut App) {
        Self::change(cx, |p| {
            p.inspector = INSPECTOR;
            p.inspector_open = true;
        });
    }

    /// Writes the record, once a drag ends.
    pub fn save(cx: &App) {
        let panes = Self::of(cx);
        let Some(path) = panes.path.clone() else {
            return;
        };
        if let Ok(bytes) = serde_json::to_vec(&panes) {
            let _ = std::fs::write(path, bytes);
        }
    }

    fn change(cx: &mut App, f: impl FnOnce(&mut Self)) {
        let mut panes = Self::of(cx);
        let before = (panes.sidebar, panes.inspector, panes.inspector_open);
        f(&mut panes);
        if (panes.sidebar, panes.inspector, panes.inspector_open) != before {
            cx.set_global(panes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_drag_sizes_folds_and_shows_again(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            Panes::drag_to(400., 1200., 280., cx);
            assert_eq!(Panes::inspector_width(cx), 400.);
            Panes::drag_to(1000., 1200., 280., cx);
            assert_eq!(Panes::inspector_width(cx), WIDEST, "kept under the widest");
            Panes::drag_to(900., 1000., 280., cx);
            assert_eq!(Panes::inspector_width(cx), 1000. - TRANSCRIPT);
            Panes::drag_to(180., 1200., 280., cx);
            assert_eq!(Panes::inspector_width(cx), NARROWEST);
            Panes::drag_to(100., 1200., 360., cx);
            assert_eq!(Panes::inspector_width(cx), 0., "folded");
            Panes::toggle(cx);
            assert_eq!(Panes::inspector_width(cx), 360., "back at the drag's start");
            Panes::drag_to(300., 1200., 360., cx);
            assert_eq!(Panes::inspector_width(cx), 300., "shown again");
            Panes::toggle(cx);
            assert_eq!(Panes::inspector_width(cx), 0.);
            Panes::toggle(cx);
            assert_eq!(
                Panes::inspector_width(cx),
                300.,
                "the width survives a fold"
            );
        });
    }

    #[gpui::test]
    fn the_sidebar_stays_within_bounds(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            Panes::drag_sidebar_to(320., cx);
            assert_eq!(Panes::sidebar_width(cx), 320.);
            Panes::drag_sidebar_to(40., cx);
            assert_eq!(Panes::sidebar_width(cx), SIDEBAR_NARROWEST);
            Panes::drag_sidebar_to(900., cx);
            assert_eq!(Panes::sidebar_width(cx), SIDEBAR_WIDEST);
            Panes::reset_sidebar(cx);
            assert_eq!(Panes::sidebar_width(cx), SIDEBAR);
        });
    }
}
