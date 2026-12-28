//! The context menu of a sidebar row: a right click opens it at the
//! pointer.
//!
//! Open, move, or rename the session and copy its ID or directory. The
//! read action follows the session's unread state and whether it has a
//! finished turn.

use std::sync::Arc;

use ev_draw::geom::Point;
use ev_live::SessionKey;
use ev_ui::{Anchor, Id, Sizing, Ui};

use super::popup::{self, Item, Popup};
use crate::sidebar::SidebarRow;
use crate::theme::{Styles, space};

/// The widest the menu gets.
const WIDTH: f32 = 232.0;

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
    pub(crate) origin: Option<(crate::panes::PaneId, Option<crate::panes::Resource>)>,
    pub(crate) open: bool,
    /// The working directory the session lists; empty when none.
    pub cwd: Arc<str>,
    /// When its last turn ended; zero when none did.
    pub ended_ms: i64,
    pub toggle: Option<Toggle>,
    /// The words of the archive item, when the session offers one.
    pub archive: Option<&'static str>,
    /// Where the pointer was.
    pub at: Point,
}

impl RowMenu {
    /// The menu of `row`, opened at `at`.
    pub fn of(row: &SidebarRow, at: Point) -> Self {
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
        Self {
            key: summary.key.clone(),
            origin: None,
            open: false,
            cwd: Arc::clone(&summary.cwd),
            ended_ms: summary.last_turn.as_ref().map_or(0, |turn| turn.time_ms),
            toggle,
            archive: archive_label(summary),
            at,
        }
    }
}

/// The menu archives immediately. Name the workspace loss before the click.
pub fn archive_label(summary: &ev_live::Summary) -> Option<&'static str> {
    let closed = summary.status == ev_live::SessionStatus::Closed;
    let extra = summary.extra.as_ref();
    let pending = extra
        .and_then(|e| e.archive.as_ref())
        .is_some_and(|a| a.cleanup_pending);
    match (closed, pending) {
        (false, _) if summary.is_assistant() => None,
        (false, _) if extra.is_some_and(|e| e.owns_volume) => Some("Archive and delete workspace"),
        (false, _) => Some("Archive"),
        (true, true) => Some("Retry archive cleanup"),
        (true, false) => None,
    }
}

/// What the reader chose.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Open,
    Beside,
    Rename,
    CopyId(usize),
    CopyDirectory(usize),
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

/// One item: the popup's row, faint when it does nothing.
fn item(ui: &mut Ui, styles: &Styles, at: u64, label: &str, enabled: bool) -> bool {
    let row = Item {
        enabled,
        ..Item::new(label)
    };
    popup::item(ui, styles, &Popup::MENU, Id::new("item").with(at), row)
}

/// Declares the menu, floating at the pointer.
pub fn menu(ui: &mut Ui, styles: &Styles, state: &RowMenu, window: (f32, f32)) -> Out {
    let mut out = Out::default();
    let float = Id::new("row-menu");
    if ui.pressed_outside(float) {
        out.dismissed = true;
        return out;
    }
    let width = (window.0 - 2.0 * space::S16).clamp(1.0, WIDTH);
    let panel = Popup::MENU.panel().size(Sizing::Fixed(width), Sizing::FIT);
    ui.floating(float, Anchor::Point(state.at), &panel, |ui| {
        if item(ui, styles, 0, "Open", true) {
            out.pick = Some(Pick::Open);
        }
        if item(
            ui,
            styles,
            5,
            if state.open {
                "Move Tab Beside"
            } else {
                "Open Beside"
            },
            state.origin.is_some(),
        ) {
            out.pick = Some(Pick::Beside);
        }
        if item(ui, styles, 6, "Rename\u{2026}", state.origin.is_some()) {
            out.pick = Some(Pick::Rename);
        }
        if item(ui, styles, 1, "Copy Session ID", true)
            && let Some(order) = ui.last_click_order(ui.scoped(Id::new("item").with(1)))
        {
            out.pick = Some(Pick::CopyId(order));
        }
        if item(
            ui,
            styles,
            2,
            "Copy Session Directory",
            !state.cwd.is_empty(),
        ) && let Some(order) = ui.last_click_order(ui.scoped(Id::new("item").with(2)))
            && !matches!(out.pick, Some(Pick::CopyId(prior)) if prior > order)
        {
            out.pick = Some(Pick::CopyDirectory(order));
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
            incarnation: None,
            key: SessionKey::new("alpha", "s"),
            title: "".into(),
            status,
            updated_ms: 0,
            parent: None,
            depth: 0,
            cwd: "".into(),
            activity: "".into(),
            last_turn: None,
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

    #[test]
    fn archive_names_the_discard_before_the_click() {
        let mut info = serde_json::from_str::<ev_client::SessionInfo>(
            r#"{"id":"s","status":"idle","cwd":"/work","updated":"2026-01-01T00:00:00Z","volume":{"handle":"v"}}"#,
        )
        .unwrap();
        let mut strings = ev_live::Interner::default();
        let machine = Arc::from("local");
        let owner = Summary::from_info(&machine, &info, &mut strings);
        assert_eq!(archive_label(&owner), Some("Archive and delete workspace"));
        info.volume = None;
        let other = Summary::from_info(&machine, &info, &mut strings);
        assert_eq!(archive_label(&other), Some("Archive"));
    }
}
