//! How the window splits: the sidebar's width, the inspector's width and
//! whether they show, and whether the feed is compact, shared by every
//! session and kept across launches.

use std::path::Path;
use std::rc::Rc;

use ev_gui::{App, Global};
use serde::{Deserialize, Serialize};

ev_gui::actions!(ev_view, [ToggleInspector, ToggleSidebar]);

/// Application-wide handlers also receive actions from focused text editors.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &ToggleInspector, cx| {
        Panes::toggle(cx);
        Panes::save(cx);
    });
    cx.on_action(|_: &ToggleSidebar, cx| {
        Panes::toggle_sidebar(cx);
        Panes::save(cx);
    });
}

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Panes {
    pub sidebar: f32,
    pub sidebar_open: bool,
    pub inspector: f32,
    pub inspector_open: bool,
    /// whether activity groups start collapsed in every session.
    pub compact: Compact,
    /// shared: every frame reads the panes through `of` several times.
    #[serde(skip)]
    path: Option<Rc<Path>>,
}

impl Default for Panes {
    fn default() -> Self {
        Self {
            sidebar: SIDEBAR,
            sidebar_open: true,
            inspector: INSPECTOR,
            inspector_open: true,
            compact: Compact::Off,
            path: None,
        }
    }
}

impl Global for Panes {}

/// Compact mode, saved as whether it is on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum Compact {
    #[default]
    Off,
    On,
    /// off by a manual expansion, not the toggle: open sessions keep the
    /// groups they show collapsed.
    Released,
}

impl Compact {
    pub fn on(self) -> bool {
        self == Self::On
    }
}

impl From<bool> for Compact {
    fn from(on: bool) -> Self {
        if on { Self::On } else { Self::Off }
    }
}

impl From<Compact> for bool {
    fn from(compact: Compact) -> Self {
        compact.on()
    }
}

