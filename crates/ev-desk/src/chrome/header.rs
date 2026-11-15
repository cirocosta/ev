//! The session's status line above the feed: the title, the machine and
//! model, how the follow stands (connecting, replaying with a count,
//! live, lost with the reason, closed), and what waits for the reader (an
//! approval or a question).
//!
//! The text is rebuilt only when something it shows changed, which a
//! fingerprint of the snapshot's displayed facts decides; a stream of
//! events in a live session changes none of them, so a steady frame
//! formats nothing.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ev_live::{SessionKey, SessionSnap, Status};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};
use rustc_hash::FxHasher;

use super::{snapshot_dot, thousands};
use crate::feed::short;
use crate::theme::size;

/// The cached text of the status line.
#[derive(Default)]
pub struct Header {
    fingerprint: Option<u64>,
    title: String,
    meta: String,
    state: String,
    pending: String,
    dot: u8,
}

fn address<T: ?Sized>(arc: &Arc<T>) -> usize {
    Arc::as_ptr(arc).cast::<()>() as usize
}

/// A number that differs whenever any displayed fact does.
fn fingerprint(snap: &SessionSnap) -> u64 {
    let mut h = FxHasher::default();
    address(&snap.title).hash(&mut h);
    address(&snap.model).hash(&mut h);
    address(&snap.effort).hash(&mut h);
    match &snap.status {
        Status::Connecting => 0u8.hash(&mut h),
        // the count is on screen while the history arrives
        Status::Replaying => (1u8, snap.events).hash(&mut h),
        Status::Live => 2u8.hash(&mut h),
        Status::Lost(why) => (3u8, address(why)).hash(&mut h),
        Status::Missing => 4u8.hash(&mut h),
    }
    snap.closed.hash(&mut h);
    snap.running.hash(&mut h);
    snap.controller.ours.hash(&mut h);
    snap.approval.as_ref().map(address).hash(&mut h);
    snap.question.as_ref().map(address).hash(&mut h);
    h.finish()
}

impl Header {
    /// Rebuilds the text for `snap` when a displayed fact changed; returns
    /// whether it did.
    pub fn update(&mut self, key: &SessionKey, snap: &SessionSnap) -> bool {
        let print = fingerprint(snap);
        // another session with the same facts still needs its own words
        let print = {
            let mut h = FxHasher::default();
            print.hash(&mut h);
            key.id.hash(&mut h);
            h.finish()
        };
        if self.fingerprint == Some(print) {
            return false;
        }
        self.fingerprint = Some(print);
        self.title.clear();
        if snap.title.is_empty() {
            self.title.push_str("Session ");
            self.title.push_str(short(&key.id));
        } else {
            self.title.push_str(&snap.title);
        }
        self.meta.clear();
        self.meta.push_str(&key.machine);
        for part in [&snap.model, &snap.effort] {
            if !part.is_empty() {
                self.meta.push_str("  \u{b7}  ");
                self.meta.push_str(part);
            }
        }
        self.state.clear();
        match &snap.status {
            Status::Connecting => self.state.push_str("Connecting\u{2026}"),
            Status::Replaying => {
                let mut count = String::new();
                thousands(snap.events, &mut count);
                self.state.push_str("Replaying ");
                self.state.push_str(&count);
                self.state.push_str(" events");
            }
            Status::Live if snap.closed => self.state.push_str("Closed"),
            Status::Live if snap.running => self.state.push_str("Live \u{b7} working"),
            Status::Live => self.state.push_str("Live"),
            Status::Lost(why) => {
                self.state.push_str("Lost: ");
                self.state.push_str(why);
            }
            Status::Missing => self.state.push_str("Not found"),
        }
        self.pending.clear();
        if let Some(approval) = &snap.approval {
            self.pending.push_str("Approval waits: ");
            self.pending.push_str(&approval.tool);
        } else if let Some(question) = &snap.question {
            self.pending.push_str("Question waits");
            if let Some(first) = question.questions.first() {
                self.pending.push_str(": ");
                self.pending.push_str(&first.question);
            }
        }
        self.dot = snapshot_dot(snap);
        true
    }

