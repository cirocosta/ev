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
    /// The machine page of a machine, by name.
    Machine(Arc<str>),
    /// A repository's section of a project page, by its scope.
    Project(MemoryScope),
}

impl Owner {
    /// The scope of the panel's facts.
    pub fn scope(&self) -> MemoryScope {
        match self {
            Self::Session(key) => MemoryScope::Session(key.clone()),
            Self::Machine(machine) => MemoryScope::Machine(Arc::clone(machine)),
            Self::Project(scope) => scope.clone(),
        }
    }

    /// How the panel's notices name its scope.
    fn words(&self) -> &'static str {
        match self {
            Self::Session(_) => "this session",
            Self::Machine(_) => "this machine",
            Self::Project(_) => "this project",
        }
    }
}

/// The panels of the window: the sessions' Details, the machine page and
/// the project page.
type Panels<'a> = (
    &'a mut rustc_hash::FxHashMap<SessionKey, crate::chrome::details::Details>,
    &'a mut Option<crate::chrome::machine::MachinePage>,
    &'a mut Option<crate::chrome::project::ProjectPage>,
);

/// The panel of `owner` among the window's.
fn panel_of<'a>((details, machine, project): Panels<'a>, owner: &Owner) -> Option<&'a mut Panel> {
    match owner {
        Owner::Session(key) => details.get_mut(key).map(|d| &mut d.memory),
        Owner::Machine(name) => machine
            .as_mut()
            .filter(|p| p.machine == *name)
            .map(|p| &mut p.memory),
        Owner::Project(scope) => project
            .as_mut()
            .and_then(|p| p.repos.as_mut())
            .and_then(|repos| {
                repos
                    .iter_mut()
                    .find(|r| crate::project_ops::scope_of(&r.repo) == *scope)
            })
            .map(|r| &mut r.memory),
    }
}

impl Desk {
    /// Whether the memory panel of the session on screen has its store's
    /// facts: a test waits on it.
    pub fn memory_listed(&self) -> bool {
        let listed = |p: &Panel| p.watch().is_some() && p.snap().listed;
        self.details.values().any(|d| listed(&d.memory))
            || self
                .machine_page
                .as_ref()
                .is_some_and(|p| listed(&p.memory))
            || self
                .project_page
                .as_ref()
                .and_then(|p| p.repos.as_ref())
                .is_some_and(|repos| repos.iter().any(|r| listed(&r.memory)))
    }

    /// The memory panels of the window.
    fn memory_panels(&self) -> impl Iterator<Item = &Panel> {
        let repos = self
            .project_page
            .as_ref()
            .and_then(|p| p.repos.as_ref())
            .into_iter()
            .flatten()
            .map(|r| &r.memory);
        self.details
            .values()
            .map(|d| &d.memory)
            .chain(self.machine_page.as_ref().map(|p| &p.memory))
            .chain(repos)
    }

    /// The first visible memory watch, for tests that wait for an exact
    /// snapshot without drawing a frame that could consume it.
    #[cfg(feature = "probe")]
    pub fn memory_panel_slot(&self) -> Option<ev_live::Slot<ev_live::MemorySnap>> {
        self.memory_panels()
            .find_map(|panel| panel.watch().map(|watch| watch.slot().clone()))
    }

    #[cfg(feature = "probe")]
    pub fn machine_memory_field(&self) -> Option<&str> {
        self.machine_page
            .as_ref()?
            .memory
            .edit
            .as_ref()
            .map(|edit| edit.state.text())
    }

    /// Whether a memory panel has rows its watch published and it has not
    /// taken, and whether those are listed: a test that measures the
    /// frame taking them waits on this without drawing.
    pub fn memory_unseen(&self) -> Option<bool> {
        self.memory_panels()
            .find(|p| p.stale())
            .and_then(|p| p.watch().map(|w| w.slot().load().listed))
    }

    /// How many rows the memory panels prepared the spans of, in all: a
    /// test counts what a snapshot cost.
    #[cfg(feature = "probe")]
    pub fn memory_rows_prepared(&self) -> u64 {
        self.memory_panels().map(Panel::prepared).sum()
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

    /// Poses the machine's memory after its listing, without sending a
    /// write. The empty staged report can retain an orphaned editor.
    pub fn pose_machine_memory(&mut self, scene: crate::chrome::memory::Scene) -> bool {
        let Some(page) = self.machine_page.as_mut() else {
            return false;
        };
        if !page.memory.snap().listed {
            return false;
        }
        page.memory.pose(scene, false);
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
        let Some(panel) = panel_of(
            (
                &mut self.details,
                &mut self.machine_page,
                &mut self.project_page,
            ),
            owner,
        ) else {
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
    pub(crate) fn memory_answer(
        &mut self,
        owner: &Owner,
        ticket: &crate::chrome::memory::Ticket,
        answer: MemoryDone,
    ) {
        let words = owner.words();
        let told = panel_of(
            (
                &mut self.details,
                &mut self.machine_page,
                &mut self.project_page,
            ),
            owner,
        )
        .and_then(|panel| panel.answered(ticket, answer, words));
        if let Some(told) = told {
            self.notify(told);
        }
        self.memory_answers += 1;
        self.again = true;
    }
}
