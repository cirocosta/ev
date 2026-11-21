//! `view-layout.json`: the widths and visibility of the side panes.
//!
//! Format (the old viewer's, unchanged):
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

/// Whether activity groups start collapsed in every session. The file
/// holds a boolean, so `Released` (off by a manual expansion) reads back as
/// `Off`, as it did in the old viewer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum Compact {
    /// Groups start expanded.
    #[default]
    Off,
    /// Groups start collapsed.
    On,
    /// Off because the reader expanded one, not because of the toggle.
    Released,
}

impl Compact {
    /// Whether groups start collapsed.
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
    /// Whether activity groups start collapsed.
    pub compact: Compact,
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
            compact: Compact::Off,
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
        assert_eq!(layout.compact, Compact::On);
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
    fn released_compact_is_written_as_off() {
        let layout = Layout {
            compact: Compact::Released,
            ..Layout::default()
        };
        let written = serde_json::to_value(&layout).unwrap();
        assert_eq!(written["compact"], false);
        assert!(!layout.compact.on());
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
