//! The chrome around the surfaces: the tab bar, the session's status
//! line, the composer, the status bar, and the sidebar's header. Each
//! function declares nodes for one frame and reports what the user did;
//! none of them keeps state of its own beyond cached text.

pub mod answer;
pub mod archives;
pub mod attach;
pub mod chips;
pub mod composer;
pub mod controls;
pub mod details;
pub mod empty;
pub mod files;
pub mod gallery;
pub(crate) mod home_lab;
pub mod inbox;
pub mod machine;
pub mod memory;
pub mod mentions;
pub mod message;
pub mod metrics;
pub mod page_shell;
pub mod pending;
pub mod picker;
pub mod plan;
pub mod popup;
pub mod project;
pub mod prompt;
pub(crate) mod refs;
pub mod rowmenu;
pub mod search;
pub mod sections;
pub mod settings;
pub mod side;
pub(crate) mod sources;
pub mod start;
pub mod statusbar;
pub mod tabmenu;
pub mod timeline;
pub mod titlebar;
pub mod toolbar;
pub mod viewmenu;

use ev_live::{SessionSnap, Status};

use crate::theme::slots;

/// The palette slot of the dot that shows how a session stands: waiting
/// for you, running, failed (lost), or at rest.
pub fn snapshot_dot(snap: &SessionSnap) -> u8 {
    if snap.approval.is_some() {
        slots::WAITING
    } else if snap.question.is_some() {
        slots::QUESTION
    } else if matches!(
        snap.status,
        Status::Lost(_) | Status::Missing | Status::MissingReason(_)
    ) {
        slots::FAILED
    } else if snap.running {
        ev_ui::slot::TEXT_DIM
    } else {
        slots::IDLE
    }
}

/// `1234567` as `1,234,567`, written into `out`.
pub fn thousands(n: u64, out: &mut String) {
    out.clear();
    let digits = n.to_string();
    for (at, c) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_groups_digits() {
        let mut out = String::new();
        for (n, want) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (1_234_567, "1,234,567"),
        ] {
            thousands(n, &mut out);
            assert_eq!(out, want);
        }
    }
}
