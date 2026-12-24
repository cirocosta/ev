//! What the window does for the Archives page and for archiving: opening
//! and closing the page, taking the data plane's snapshot, acting on what
//! the reader did, and following the answers of the data plane.
//!
//! The answers (`Mail::Archives`, `Mail::Archived`) come back from a
//! runtime thread. A deletion's answers carry the ticket of the
//! deletion that asked; one that is not the current is dropped, and a
//! page that closed meanwhile drops them all. Archiving starts at once,
//! with no confirmation and no undo, as the old viewer does; an answer
//! that says the server may have acted (`Uncertain`) is told as such.

use ev_draw::color::Paint;
use ev_draw::frame::Slot as DrawSlot;
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_live::{
    ArchiveError, ArchiveMode, ArchiveReport, DeletePlan, DeleteReport, PlanRefusal, SessionKey,
};
use ev_ui::{PaintCx, Ui};
use std::fmt::Write as _;

use crate::app::{Desk, NoticeHost};
use crate::archives::{BOX, BOX_LEFT, Banner, Deletion, Library, Running, Stage};
use crate::chrome::archives::{self, Out};
use crate::icons::Icon;
use crate::sidebar::row_id;
use crate::theme::{icon, radius, role, space};
use crate::views::Closing;
use crate::wiring::Mail;

/// What the data plane answered a request of the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Planned(Result<DeletePlan, PlanRefusal>),
    Deleted(DeleteReport),
}

/// What quitting says while a deletion runs: ending now would lose its
/// report, and deletes go on against the server either way.
pub const QUIT_DELETING: &str =
    "A deletion is running. Wait for it to finish, then quit: its report says what was deleted.";

/// What the old viewer says when another client controls the session.
pub const CONTROL: &str =
    "Another client has control. Click the archive button again to take control and archive.";

impl Desk {
    /// Shows the Archives page (More > Archives, the sidebar's Archive
    /// row). A page that is open keeps its words and takes the focus.
    pub fn open_archives(&mut self) {
        if let Some(page) = &mut self.archives {
            page.focus = true;
        } else {
            self.archives = Some(Box::new(Library::new(&self.cx, &self.styles)));
            let hub = self.wiring.hub();
            hub.archives().watch(true);
            hub.set_archives(true, "");
        }
        self.leave_page();
    }

    /// Puts the page away: the data plane stops building it and drops
    /// what it held, and the conversation shows again.
    pub fn close_archives(&mut self) {
        if self.archives.take().is_some() {
            let hub = self.wiring.hub();
            hub.set_archives(false, "");
            hub.archives().watch(false);
            self.leave_page();
        }
    }

    /// Whether the Archives page shows.
    pub fn archives_open(&self) -> bool {
        self.archives.is_some()
    }

    /// The records the page lists, whatever the search keeps: the total
    /// of the snapshot it shows.
    pub fn archive_records(&self) -> Option<usize> {
        self.archives.as_ref().map(|a| a.snap.rows.len())
    }

    /// The title and the second line of the row at `index`, as the list
    /// paints them.
    pub fn archive_row(&mut self, index: usize) -> Option<(String, String)> {
        let row = self.archives.as_mut()?.row(index)?;
        let mut line = String::new();
        crate::archives::meta(&row, &mut line);
        Some((crate::archives::title_of(&row.record).to_owned(), line))
    }

    /// The row at `index` as the list gives it to its surface: what a
    /// test prepares to measure the row.
    pub fn archive_list_row(&mut self, index: usize) -> Option<crate::archives::ArchiveRow> {
        self.archives.as_mut()?.row(index)
    }

    /// Where the row at `index` is drawn, as the window's points `(x, y,
    /// w, h)`, when it is in view.
    pub fn archive_rect(&mut self, index: usize) -> Option<(f32, f32, f32, f32)> {
        let page = self.archives.as_mut()?;
        let id = ev_ui::surface::Row::id(&page.row(index)?);
        let rect = page.view.surface().row_rect(id)?;
        Some((rect.x, rect.y, rect.w, rect.h))
    }

    /// Whether the page's rows in view are prepared and no frame waits.
    pub fn archive_ready(&mut self) -> bool {
        self.archives.as_mut().is_some_and(|a| {
            a.view.layout().is_some_and(|l| {
                !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
            })
        })
    }

