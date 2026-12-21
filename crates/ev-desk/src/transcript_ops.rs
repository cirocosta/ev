//! What the window does for a Transcript page: opens it on a turn, keeps
//! its lines up to the session's last one while it is on screen, and goes
//! from a line to its row in the conversation.

use std::sync::Arc;

use ev_live::journal::{JournalPage, JournalReader};
use ev_live::{MachineStatus, RowBody, RowId, SessionKey};
use ev_ui::{Id, Ui};

use crate::app::Desk;
use crate::chrome::transcript::{self, Load, Page};
use crate::views::Body;
use crate::wiring::Mail;

/// One answer of the data plane: lines of a journal, or why there are none.
pub struct Read {
    pub key: SessionKey,
    /// The page's name for the journal it asked about.
    epoch: u64,
    /// The session's last line when the page asked.
    seq: u64,
    reader: Box<JournalReader>,
    page: Result<JournalPage, String>,
}

impl Desk {
    /// Opens the Transcript of `key` on what the turn whose head row is
    /// `row` was given.
    pub fn open_context(&mut self, key: &SessionKey, row: u64) {
        let turn = self
            .tabs
            .find(key)
            .and_then(|at| self.tabs.get(at))
            .and_then(|tab| {
                tab.data
                    .snapshot()
                    .rows
                    .iter()
                    .find(|r| r.id == RowId(row))
                    .and_then(|r| match &*r.body {
                        RowBody::Turn(head) => Some(head.number),
                        _ => None,
                    })
            });
        self.open_transcript(key, turn);
    }

    /// Opens the Transcript of `key`, or shows the one that is open: on the
    /// context of turn `turn`, or on the journal.
    pub fn open_transcript(&mut self, key: &SessionKey, turn: Option<u32>) {
        let serial = if let Some(serial) = self.views.find_transcript(key) {
            if let Some(page) = self.views.transcript_of_mut(key) {
                page.open(turn);
            }
            serial
        } else {
            let origin = self
                .tabs
                .find(key)
                .and_then(|at| self.tabs.get(at))
                .and_then(|tab| {
                    self.panes
                        .placement(crate::panes::Resource::Session(tab.serial))
                })
                .unwrap_or(self.panes.command());
            let page = Page::new(key.clone(), turn);
            self.push_view_in(origin, key, Body::Transcript(Box::new(page)))
        };
        self.show_view(serial);
    }

    /// Whether the Transcript page has every line it asked for.
    pub fn transcript_loaded(&self) -> bool {
        self.views
            .transcript()
            .is_some_and(|page| matches!(page.load, Load::Ready))
    }

    /// Whether a Transcript page on screen is behind its session: the frame
    /// asks for the lines it lacks.
    pub(crate) fn transcript_wants_frame(&self) -> bool {
        self.views.iter().any(|view| {
            let Body::Transcript(page) = &view.body else {
                return false;
            };
            self.resource_visible(crate::panes::Resource::View(view.serial))
                && self
                    .tabs
                    .find(&view.owner)
                    .and_then(|at| self.tabs.get(at))
                    .is_some_and(|tab| {
                        let snap = tab.data.slot().load();
                        snap.transcript_owner().is_some() && page.behind(snap.seq)
                    })
        })
    }

    /// Reads a failed page again when its session's connection returns,
    /// whether or not the page is on screen.
    pub(crate) fn sync_transcripts(&mut self) {
        let directory = self.wiring.directory().load();
        for view in &mut self.views.list {
            let Body::Transcript(page) = &mut view.body else {
                continue;
            };
            let lost = directory.machines.iter().any(|machine| {
                machine.name == view.owner.machine
                    && matches!(machine.status, MachineStatus::Lost(_))
            });
            let live = self
                .tabs
                .find(&view.owner)
                .and_then(|at| self.tabs.get(at))
                .is_some_and(|tab| tab.data.slot().load().status == ev_live::Status::Live);
            page.reachable(live && !lost);
        }
    }