    /// The title as shown.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The state as shown.
    pub fn state(&self) -> &str {
        &self.state
    }

    /// What waits for the reader; empty when nothing does.
    pub fn pending(&self) -> &str {
        &self.pending
    }

    /// Declares the line; returns whether the Compact toggle was clicked.
    /// `compact` is the viewer-wide setting, which the toggle shows as
    /// selected while it is on.
    pub fn show(&self, ui: &mut Ui, compact: bool) -> bool {
        let t = ui.theme();
        let (surface, heading, caption, raised, accent) =
            (t.surface, t.heading, t.caption, t.raised, t.accent);
        let mut toggled = false;
        let style = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(size::HEADER))
            .fill(surface)
            .padding(Edges::xy(size::INSET, 0.0))
            .gap(12.0)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("header"), &style, |ui| {
            let dot = Style::row()
                .size(Sizing::Fixed(8.0), Sizing::Fixed(8.0))
                .fill(ev_draw::color::Paint::indexed(self.dot))
                .radius(4.0);
            ui.container(Id::new("dot"), &dot, |_| {});
            // the title may be long: it shrinks and ends with an ellipsis
            let title = Style::row()
                .size(
                    Sizing::grow_between(0.0, 520.0),
                    Sizing::Fixed(size::HEADER),
                )
                .align(Align::Start, Align::Center);
            ui.container(Id::new("title-box"), &title, |ui| {
                ui.label_truncated(Id::new("title"), &self.title, &heading);
            });
            ui.label(Id::new("meta"), &self.meta, &caption, false);
            ui.label(Id::new("state"), &self.state, &caption, false);
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            if !self.pending.is_empty() {
                let warn = ev_draw::text::TextStyle {
                    paint: ev_draw::color::Paint::indexed(crate::theme::slots::WAITING),
                    ..caption
                };
                ui.label(Id::new("pending"), &self.pending, &warn, false);
            }
            // one setting for every conversation: it folds the activity
            // groups, never a turn or an answer
            let mut pill = Style::row()
                .size(Sizing::FIT, Sizing::Fixed(24.0))
                .padding(Edges::xy(10.0, 0.0))
                .radius(6.0)
                .align(Align::Center, Align::Center);
            let mut text = caption;
            if compact {
                pill = pill.fill(raised).border(1.0, accent);
                text = ev_draw::text::TextStyle {
                    paint: ev_draw::color::Paint::indexed(ev_ui::slot::TEXT),
                    ..caption
                };
            }
            let label = if compact {
                "Compact, on"
            } else {
                "Compact, off"
            };
            let response = ui.clickable(Id::new("compact"), Role::Button, label, &pill, |ui, _| {
                ui.label(Id::new("l"), "Compact", &text, false);
            });
            toggled = response.clicked();
        });
        toggled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_follows_the_snapshot_and_only_changes_when_it_must() {
        let key = SessionKey::new("alpha", "0123456789abcdef");
        let mut snap = SessionSnap::connecting(Arc::clone(&key.id));
        let mut header = Header::default();
        assert!(header.update(&key, &snap));
        assert_eq!(header.state(), "Connecting\u{2026}");
        assert_eq!(header.title(), "Session 01234567");
        assert!(!header.update(&key, &snap), "nothing changed");

        snap.status = Status::Replaying;
        snap.events = 12_345;
        assert!(header.update(&key, &snap));
        assert_eq!(header.state(), "Replaying 12,345 events");
        snap.events = 12_346;
        assert!(header.update(&key, &snap), "the count is shown");

        snap.status = Status::Live;
        assert!(header.update(&key, &snap));
        assert_eq!(header.state(), "Live");
        snap.events += 100;
        snap.seq += 100;
        assert!(
            !header.update(&key, &snap),
            "events do not change a live line"
        );

        snap.status = Status::Lost("socket closed".into());
        assert!(header.update(&key, &snap));
        assert_eq!(header.state(), "Lost: socket closed");
    }
}