impl Panes {
    /// The record in `$EV_STATE`, or the defaults.
    pub fn load() -> Self {
        let path = crate::record::path("view-layout.json");
        let mut panes: Panes = crate::record::load(path.as_deref()).unwrap_or_default();
        panes.inspector = panes.inspector.clamp(NARROWEST, WIDEST);
        panes.sidebar = panes.sidebar.clamp(SIDEBAR_NARROWEST, SIDEBAR_WIDEST);
        panes.path = path.map(Rc::from);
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

    /// What a page's top bar leaves at its left end for the traffic
    /// lights and the sidebar toggle: room only while the sidebar is
    /// hidden, since the sidebar holds them otherwise.
    pub fn chrome_inset(cx: &App) -> f32 {
        if Self::of(cx).sidebar_open {
            0.
        } else {
            crate::theme::CHROME
        }
    }

    /// The sidebar's width now: none while hidden.
    pub fn sidebar_width(cx: &App) -> f32 {
        let panes = Self::of(cx);
        if panes.sidebar_open {
            panes.sidebar
        } else {
            0.
        }
    }

    /// Shows or hides the sidebar, keeping its width.
    pub fn toggle_sidebar(cx: &mut App) {
        Self::change(cx, |p| p.sidebar_open = !p.sidebar_open);
    }

    /// Sizes or folds the sidebar, keeping the drag's starting width.
    pub fn drag_sidebar_to(width: f32, from: f32, cx: &mut App) {
        Self::change(cx, |p| {
            if width < FOLD_BELOW {
                p.sidebar_open = false;
                p.sidebar = from.clamp(SIDEBAR_NARROWEST, SIDEBAR_WIDEST);
                return;
            }
            p.sidebar_open = true;
            p.sidebar = width.clamp(SIDEBAR_NARROWEST, SIDEBAR_WIDEST);
        });
    }

    /// The sidebar back to its default width.
    pub fn reset_sidebar(cx: &mut App) {
        Self::change(cx, |p| {
            p.sidebar = SIDEBAR;
            p.sidebar_open = true;
        });
    }

    /// Back to the default width.
    pub fn reset(cx: &mut App) {
        Self::change(cx, |p| {
            p.inspector = INSPECTOR;
            p.inspector_open = true;
        });
    }

    /// Whether the window splits as in `other`, whatever the feed's mode.
    pub fn same_split(&self, other: &Self) -> bool {
        (
            self.sidebar,
            self.sidebar_open,
            self.inspector,
            self.inspector_open,
        ) == (
            other.sidebar,
            other.sidebar_open,
            other.inspector,
            other.inspector_open,
        )
    }

    /// Turns compact mode on or off with its toggle, and saves it.
    pub fn set_compact(compact: bool, cx: &mut App) {
        Self::change(cx, |p| p.compact = compact.into());
        Self::save(cx);
    }

    /// Ends compact mode for a manual expansion, and saves it off.
    pub fn release_compact(cx: &mut App) {
        Self::change(cx, |p| p.compact = Compact::Released);
        Self::save(cx);
    }

    /// Writes the record, once a drag ends.
    pub fn save(cx: &App) {
        let panes = Self::of(cx);
        let Some(path) = &panes.path else {
            return;
        };
        if let Ok(bytes) = serde_json::to_vec(&panes) {
            crate::record::save((path.to_path_buf(), bytes));
        }
    }

    fn change(cx: &mut App, f: impl FnOnce(&mut Self)) {
        let before = Self::of(cx);
        let mut panes = before.clone();
        f(&mut panes);
        if panes != before {
            cx.set_global(panes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ev_gui::test]
    fn a_drag_sizes_folds_and_shows_again(cx: &mut ev_gui::TestAppContext) {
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

    #[ev_gui::test]
    fn sidebar_drag_folds_and_restores_its_starting_width(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| {
            Panes::drag_sidebar_to(360., SIDEBAR, cx);
            Panes::drag_sidebar_to(0., 360., cx);
            assert_eq!(Panes::sidebar_width(cx), 0., "dragging fully left folds it");
            assert_eq!(Panes::of(cx).sidebar, 360., "keep a useful reopen width");
            Panes::toggle_sidebar(cx);
            assert_eq!(Panes::sidebar_width(cx), 360.);
            Panes::drag_sidebar_to(200., 360., cx);
            Panes::drag_sidebar_to(100., 360., cx);
            Panes::toggle_sidebar(cx);
            assert_eq!(
                Panes::sidebar_width(cx),
                360.,
                "restore the start, not the last drag frame"
            );
            Panes::toggle_sidebar(cx);
            Panes::drag_sidebar_to(320., 360., cx);
            assert_eq!(Panes::sidebar_width(cx), 320., "dragging back out shows it");
            Panes::toggle_sidebar(cx);
            Panes::reset_sidebar(cx);
            assert_eq!(Panes::sidebar_width(cx), SIDEBAR);
        });
    }

    #[test]
    fn sidebar_visibility_survives_serialization_and_old_records_default_open() {
        let old: Panes = serde_json::from_str(r#"{"sidebar":320,"inspector_open":false}"#).unwrap();
        assert!(old.sidebar_open);
        let hidden = Panes {
            sidebar: 360.,
            sidebar_open: false,
            ..Panes::default()
        };
        let restored: Panes =
            serde_json::from_slice(&serde_json::to_vec(&hidden).unwrap()).unwrap();
        assert!(!restored.sidebar_open);
        assert_eq!(restored.sidebar, 360.);
    }

    #[test]
    fn compact_survives_a_restart_and_old_records_load_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("view-layout.json");
        std::fs::write(&path, br#"{"sidebar":320,"inspector_open":false}"#).unwrap();
        let load = || -> Panes { crate::record::load(Some(&path)).unwrap() };
        assert_eq!(
            load().compact,
            Compact::Off,
            "a record from before the mode"
        );
        let cx = ev_gui::TestAppContext::single();
        cx.update(|cx| {
            cx.set_global(Panes {
                path: Some(Rc::from(path.as_path())),
                ..load()
            });
            Panes::set_compact(true, cx);
        });
        let saved = load();
        assert_eq!(saved.compact, Compact::On);
        assert_eq!((saved.sidebar, saved.inspector_open), (320., false));
        cx.update(|cx| {
            Panes::release_compact(cx);
            assert_eq!(Panes::of(cx).compact, Compact::Released);
        });
        let released = load();
        assert_eq!(released.compact, Compact::Off, "saved as off");
        cx.update(|cx| {
            Panes::set_compact(true, cx);
            assert_eq!(Panes::of(cx).compact, Compact::On);
        });
    }
}