    /// Asks for the lines the page of `key` does not have yet. One read is
    /// out at a time: its answer asks for the next.
    fn read_journal(&mut self, key: &SessionKey) {
        let Some(snap) = self
            .tabs
            .find(key)
            .and_then(|at| self.tabs.get(at))
            .map(|tab| tab.data.slot().load())
        else {
            return;
        };
        let Some(page) = self.views.transcript_of_mut(key) else {
            return;
        };
        let Some((incarnation, origin)) = snap.transcript_owner() else {
            // a server names the journals it reads by their session's identity
            if snap.status == ev_live::Status::Live && snap.live_incarnation().is_none() {
                page.refuse("an earlier version of ev recorded this session");
            }
            return;
        };
        if page.incarnation.as_deref() != Some(incarnation) {
            if page.incarnation.is_some() {
                page.restart();
            }
            page.incarnation = Some(incarnation.to_owned());
        }
        let Some(reader) = page.take_reader(snap.seq) else {
            return;
        };
        let (epoch, seq) = (page.epoch, snap.seq);
        let hub = self.wiring.hub();
        let route = match hub.transcript_route(&key.machine, origin) {
            Ok(route) => route,
            Err(why) => {
                page.read(reader, Err(why.to_string()), seq);
                self.again = true;
                return;
            }
        };
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let (reply, expected) = (key.clone(), incarnation.to_owned());
        hub.journal(key, expected, route, reader, move |reader, page| {
            let read = Read {
                key: reply,
                epoch,
                seq,
                reader,
                page: page.map_err(|why| why.to_string()),
            };
            inbox.push(Mail::Journal(Box::new(read)), &waker);
        });
    }

    pub(crate) fn journal_read(&mut self, read: Read) {
        if let Some(page) = self.views.transcript_of_mut(&read.key)
            && page.epoch == read.epoch
        {
            page.read(read.reader, read.page, read.seq);
        }
        self.again = true;
    }

    /// Goes to the row that shows a journal line, or says there is none.
    pub(crate) fn journal_row(
        &mut self,
        key: &SessionKey,
        seq: u64,
        row: Result<Option<RowId>, String>,
    ) {
        match row {
            // the conversation shows first and the feed jumps in the frame
            // that declares it; the Transcript stays open
            Ok(Some(row)) => {
                self.pending_jump = Some((key.clone(), row.0));
                self.show_owner(Some(key));
            }
            Ok(None) => self.notify(format!("Line {seq} has no row in the conversation.")),
            Err(why) => self.notify(format!("Could not show line {seq}: {why}")),
        }
        self.again = true;
    }

    pub(crate) fn transcript_page(&mut self, ui: &mut Ui, serial: u64) {
        let grab = self.command_resource() == Some(crate::panes::Resource::View(serial))
            && std::mem::take(&mut self.focus_view);
        let Some(key) = self.views.get(serial).map(|view| view.owner.clone()) else {
            return;
        };
        self.read_journal(&key);
        let styles = self.styles;
        let Some(page) = self.views.transcript_of_mut(&key) else {
            return;
        };
        let fallback = ui.input().size.w;
        let mut out = transcript::Out::default();
        let (marks, floats) = (&mut self.marks, &mut self.float_marks);
        ui.scope(Id::new("view").with(serial), |ui| {
            let width = ui
                .rect(Id::new("transcript-page"))
                .map_or(fallback, |rect| rect.w);
            out = transcript::show(ui, &styles, marks, floats, page, width, grab);
        });
        crate::icons::clip_view_marks(&mut self.mark_clips, self.marks.len(), out.marks);
        if out.retry {
            page.resume();
            self.again = true;
        }
        if let Some((text, order)) = out.copy {
            ui.clipboard_set_at(&text, order);
        }
        if let Some(seq) = out.show {
            let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
            let reply = key.clone();
            self.wiring.hub().row_of_line(&key, seq, move |row| {
                let row = row.map_err(|why| why.to_string());
                inbox.push(Mail::JournalRow(reply, seq, row), &waker);
            });
        }
        if out.leave {
            self.show_owner(Some(&key));
        }
    }
}
