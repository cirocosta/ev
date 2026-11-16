//! What the window does with its memory panels: it keeps each one's
//! watch while the panel is on screen, sends the changes the reader asks
//! for with a ticket, and hands each answer to the panel that waits for
//! it. A panel that was left still hears the answers of its changes.

use std::sync::Arc;

use ev_live::{MemoryDone, MemoryScope, SessionKey};

use crate::app::Desk;
use crate::chrome::memory::{Panel, Send};
use crate::wiring::Mail;

/// Whose panel an answer is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The Memory section of a session's Details view.
    Session(SessionKey),
}

impl Owner {
    /// The scope of the panel's facts.
    pub fn scope(&self) -> MemoryScope {
        match self {
            Self::Session(key) => MemoryScope::Session(key.clone()),
        }
    }

    /// How the panel's notices name its scope.
    fn words(&self) -> &'static str {
        match self {
            Self::Session(_) => "this session",
        }
    }
}

/// The panel of `owner` among the window's.
fn panel_of<'a>(
    details: &'a mut rustc_hash::FxHashMap<SessionKey, crate::chrome::details::Details>,
    owner: &Owner,
) -> Option<&'a mut Panel> {
    match owner {
        Owner::Session(key) => details.get_mut(key).map(|d| &mut d.memory),
    }
}

impl Desk {
    /// Whether the memory panel of the session on screen has its store's
    /// facts: a test waits on it.
    pub fn memory_listed(&self) -> bool {
        self.details
            .values()
            .any(|d| d.memory.watch().is_some() && d.memory.snap().listed)
    }

    /// Poses the memory panel of the session on screen for a
    /// screenshot, once it is listed. Whether it was.
    pub fn pose_memory(&mut self, scene: crate::chrome::memory::Scene) -> bool {
        let Some(key) = self.tabs.active_tab().map(|t| t.key.clone()) else {
            return false;
        };
        let Some(details) = self.details.get_mut(&key) else {
            return false;
        };
        if !details.memory.snap().listed {
            return false;
        }
        details.memory.pose(scene, true);
        self.again = true;
        true
    }

    /// The text of the memory field open in the Details of `key`.
    pub fn details_memory_field(&self, key: &SessionKey) -> Option<&str> {
        let edit = self.details.get(key)?.memory.edit.as_ref()?;
        Some(edit.state.text())
    }

    /// Sends a change the reader asked for in `owner`'s panel. Its answer
    /// comes back as mail with the ticket the panel gave it.
    pub(crate) fn memory_send(&mut self, owner: &Owner, send: Send) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let hub = self.wiring.hub();
        let Some(panel) = panel_of(&mut self.details, owner) else {
            return;
        };
        // the panel is on screen when it sends; a watch is what sends
        panel.show_scope(hub, &owner.scope());
        let ticket = panel.track(&send);
        let reply = owner.clone();
        if let Some(watch) = panel.watch() {
            watch.act(send.act, move |answer| {
                inbox.push(Mail::Memory(reply, ticket, answer), &waker);
            });
        }
        self.again = true;
    }

    /// The end of a change of `owner`'s panel.
    pub(crate) fn memory_answer(&mut self, owner: &Owner, ticket: u64, answer: MemoryDone) {
        let words = owner.words();
        let told = panel_of(&mut self.details, owner)
            .and_then(|panel| panel.answered(ticket, answer, words));
        if let Some(told) = told {
            self.notify(told);
        }
        self.memory_answers += 1;
        self.again = true;
    }
}
