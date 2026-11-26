//! `view-layout.json`: the widths and visibility of the side panes.
//!
//! The old viewer's layout still reads:
//!
//! ```json
//! {"sidebar":272.0,"sidebar_open":true,"inspector":280.0,
//!  "inspector_open":true,"compact":false}
//! ```
//!
//! Every field has a default, so a file from an older version reads. Widths
//! are clamped when a [`Layout`] is read through [`Layout::clamped`], not
//! when it is parsed, so a rewrite does not change what the file said.
//! Unknown fields are kept in `extra` and written back.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The inspector's width when nothing chose another.
pub const INSPECTOR: f32 = 280.;
/// The narrowest and widest inspector.
pub const INSPECTOR_RANGE: (f32, f32) = (220., 640.);
/// A drag that leaves the inspector narrower than this hides it.
pub const INSPECTOR_FOLD: f32 = 150.;
/// The least the transcript keeps while the inspector widens.
pub const TRANSCRIPT: f32 = 420.;
/// The sidebar's width when nothing chose another.
pub const SIDEBAR: f32 = 272.;
/// The narrowest and widest sidebar.
pub const SIDEBAR_RANGE: (f32, f32) = (200., 480.);

/// Viewer-wide activity group disclosure and its saved fold baseline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compact {
    baseline: bool,
    // zero marks a legacy baseline, not a deliberate open-all choice
    epoch: u64,
}

pub(super) fn is_zero(epoch: &u64) -> bool {
    *epoch == 0
}

impl Compact {
    /// Whether groups start collapsed.
    pub fn on(self) -> bool {
        self.epoch == 0 || self.baseline
    }

    pub(crate) fn legacy(baseline: bool) -> Self {
        Self { baseline, epoch: 0 }
    }

    pub(crate) fn toggled(self, on: bool) -> Self {
        Self {
            baseline: on,
            epoch: self.epoch.wrapping_add(1).max(1),
        }
    }

    pub(crate) fn stamp(self) -> (bool, u64) {
        (self.baseline, self.epoch)
    }
}

/// The side panes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    /// The sidebar's width in points.
    pub sidebar: f32,
    /// Whether the sidebar shows.
    pub sidebar_open: bool,
    /// The inspector's width in points.
    pub inspector: f32,
    /// Whether the inspector shows.
    pub inspector_open: bool,
    /// The legacy activity group baseline, not the current preference.
    pub compact: bool,
    /// Fields this version does not know, kept for a rewrite.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar: SIDEBAR,
            sidebar_open: false,
            inspector: INSPECTOR,
            inspector_open: true,
            compact: false,
            extra: BTreeMap::new(),
        }
    }
}

impl Layout {
    /// The record at `path`, clamped; the defaults when there is none or
    /// it does not read.
    pub fn load(path: &std::path::Path) -> Self {
        super::atomic::read_json::<Self>(path)
            .unwrap_or_default()
            .clamped()
    }

    /// The layout with both widths inside their limits; a width that is
    /// not a number takes its default.
    #[must_use]
    pub fn clamped(mut self) -> Self {
        let fit = |width: f32, (low, high): (f32, f32), default: f32| {
            if width.is_finite() {
                width.clamp(low, high)
            } else {
                default
            }
        };
        self.sidebar = fit(self.sidebar, SIDEBAR_RANGE, SIDEBAR);
        self.inspector = fit(self.inspector, INSPECTOR_RANGE, INSPECTOR);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Layout {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn the_old_viewers_file_reads() {
        let layout = parse(
            r#"{"sidebar":300.5,"sidebar_open":false,"inspector":333.0,"inspector_open":true,"compact":true}"#,
        );
        assert_eq!(layout.sidebar, 300.5);
        assert!(!layout.sidebar_open);
        assert_eq!(layout.inspector, 333.0);
        assert!(layout.compact);
        assert!(layout.extra.is_empty());
    }

    #[test]
    fn missing_fields_take_defaults() {
        assert_eq!(parse("{}"), Layout::default());
        assert!(!parse("{}").sidebar_open);
        let layout = parse(r#"{"sidebar_open":true}"#);
        assert_eq!(layout.sidebar, SIDEBAR);
        assert!(layout.sidebar_open);
        assert_eq!(parse(r#"{"inspector":500}"#).inspector, 500.0);
    }

    #[test]
    fn round_trip_keeps_values_and_unknown_fields() {
        let text = r#"{"sidebar":250.0,"future":{"a":[1,2,3]},"n":18446744073709551615}"#;
        let layout = parse(text);
        assert_eq!(layout.extra["future"]["a"][1], 2);
        let again: Layout = serde_json::from_slice(&serde_json::to_vec(&layout).unwrap()).unwrap();
        assert_eq!(again, layout);
        let written: Value = serde_json::to_value(&layout).unwrap();
        assert_eq!(written["future"], serde_json::json!({"a":[1,2,3]}));
        assert_eq!(written["n"].to_string(), "18446744073709551615");
        assert_eq!(written["sidebar"], 250.0);
    }

    #[test]
    fn only_an_explicit_toggle_persists_open_all() {
        assert!(Compact::legacy(parse(r#"{"compact":false}"#).compact).on());
        assert!(Compact::legacy(parse("{}").compact).on());
        let explicit = Compact::default().toggled(false);
        let written = serde_json::to_string(&explicit).unwrap();
        let read: Compact = serde_json::from_str(&written).unwrap();
        assert!(!read.on());
        assert_eq!(read.stamp(), (false, 1));
    }

    #[test]
    fn clamping_bounds_both_widths() {
        let wide = Layout {
            sidebar: 9000.,
            inspector: 1.,
            ..Layout::default()
        }
        .clamped();
        assert_eq!((wide.sidebar, wide.inspector), (480., 220.));
        let nan = Layout {
            sidebar: f32::NAN,
            inspector: f32::INFINITY,
            ..Layout::default()
        }
        .clamped();
        assert_eq!((nan.sidebar, nan.inspector), (SIDEBAR, INSPECTOR));
        // clamping is not parsing: the file's own value survives a rewrite.
        assert_eq!(parse(r#"{"sidebar":9000}"#).sidebar, 9000.);
    }

    #[test]
    fn a_wrong_type_makes_the_record_unreadable_not_partial() {
        assert!(serde_json::from_str::<Layout>(r#"{"sidebar":"wide"}"#).is_err());
        assert!(serde_json::from_str::<Layout>("[]").is_err());
    }
}