    /// Scrolls the page's list by `dy` points, as a wheel step does.
    pub fn archive_scroll(&mut self, dy: f32) {
        if let Some(page) = &mut self.archives {
            page.view.surface_mut().scroll_by(dy);
        }
    }

    /// For the showcase: checks the first `n` records once the page
    /// lists some, and asks to delete them when `delete`.
    pub fn archive_pose(&mut self, n: usize, delete: bool) {
        if let Some(page) = &mut self.archives {
            page.pose = Some((n, delete));
        }
    }

    /// Does what `archive_pose` asked, once the snapshot lists records.
    fn archive_posed(&mut self) {
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        if page.snap.rows.is_empty() {
            return;
        }
        let Some((n, delete)) = page.pose.take() else {
            return;
        };
        for at in 0..n {
            if let Some(key) = page.record(at).map(|r| r.summary.key.clone()) {
                page.checked.check(&key);
            }
        }
        let selection = page.checked.selection();
        if delete {
            self.begin_delete(selection);
        }
    }

    /// The record the page shows in detail.
    pub fn archive_selected(&self) -> Option<&SessionKey> {
        self.archives.as_ref()?.selected.as_ref()
    }

    /// Whether the record `id` of the first machine that holds it is
    /// checked: for a test of which records a range took.
    pub fn archive_is_checked(&self, id: &str) -> bool {
        self.archives
            .as_ref()
            .is_some_and(|a| a.checked.contains_id(id))
    }

    /// How many records are checked.
    pub fn archive_checked(&self) -> usize {
        self.archives.as_ref().map_or(0, |a| a.checked.count())
    }

    /// Whether the data plane published a snapshot the page has not
    /// taken yet: for a test that places a press between a publish and
    /// the frame that takes it.
    pub fn archive_unseen(&self) -> bool {
        self.archives
            .as_ref()
            .is_some_and(|a| a.stale(self.wiring.hub().archives().generation()))
    }

