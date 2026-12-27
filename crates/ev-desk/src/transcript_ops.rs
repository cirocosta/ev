//! What the window does for a Transcript page: opens it on a turn, keeps
//! its lines up to the session's last one while it is on screen, and goes
//! from a line to its row in the conversation.

use std::sync::Arc;

use ev_live::journal::{JournalPage, JournalReader};
use ev_live::{MachineStatus, RowBody, RowId, SessionKey, Status};
use ev_ui::{Id, Ui};

use crate::app::Desk;
use crate::chrome::transcript::{self, Load, Page};
use crate::panes::Resource;
use crate::views::{Body, Views};
use crate::wiring::Mail;

/// One answer of the data plane: lines of a journal, or why there are none.
pub struct Read {
    /// The view that sent the read. Reopening the session gives it a new serial.
    serial: u64,
    /// The page's name for the journal it asked about.
    epoch: u64,
    /// The session's last line when the page asked.
    seq: u64,
    reader: Box<JournalReader>,
    page: Result<JournalPage, String>,
}

impl Read {
    fn apply(self, views: &mut Views) -> bool {
        if let Some(page) = views.transcript_at_mut(self.serial)
            && page.epoch == self.epoch
        {
            page.read(self.reader, self.page, self.seq);
            true
        } else {
            false
        }
    }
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
        self.open_transcript_at(key, turn, None);
    }

    pub(crate) fn open_message_transcript(
        &mut self,
        key: &SessionKey,
        seq: u64,
        incarnation: String,
    ) {
        self.open_transcript_at(key, None, Some((incarnation, seq)));
    }

    fn open_transcript_at(
        &mut self,
        key: &SessionKey,
        turn: Option<u32>,
        line: Option<(String, u64)>,
    ) {
        let session = key.clone();
        let target = line.clone();
        if self.leaves(Some(key), move |desk| {
            desk.open_transcript_at(&session, turn, target);
        }) {
            return;
        }
        let snap = self
            .tabs
            .find(key)
            .and_then(|at| self.tabs.get(at))
            .map(|tab| tab.data.slot().load());
        let seq = snap.as_ref().map_or(0, |snap| snap.seq);
        if let Some((incarnation, line)) = &line
            && !snap.as_ref().is_some_and(|snap| {
                snap.rows_epoch == snap.reset_epoch
                    && snap.seq >= *line
                    && snap
                        .transcript_owner()
                        .is_some_and(|(actual, _)| actual == incarnation)
            })
        {
            return;
        }
        let open = |page: &mut Page| {
            if let Some((incarnation, line)) = line {
                page.open_line(incarnation, line, seq);
            } else {
                page.open(turn, seq);
            }
        };
        let serial = if let Some(serial) = self.views.find_transcript(key) {
            if let Some(page) = self.views.transcript_of_mut(key) {
                open(page);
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
            let mut page = Page::new(key.clone(), turn);
            if turn.is_none() {
                open(&mut page);
            }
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
    fn read_journal(&mut self, key: &SessionKey, serial: u64) {
        let Some(snap) = self
            .tabs
            .find(key)
            .and_then(|at| self.tabs.get(at))
            .map(|tab| tab.data.slot().load())
        else {
            return;
        };
        let Some(page) = self.views.transcript_at_mut(serial) else {
            return;
        };
        let Some((incarnation, origin)) = snap.transcript_owner() else {
            match &snap.status {
                Status::Lost(why) | Status::MissingReason(why) => page.refuse(snap.seq, why),
                Status::Missing => page.refuse(snap.seq, "the session is missing"),
                // a server names the journals it reads by their session's identity
                Status::Live if snap.live_incarnation().is_none() => {
                    page.refuse(snap.seq, "an earlier version of ev recorded this session");
                }
                _ => {}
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
        let expected = incarnation.to_owned();
        hub.journal(key, expected, route, reader, move |reader, page| {
            let read = Read {
                serial,
                epoch,
                seq,
                reader,
                page: page.map_err(|why| why.to_string()),
            };
            inbox.push(Mail::Journal(Box::new(read)), &waker);
        });
    }

    pub(crate) fn journal_read(&mut self, read: Read) {
        self.again |= read.apply(&mut self.views);
    }

    /// Goes to the row that shows a journal line, or says there is none.
    pub(crate) fn journal_row(
        &mut self,
        serial: u64,
        seq: u64,
        row: Result<Option<RowId>, String>,
    ) {
        if self.command_resource() != Some(Resource::View(serial)) {
            return;
        }
        let Some(key) = self.views.get(serial).map(|view| view.owner.clone()) else {
            return;
        };
        match row {
            // the conversation shows first and the feed jumps in the frame
            // that declares it; the Transcript stays open
            Ok(Some(row)) => {
                self.pending_jump = Some((key.clone(), row.0));
                self.show_owner(Some(&key));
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
        self.read_journal(&key, serial);
        let styles = self.styles;
        let Some(page) = self.views.transcript_at_mut(serial) else {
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
        #[cfg(target_os = "macos")]
        if out.scrolled
            && ui.presentation_visible()
            && ui
                .events()
                .any(|e| matches!(e.event, ev_host::Event::Scroll(_)))
        {
            self.workbench.last_transcript_scroll = Some((serial, ui.frame_time().now));
        }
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
            self.wiring.hub().row_of_line(&key, seq, move |row| {
                let row = row.map_err(|why| why.to_string());
                inbox.push(Mail::JournalRow(serial, seq, row), &waker);
            });
        }
        if out.leave {
            self.show_owner(Some(&key));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::View;

    #[test]
    fn a_late_journal_row_does_not_take_back_the_conversation() {
        use ev_draw::arena::{Arena, HeapBlocks};
        use ev_draw::atlas::Atlas;
        use ev_draw::text::{FixedShaper, ShapeCache, Shaper};

        struct Empty;
        impl ev_live::Source for Empty {}

        let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 16);
        let atlas = Atlas::default();
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let cx = ev_ui::Context {
            pool: Arc::new(ev_ui::surface::Pool::inline(
                Arc::clone(&shaper),
                atlas.clone(),
                arena.clone(),
            )),
            shaper,
            shapes: Arc::new(ShapeCache::new(1 << 16)),
            atlas,
            arena,
            scale: 1.0,
            appearance: ev_host::Appearance::Dark,
            waker: ev_host::Waker::new(Arc::default(), Arc::new(|| {})),
        };
        let first = SessionKey::new("alpha", "first");
        let second = SessionKey::new("alpha", "second");
        let mut setup = crate::app::Setup::new(Arc::new(Empty));
        setup.open = vec![first.clone(), second.clone()];
        let mut desk = Desk::new(&cx, setup);
        desk.open_transcript(&first, None);
        assert_eq!(desk.active_key(), Some(&first));
        let serial = desk.views.shown.unwrap();
        desk.activate_tab(1);
        assert_eq!(desk.active_key(), Some(&second));

        desk.journal_row(serial, 2, Ok(Some(RowId(2))));
        assert_eq!(desk.active_key(), Some(&second));
        assert!(desk.pending_jump.is_none());
    }

    fn open(views: &mut Views, key: &SessionKey) -> u64 {
        let serial = views.next_serial();
        views.list.push(View {
            serial,
            owner: key.clone(),
            body: Body::Transcript(Box::new(Page::new(key.clone(), None))),
        });
        serial
    }

    fn first_page(serial: u64, epoch: u64) -> Read {
        let mut reader = Box::<JournalReader>::default();
        let page = reader.read(&bytes::Bytes::from_static(concat!(
            r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
            "\n",
            r#"{"seq":2,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"hello"}}"#,
            "\n",
        ).as_bytes()));
        Read {
            serial,
            epoch,
            seq: 2,
            reader,
            page: Ok(page),
        }
    }

    #[test]
    fn journal_reply_cannot_append_to_reopened_transcript() {
        let key = SessionKey::new("m", "s");
        let mut views = Views::default();
        let old = open(&mut views, &key);
        let delayed = first_page(old, 0);
        views.remove(old);

        let new = open(&mut views, &key);
        let page = views.transcript_at_mut(new).unwrap();
        assert_eq!(page.epoch, 0);
        assert!(page.take_reader(2).is_some());
        assert!(first_page(new, 0).apply(&mut views));

        let accepted = delayed.apply(&mut views);

        let page = views.transcript_at_mut(new).unwrap();
        let seqs: Vec<_> = page.journal().lines().iter().map(|line| line.seq).collect();
        assert_eq!(seqs, [1, 2], "late first page duplicated the journal");
        assert!(matches!(page.load, Load::Ready));
        assert!(!accepted);

        page.restart();
        assert!(!first_page(new, 0).apply(&mut views));
        assert_eq!(
            views.transcript_at_mut(new).unwrap().journal().last_seq(),
            0
        );
    }
}
