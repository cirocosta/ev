//! The context menu of a sidebar row: a right click opens it at the
//! pointer.
//!
//! This is the part of the old menu that needs nothing but the row and
//! the record of what was seen: Open, Copy Session ID, Copy Session
//! Directory (dimmed when the session lists none), and Mark as Read or
//! Mark as Unread for a session that is not a subagent and has a result
//! to read or a finished turn to forget. Items that act on a session
//! that is not open (Stop, Approve, Deny, Archive, Rename, Delete) are not
//! built.

use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_live::SessionKey;
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, Ui};

use crate::sidebar::SidebarRow;
use crate::theme::{Styles, slots};

/// What the read item does.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Toggle {
    /// "Mark as Read".
    Read,
    /// "Mark as Unread".
    Unread,
}

/// A menu that is open.
#[derive(Clone, Debug)]
pub struct RowMenu {
    pub key: SessionKey,
    /// The working directory the session lists; empty when none.
    pub cwd: Arc<str>,
    pub updated_ms: i64,
    pub toggle: Option<Toggle>,
    /// The words of the archive item, when the session offers one.
    pub archive: Option<&'static str>,
    /// Where the pointer was.
    pub at: Point,
}

impl RowMenu {
    /// The menu of `row`, opened at `at`; none for a "View more" row.
    pub fn of(row: &SidebarRow, at: Point) -> Option<Self> {
        if row.more.is_some() {
            return None;
        }
        let summary = &row.summary;
        let toggle = if summary.parent.is_some() {
            None
        } else if row.unread {
            Some(Toggle::Read)
        } else if summary.last_turn.is_some() {
            Some(Toggle::Unread)
        } else {
            None
        };
        Some(Self {
            key: summary.key.clone(),
            cwd: Arc::clone(&summary.cwd),
            updated_ms: summary.updated_ms,
            toggle,
            archive: archive_label(summary),
            at,
        })
    }
}

/// What the archive item says: "Archive" for a session that is not
/// archived, "Retry archive cleanup" for an archived one whose
/// workspace is still to be cleaned up, and nothing for one that is
/// done (`144c5067:crates/ev-view/src/root/card.rs:984`). Archiving a
/// closed session would write a review it never had.
pub fn archive_label(summary: &ev_live::Summary) -> Option<&'static str> {
    let closed = summary.status == ev_live::SessionStatus::Closed;
    let pending = summary
        .extra
        .as_ref()
        .and_then(|e| e.archive.as_ref())
        .is_some_and(|a| a.cleanup_pending);
    match (closed, pending) {
        (false, _) => Some("Archive"),
        (true, true) => Some("Retry archive cleanup"),
        (true, false) => None,
    }
}

/// What the reader chose.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Open,
    CopyId,
    CopyDirectory,
    Toggle(Toggle),
    /// "Archive": starts at once, with no confirmation.
    Archive,
}

/// What a frame of the menu says.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    pub pick: Option<Pick>,
    /// A press outside: the menu closes.
    pub dismissed: bool,
}

/// One item, 27 points tall, 4 in from the panel's edges.
fn item(ui: &mut Ui, styles: &Styles, at: u64, label: &str, enabled: bool) -> bool {
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(27.0))
        .padding(Edges::xy(8.0, 0.0))
        .radius(5.0)
        .align(Align::Start, Align::Center);
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(27.0))
        .padding(Edges::xy(4.0, 0.0));
    let text = if enabled {
        styles.control
    } else {
        ev_draw::text::TextStyle {
            paint: Paint::indexed(slots::FAINT),
            ..styles.control
        }
    };
    let mut clicked = false;
    ui.container(Id::new("item-box").with(at), &outer, |ui| {
        if enabled {
            clicked = ui
                .clickable(
                    Id::new("item").with(at),
                    Role::MenuItem,
                    label,
                    &style,
                    |ui, _| ui.label_truncated(Id::new("l"), label, &text),
                )
                .clicked();
        } else {
            style = style.size(Sizing::GROW, Sizing::Fixed(27.0));
            ui.group(
                Id::new("item").with(at),
                Role::MenuItem,
                label,
                &style,
                |ui| {
                    ui.label_truncated(Id::new("l"), label, &text);
                },
            );
        }
    });
    clicked
}

/// Declares the menu, floating at the pointer.
pub fn menu(ui: &mut Ui, styles: &Styles, state: &RowMenu, window: (f32, f32)) -> Out {
    let mut out = Out::default();
    let float = Id::new("row-menu");
    if ui.pressed_outside(float) {
        out.dismissed = true;
        return out;
    }
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let width = (window.0 - 16.0).clamp(1.0, 232.0);
    let panel = Style::column()
        .size(Sizing::Fixed(width), Sizing::FIT)
        .fill(raised)
        .border(1.0, border)
        .radius(7.0)
        .padding(Edges::xy(0.0, 4.0));
    ui.floating(float, Anchor::Point(state.at), &panel, |ui| {
        if item(ui, styles, 0, "Open", true) {
            out.pick = Some(Pick::Open);
        }
        if item(ui, styles, 1, "Copy Session ID", true) {
            out.pick = Some(Pick::CopyId);
        }
        if item(
            ui,
            styles,
            2,
            "Copy Session Directory",
            !state.cwd.is_empty(),
        ) {
            out.pick = Some(Pick::CopyDirectory);
        }
        let toggle = state.toggle.map(|toggle| match toggle {
            Toggle::Read => ("Mark as Read", toggle),
            Toggle::Unread => ("Mark as Unread", toggle),
        });
        if let Some((label, toggle)) = toggle
            && item(ui, styles, 3, label, true)
        {
            out.pick = Some(Pick::Toggle(toggle));
        }
        if let Some(label) = state.archive
            && item(ui, styles, 4, label, true)
        {
            out.pick = Some(Pick::Archive);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_live::{ArchiveLine, Extra, SessionKey, SessionStatus, Summary};

    fn summary(status: SessionStatus, pending: bool) -> Summary {
        Summary {
            key: SessionKey::new("alpha", "s"),
            title: "".into(),
            status,
            updated_ms: 0,
            parent: None,
            depth: 0,
            cwd: "".into(),
            activity: "".into(),
            last_turn: None,
            project: None,
            extra: pending.then(|| {
                Arc::new(ev_live::Extra {
                    archive: Some(Arc::new(ArchiveLine {
                        cleanup_pending: true,
                        ..ArchiveLine::default()
                    })),
                    ..Extra::default()
                })
            }),
        }
    }

    #[test]
    fn archive_is_offered_to_a_session_that_is_not_archived_or_has_cleanup_left() {
        let open = summary(SessionStatus::Idle, false);
        assert_eq!(archive_label(&open), Some("Archive"));
        let pending = summary(SessionStatus::Closed, true);
        assert_eq!(archive_label(&pending), Some("Retry archive cleanup"));
        let done = summary(SessionStatus::Closed, false);
        assert_eq!(archive_label(&done), None);
    }
}