    /// Whether the page took a deletion's answers: its dialog shows or
    /// it ended.
    pub fn archive_dialog(&self) -> Option<&'static str> {
        let deletion = self.archives.as_ref()?.deletion.as_ref()?;
        Some(match deletion.stage {
            Stage::Planning => "planning",
            Stage::Asking { .. } => "asking",
            Stage::Running(_) => "running",
        })
    }

    /// What the banner of the page says, when it has one.
    pub fn archive_banner(&self) -> Option<(&str, &str)> {
        let banner = self.archives.as_ref()?.banner.as_ref()?;
        Some((&banner.title, &banner.detail))
    }

    /// Paints the page's list and what lies over its rows: the selected
    /// record's card, the row under the pointer, and the checked
    /// boxes. They are transient instances over the rows' chunks, so a
    /// check prepares nothing again.
    pub(crate) fn paint_archives(&mut self, cx: &mut PaintCx) {
        // what the reader sees from here on: a press acts on this. The
        // snapshot it replaces may be the last reference to a big list:
        // the runtime frees it, not this frame
        let old = self.archives.as_mut().and_then(|p| p.present());
        if let Some(old) = old {
            self.wiring.hub().retire(old);
        }
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        page.view.paint(cx);
        let Some(list) = page.view.rect(cx) else {
            return;
        };
        let range = page
            .view
            .layout()
            .map(|l| l.rows_in_view.clone())
            .unwrap_or_default();
        let selected = page.selected.as_ref().map(row_id);
        let hovered = page
            .view
            .hover()
            .filter(|h| h.present)
            .map(|h| h.id)
            .filter(|id| Some(*id) != selected);
        let slot = |cx: &mut PaintCx, clip: Rect| {
            cx.frame().slot(DrawSlot::new(Point::default(), clip, 1.0))
        };
        for (id, paint) in [
            (selected, Paint::indexed(role::FILL_2)),
            (hovered, Paint::indexed(role::FILL_1)),
        ] {
            let Some(row) = id.and_then(|id| page.view.surface().row_rect(id)) else {
                continue;
            };
            let clip = row.intersect(list);
            if clip.w <= 0.0 || clip.h <= 0.0 {
                continue;
            }
            let at = slot(cx, clip);
            let card = Rect::new(
                row.x + space::S8,
                row.y + space::S2,
                row.w - 2.0 * space::S8,
                row.h - 2.0 * space::S2,
            );
            cx.frame()
                .mid(Instance::quad(card, paint).radius(radius::CONTROL), at);
            // the card lies over the row's own outline of the box: draw
            // it again over the card
            let outer = Rect::new(row.x + BOX_LEFT, row.y + (row.h - BOX) / 2.0, BOX, BOX);
            cx.frame().mid(
                Instance::quad(
                    outer,
                    Paint::Indexed {
                        index: ev_draw::color::PaletteIndex(role::BG),
                        alpha: 0,
                    },
                )
                .radius(radius::SMALL)
                .border(1.0, Paint::indexed(role::TEXT_3)),
                at,
            );
        }
        for index in range {
            let Some(record) = page.record(index) else {
                continue;
            };
            if !page.checked.contains(&record.summary.key) {
                continue;
            }
            let Some(row) = page.view.surface().row_rect(row_id(&record.summary.key)) else {
                continue;
            };
            let clip = row.intersect(list);
            if clip.w <= 0.0 || clip.h <= 0.0 {
                continue;
            }
            let at = slot(cx, clip);
            let top = row.y + (row.h - BOX) / 2.0;
            let outer = Rect::new(row.x + BOX_LEFT, top, BOX, BOX);
            cx.frame().mid(
                Instance::quad(outer, Paint::indexed(role::TEXT)).radius(radius::SMALL),
                at,
            );
            self.icons
                .paint_in(cx, Icon::Check, icon::SMALL, outer, role::BG, at);
        }
    }

    /// Takes the data plane's newest snapshot, when the page is open.
    pub(crate) fn sync_archives(&mut self) {
        if self.archives.is_none() {
            return;
        }
        let slot = self.wiring.hub().archives();
        let generation = slot.generation();
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        if page.stale(generation) {
            let next = slot.load();
            page.apply(next, generation, self.wiring.hub());
        }
        self.archive_posed();
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        // the search the data plane was asked for follows the field
        if page.search.text() != page.asked {
            page.search.text().clone_into(&mut page.asked);
            page.checked.clear();
            self.wiring.hub().set_archives(true, &page.asked);
        }
    }

    /// Whether the data plane published something the page shows.
    pub(crate) fn archives_want_frame(&self) -> bool {
        let Some(page) = &self.archives else {
            return false;
        };
        page.stale(self.wiring.hub().archives().generation())
    }

    /// Declares the page in the main column.
    pub(crate) fn declare_archives(&mut self, ui: &mut Ui) {
        let width = self.page_width(ui);
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        let out = archives::declare(ui, &self.styles, page, width);
        // the strip was declared with the last frame's answer
        let list_scrolled =
            (!page.narrow || !page.preview) && page.view.layout().is_some_and(|l| l.scroll > 0.5);
        let scrolled = out.scrolled || list_scrolled;
        if scrolled != page.scrolled {
            page.scrolled = scrolled;
            self.again = true;
        }
        if out.escape {
            self.archives_escape();
        } else {
            self.archives_acts(&out, ui);
        }
    }

    /// What the reader did in the page.
    fn archives_acts(&mut self, out: &Out, ui: &mut Ui) {
        use ev_host::Modifiers;
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        if let Some((index, id, on_box, mods)) = out.click {
            self.again = true;
            // the row the reader clicked, wherever the newest snapshot
            // put it: a click never lands on whatever now sits at its index
            let at = crate::archives::locate(&page.snap.rows, index, id);
            let key = at.and_then(|at| page.record(at).map(|r| r.summary.key.clone()));
            let shift = mods.contains(Modifiers::SHIFT);
            let command = mods.contains(Modifiers::META);
            if let (Some(at), Some(key)) = (at, key) {
                if shift {
                    // the range is in the snapshot the reader saw: the hit's
                    // own index, not the row's place in a newer one
                    page.check_range(index);
                } else if on_box || command {
                    page.checked.toggle(&key);
                    page.anchor = Some(key);
                } else {
                    page.select(at, ui);
                    page.anchor = Some(key);
                    if page.narrow {
                        page.preview = true;
                    }
                }
            }
        }
        if out.list_back {
            page.preview = false;
            page.focus = true;
            self.again = true;
        }
        if out.changed {
            // the next frame's sync sends the search to the data plane
            self.again = true;
        }
        if out.step != 0 {
            page.step(out.step, ui);
            self.again = true;
        }
        if out.preview && page.narrow && page.selected_record().is_some() {
            page.preview = true;
            self.again = true;
        }
        if out.select_all || out.select_all_key {
            page.check_all();
            self.again = true;
        }
        if out.clear {
            page.checked.clear();
            self.again = true;
        }
        if out.details {
            page.details_open = !page.details_open;
            self.again = true;
        }
        if out.dismiss {
            page.banner = None;
            self.again = true;
        }
        let selected = page.selected.clone();
        let record = page.selected_record().cloned();
        if out.delete {
            let selection = page.checked.selection();
            self.begin_delete(selection);
        }
        if out.confirm {
            self.confirm_delete();
        }
        if out.cancel {
            self.cancel_delete();
        }
        if (out.open || out.full_record)
            && let Some(key) = selected.clone()
        {
            self.open_record(&key);
        }
        if out.timeline
            && let Some(key) = selected.clone()
        {
            self.open_record(&key);
            self.open_timeline_view();
        }
        if out.context
            && let Some(record) = record.as_ref()
        {
            self.start_from_context(record);
        }
        if out.review
            && let Some(record) = record
        {
            if record.reviewed() {
                // "Finish archive cleanup": the archive again, with the
                // summary it has
                self.archive(&record.summary.key);
            } else {
                self.notify("Reviewing an archive is not built yet".to_owned());
            }
        }
        if out.back {
            self.close_archives();
        }
    }

    /// Esc: the dialog, checks, narrow preview, then the page.
    pub(crate) fn archives_escape(&mut self) {
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        self.again = true;
        if let Some(deletion) = &page.deletion {
            // a deletion that runs is not undone by a key
            if !matches!(deletion.stage, Stage::Running(_)) {
                page.deletion = None;
            }
        } else if page.checked.count() > 0 {
            page.checked.clear();
        } else if page.narrow && page.preview {
            page.preview = false;
            page.focus = true;
        } else {
            self.close_archives();
        }
    }

    /// Opens Home with `record` cited before what was typed there: the
    /// citation's last line asks for it.
    fn start_from_context(&mut self, record: &ev_live::ArchiveRecord) {
        self.open_home();
        if let Some(start) = &mut self.start {
            let at = start.next_message_at();
            start.message.select(at, at);
            start.message.insert(&crate::archives::context(record));
            start.refs.follow_edits(&start.message);
            let end = start.message.text().len();
            start.message.select(end, end);
        }
    }

    /// Opens an archived session's full record: its conversation in a
    /// tab, which a closed session keeps read-only.
    fn open_record(&mut self, key: &SessionKey) {
        self.open_session(key);
    }

    // -- deleting ---------------------------------------------------------

    fn begin_delete(&mut self, selection: Vec<SessionKey>) {
        // one deletion at a time: the report of a running one is told to
        // the window, and a second would share its page
        if self.deleting.is_some() {
            self.notify("A deletion is still running".to_owned());
            return;
        }
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        if page.deletion.is_some() {
            return;
        }
        page.banner = None;
        self.delete_ticket += 1;
        let ticket = self.delete_ticket;
        page.deletion = Some(Deletion {
            ticket,
            name: String::new(),
            progress: String::new(),
            stage: Stage::Planning,
        });
        let (inbox, waker) = (std::sync::Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring.hub().plan_delete(selection, move |plan| {
            inbox.push(Mail::Archives(ticket, Answer::Planned(plan)), &waker);
        });
        self.again = true;
    }

    fn confirm_delete(&mut self) {
        // what the dialog asked is not what the window holds now when the
        // reader typed meanwhile: look again before anything is sent
        let asked = match self.archives.as_ref().and_then(|a| a.deletion.as_ref()) {
            Some(Deletion {
                stage: Stage::Asking { plan, drafts, .. },
                ..
            }) => Some((std::sync::Arc::clone(plan), *drafts)),
            _ => None,
        };
        if let Some((plan, drafts)) = asked {
            if self.saves_in(&plan) {
                self.notify(
                    "Wait for file saves to finish, then click Delete permanently again."
                        .to_owned(),
                );
                return;
            }
            if !drafts && self.drafts_in(&plan) {
                // ask again, now with the words that say what goes
                if let Some(Deletion {
                    stage: Stage::Asking { drafts, .. },
                    ..
                }) = self.archives.as_mut().and_then(|a| a.deletion.as_mut())
                {
                    *drafts = true;
                }
                self.again = true;
                return;
            }
        }
        let Some(page) = self.archives.as_mut() else {
            return;
        };
        let Some(deletion) = &mut page.deletion else {
            return;
        };
        let Stage::Asking { plan, .. } = &deletion.stage else {
            return;
        };
        let plan = std::sync::Arc::clone(plan);
        let ticket = deletion.ticket;
        deletion.stage = Stage::Running(std::sync::Arc::clone(&plan));
        let warned = self
            .tabs
            .iter()
            .filter(|t| {
                plan.targets.contains(&t.key)
                    && (!t.data.composer.field.text().is_empty()
                        || !t.data.composer.attach.is_empty())
            })
            .map(|t| (t.serial, t.data.composer.draft_revision()))
            .collect();
        let warned_files = self
            .file_tabs()
            .iter()
            .filter(|t| t.dirty() && plan.targets.contains(t.session()))
            .map(|t| (t.serial, t.host.editor().document().buffer().revision()))
            .collect();
        self.deleting = Some(Running {
            ticket,
            plan: std::sync::Arc::clone(&plan),
            warned,
            warned_files,
        });
        let (inbox, waker) = (std::sync::Arc::clone(&self.inbox), self.cx.waker.clone());
        let (steps, step_waker) = (std::sync::Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring.hub().delete_sessions(
            plan,
            move |done| steps.push(Mail::ArchivesStep(ticket, done), &step_waker),
            move |report| {
                inbox.push(Mail::Archives(ticket, Answer::Deleted(report)), &waker);
            },
        );
        self.again = true;
    }

    fn cancel_delete(&mut self) {
        if let Some(page) = &mut self.archives
            && page
                .deletion
                .as_ref()
                .is_some_and(|d| !matches!(d.stage, Stage::Running(_)))
        {
            page.deletion = None;
            self.again = true;
        }
    }

    /// Whether a file of one of `plan`'s sessions is being saved: its
    /// text would be written to a session that is about to go.
    fn saves_in(&self, plan: &DeletePlan) -> bool {
        self.file_tabs()
            .iter()
            .any(|tab| tab.host.saving() && plan.targets.contains(tab.session()))
    }

    /// Whether a file tab or an unsent message of one of `plan`'s
    /// sessions holds text that deleting would discard.
    fn drafts_in(&self, plan: &DeletePlan) -> bool {
        let planned = |key: &SessionKey| plan.targets.contains(key);
        self.file_tabs()
            .iter()
            .any(|tab| tab.dirty() && planned(tab.session()))
            || self.tabs.iter().any(|tab| {
                planned(&tab.key)
                    && (!tab.data.composer.field.text().is_empty()
                        || !tab.data.composer.attach.is_empty())
            })
    }

    /// How far the running deletion is: the dialog says it.
    pub(crate) fn archives_step(&mut self, ticket: u64, done: usize) {
        let Some(running) = self.deleting.as_ref().filter(|r| r.ticket == ticket) else {
            return;
        };
        let total = running.plan.targets.len();
        if let Some(deletion) = self
            .archives
            .as_mut()
            .and_then(|a| a.deletion.as_mut())
            .filter(|d| d.ticket == ticket)
        {
            deletion.progress = format!("Deleting {done} of {total}...");
            self.again = true;
        }
    }

    /// An answer of the data plane to the page's request.
    pub(crate) fn archives_answer(&mut self, ticket: u64, answer: Answer) {
        // the report of the deletion that runs is the window's: it counts
        // whether the page is open or not
        if let Answer::Deleted(report) = &answer {
            if self.deleting.as_ref().is_some_and(|d| d.ticket == ticket)
                && let Some(running) = self.deleting.take()
            {
                self.deleted(&running, report);
            }
            return;
        }
        let current = self
            .archives
            .as_ref()
            .and_then(|a| a.deletion.as_ref())
            .map(|d| d.ticket);
        if current != Some(ticket) {
            return;
        }
        self.again = true;
        match answer {
            Answer::Planned(Ok(plan)) => {
                let drafts = self.drafts_in(&plan);
                if let Some(page) = &mut self.archives
                    && let Some(deletion) = &mut page.deletion
                {
                    if plan.targets.is_empty() {
                        // every tree was refused: say why, delete nothing
                        deletion_ends(
                            page,
                            "Could not delete sessions",
                            plan.skipped.join("\n"),
                            true,
                        );
                    } else {
                        if let [only] = &*plan.targets {
                            deletion.name = page
                                .snap
                                .position(only)
                                .and_then(|at| page.snap.rows.get(at))
                                .map(|r| {
                                    format!(
                                        "{} \u{b7} {}",
                                        crate::archives::title_of(r),
                                        r.summary.key.machine
                                    )
                                })
                                .unwrap_or_default();
                        }
                        deletion.stage = Stage::Asking {
                            plan: std::sync::Arc::new(plan),
                            drafts,
                        };
                    }
                }
            }
            Answer::Planned(Err(why)) => {
                if let Some(page) = &mut self.archives {
                    deletion_ends(page, "Could not delete sessions", why.to_string(), true);
                }
            }
            Answer::Deleted(_) => {}
        }
    }

    /// What the page and the window do once the deletions ended.
    fn deleted(&mut self, running: &Running, report: &DeleteReport) {
        self.again = true;
        let plan = std::sync::Arc::clone(&running.plan);
        // the sessions that are gone leave the window: their tabs close
        // (with any unsaved text, as the dialog said)
        let page = self.archives.take();
        let mut kept_open: Vec<String> = Vec::new();
        for key in &report.removed {
            let serials: Vec<u64> = self
                .file_tabs()
                .iter()
                .filter(|t| t.session() == key)
                .map(|t| t.serial)
                .collect();
            for serial in serials {
                if let Some(&(_, revision)) =
                    running.warned_files.iter().find(|(id, _)| *id == serial)
                {
                    self.views
                        .file_closing
                        .push((serial, Closing::Discard { revision }));
                } else {
                    self.close_file(serial);
                }
            }
            self.details.remove(key);
            self.files.remove(key);
            let at = self.tabs.iter().position(|t| t.key == *key);
            if let Some((at, tab)) = at.and_then(|at| self.tabs.get(at).map(|tab| (at, tab))) {
                let composer = &tab.data.composer;
                // the confirmation covered only the draft as it was then
                if (!composer.field.text().is_empty() || !composer.attach.is_empty())
                    && !running
                        .warned
                        .contains(&(tab.serial, composer.draft_revision()))
                {
                    kept_open.push(key.id.to_string());
                } else {
                    self.close_tab(at);
                }
            }
            self.tabs.forget(key);
            self.closed_answers.remove(key);
        }
        self.archives = page;
        let (title, detail, failed) = deletion_words(&plan, report);
        let (detail, failed) = if kept_open.is_empty() {
            (detail, failed)
        } else {
            (
                format!(
                    "{detail}\nDeleted, but its unsent message stays in the open tab: {}. Copy it before closing.",
                    kept_open.join(", ")
                ),
                true,
            )
        };
        let page = self.archives.as_mut().filter(|p| {
            p.deletion
                .as_ref()
                .is_some_and(|d| d.ticket == running.ticket)
        });
        if let Some(page) = page {
            page.checked.clear();
            deletion_ends(page, title, detail, failed);
        } else {
            // the page was put away meanwhile: the toast says it
            self.notify_at(NoticeHost::Window, format!("{title}: {detail}"));
        }
    }

    // -- archiving --------------------------------------------------------

    /// Archives `key` and the subagents under it that are not archived
    /// yet. It starts at once, with no confirmation and no undo. A first
    /// attempt that another client's control refused arms the session:
    /// archiving it again takes control.
    pub fn archive(&mut self, key: &SessionKey) {
        let snap = self.wiring.directory().load();
        if self.named_identity(key).is_some()
            || snap.assistants.iter().any(|summary| summary.key == *key)
        {
            self.notify("The assistant is one lasting conversation: it cannot be archived.".into());
            return;
        }
        // the server removes the workspace under an open file: refuse while
        // a file of the session or of a subagent under it has unsaved edits
        // or a save in flight, as a delete does
        if let Some(why) = self.archive_blocker(key) {
            self.notify(why.to_owned());
            return;
        }
        let claim = self.archive_armed.as_ref() == Some(key);
        self.archive_armed = None;
        let mode = ArchiveMode {
            claim,
            discard: None,
        };
        let (inbox, waker) = (std::sync::Arc::clone(&self.inbox), self.cx.waker.clone());
        let asked = key.clone();
        let host = self.notice_host();
        let name = self.archive_name(key);
        self.notify_at(host, archive_pending(&name));
        self.archive_noticed = Some(key.clone());
        self.wiring.hub().archive_session(key, mode, move |report| {
            inbox.push(Mail::Archived(host, asked, name, report), &waker);
        });
    }

    /// What the notices call a session being archived: its title, as the
    /// reader knows it, else the start of its id.
    fn archive_name(&self, key: &SessionKey) -> String {
        self.wiring
            .directory()
            .load()
            .session(key)
            .map(|s| s.title.trim().to_owned())
            .filter(|title| !title.is_empty())
            .map_or_else(
                || crate::feed::view::short(&key.id).to_owned(),
                |title| format!("\u{201c}{title}\u{201d}"),
            )
    }

    /// What keeps `key` from being archived now: an open file of it or of
    /// a subagent under it that holds unsaved edits or a save in flight.
    fn archive_blocker(&self, key: &SessionKey) -> Option<&'static str> {
        let dir = self.wiring.directory().load();
        let in_tree = |session: &SessionKey| {
            let mut at = session.clone();
            // a parent chain is a few links; the bound stops a cycle
            for _ in 0..64 {
                if at == *key {
                    return true;
                }
                match dir.session(&at).and_then(|s| s.parent.clone()) {
                    Some(parent) => at = parent,
                    None => return false,
                }
            }
            false
        };
        blocker(
            self.file_tabs()
                .iter()
                .map(|t| (t.session(), t.dirty(), t.host.saving())),
            in_tree,
        )
    }

    /// How an archive ended: the sessions it closed leave their tabs, and
    /// a step that stopped says why in the old viewer's words.
    pub(crate) fn archived(
        &mut self,
        host: NoticeHost,
        key: &SessionKey,
        name: &str,
        report: &ArchiveReport,
    ) {
        self.again = true;
        let page = self.archives.take();
        let mut held_draft = false;
        let mut closed_tab = false;
        // the server closed their terminals; the listing that says so can
        // come after this report, and a live terminal keeps its tab
        if self
            .views
            .retain_term_sessions(|key| !report.archived.contains(key))
        {
            self.sync_watches();
            self.terminals_changed();
        }
        for done in &report.archived {
            let at = self.tabs.iter().position(|t| t.key == *done);
            if let Some(at) = at {
                // a tab that holds an unsent message or images stays: closing
                // it would discard what the reader wrote
                let unsent = self.tabs.get(at).is_some_and(|t| {
                    !t.data.composer.field.text().is_empty() || !t.data.composer.attach.is_empty()
                });
                if unsent {
                    held_draft = true;
                } else {
                    self.close_tab(at);
                    closed_tab = true;
                }
            }
        }
        self.archives = page;
        let Some((stopped, error)) = &report.stopped else {
            if held_draft {
                self.notify_at(host, "Tabs with unsent drafts stay open.".into());
            } else if !closed_tab {
                self.notify_at(host, format!("Archived {name}"));
            } else if self
                .notice
                .as_ref()
                .is_some_and(|notice| notice.host == host && notice.text == archive_pending(name))
                && self.archive_noticed.as_ref() == Some(key)
            {
                self.notice = None;
            }
            return;
        };
        match error {
            ArchiveError::NotController => {
                self.archive_armed = Some(key.clone());
                self.notify_at(host, CONTROL.to_owned());
            }
            ArchiveError::WorkspaceDirty(_) => {
                // the session is closed and its workspace is kept: the
                // library shows the record with its cleanup pending
                self.notify_at(host, error.to_string());
                self.open_archives();
            }
            ArchiveError::Uncertain(_) => {
                // the server may have acted: not "could not"
                self.notify_at(
                    host,
                    format!(
                        "Archiving {} may or may not have finished: {error}",
                        crate::feed::view::short(&stopped.id)
                    ),
                );
            }
            ArchiveError::Refused { .. } | ArchiveError::Failed(_) => {
                self.notify_at(
                    host,
                    format!(
                        "Could not archive {}: {error}",
                        crate::feed::view::short(&stopped.id)
                    ),
                );
            }
        }
    }
}

fn archive_pending(name: &str) -> String {
    format!("Archiving {name}...")
}

/// What an open file says against archiving: `(session, unsaved edits,
/// save in flight)` of each file, and whether its session is the one
/// archived or under it.
pub(crate) fn blocker<'a>(
    files: impl Iterator<Item = (&'a SessionKey, bool, bool)>,
    in_tree: impl Fn(&SessionKey) -> bool,
) -> Option<&'static str> {
    let mut saving = false;
    for (session, dirty, saves) in files {
        if !in_tree(session) {
            continue;
        }
        if dirty {
            return Some(
                "A file of this session has unsaved changes: save or close it before archiving, which removes the workspace.",
            );
        }
        saving |= saves;
    }
    saving.then_some("Wait for file saves to finish, then archive again.")
}

/// Ends a deletion that did not run or ran: the dialog goes and the page
/// says how it went.
fn deletion_ends(page: &mut Library, title: &str, detail: String, failed: bool) {
    page.deletion = None;
    page.banner = Some(Banner {
        title: title.to_owned(),
        detail,
        failed,
    });
}

/// What a deletion's report says: the banner's title, its words and
/// whether it is a failure. A delete whose answer was lost may have
/// happened, so it is named apart from the ones known to be kept, and
/// every failure is named, not only the first.
fn deletion_words(plan: &DeletePlan, report: &DeleteReport) -> (&'static str, String, bool) {
    if let Some(why) = &report.refused {
        return ("Session deletion", why.to_string(), true);
    }
    let uncertain = report
        .failed
        .iter()
        .filter(|(_, error)| matches!(error, ev_live::DeleteError::Uncertain(_)))
        .count();
    let unsent = report.unsent.len();
    let kept = plan
        .targets
        .len()
        .saturating_sub(report.removed.len() + uncertain + unsent);
    let mut detail = format!("Deleted {}", plural(report.removed.len()));
    if kept > 0 {
        let _ = write!(detail, "; kept {}", plural(kept));
    }
    if uncertain > 0 {
        let _ = write!(
            detail,
            "; {} may or may not have been deleted",
            plural(uncertain)
        );
    }
    if unsent > 0 {
        let _ = write!(
            detail,
            "; {} not sent, their machine did not answer",
            plural(unsent)
        );
    }
    if !plan.skipped.is_empty() {
        let _ = write!(
            detail,
            "; skipped {}",
            crate::archives::trees(plan.skipped.len())
        );
    }
    if !report.failed.is_empty() || !report.unsent.is_empty() || !plan.skipped.is_empty() {
        detail.push('.');
    }
    for (key, error) in &report.failed {
        let _ = write!(detail, "\n{} / {}: {error}", key.machine, key.id);
    }
    for key in &report.unsent {
        let _ = write!(detail, "\n{} / {}: not sent", key.machine, key.id);
    }
    for skipped in &plan.skipped {
        let _ = write!(detail, "\n{skipped}");
    }
    let title = if uncertain > 0 {
        "Session deletion may be incomplete"
    } else {
        "Session deletion"
    };
    (
        title,
        detail,
        kept > 0 || !report.failed.is_empty() || !plan.skipped.is_empty(),
    )
}

fn plural(n: usize) -> String {
    if n == 1 {
        "1 session".to_owned()
    } else {
        format!("{n} sessions")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &str) -> SessionKey {
        SessionKey::new("alpha", id)
    }

    #[test]
    fn an_archive_waits_for_unsaved_files_and_saves_of_its_tree_only() {
        let (a, b, other) = (key("a"), key("b"), key("other"));
        let in_tree = |k: &SessionKey| *k == a || *k == b;
        // a clean file of the tree, a dirty one elsewhere: nothing stops it
        let files = [(&a, false, false), (&other, true, true)];
        assert_eq!(blocker(files.into_iter(), in_tree), None);
        // unsaved edits in a subagent's file
        let files = [(&b, true, false)];
        assert!(blocker(files.into_iter(), in_tree).is_some_and(|w| w.contains("unsaved")));
        // a save in flight
        let files = [(&a, false, true)];
        assert!(blocker(files.into_iter(), in_tree).is_some_and(|w| w.contains("file saves")));
    }
}
