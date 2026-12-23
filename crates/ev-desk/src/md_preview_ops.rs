//! What the window does with a file tab's Markdown preview: switching
//! between the editor and the preview (Toggle File Preview, its key, the
//! palette, "Edit | Split | Preview" in the header), keeping the reader at
//! the same place across the switch, asking the runtime for the document
//! of the editor's text, and declaring and painting the page. The
//! preview's state is in [`md_preview`](crate::md_preview).
//!
//! The place maps through the lines of the file: the editor's first line
//! in view becomes the piece the preview shows at its top, and the piece
//! the preview is anchored on becomes the editor's first line. A piece
//! knows its line exactly at the start of each block; inside a list, a
//! table or a quote the lines are spread over its rows.

use std::sync::Arc;

use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::app::Desk;
#[cfg(feature = "probe")]
use crate::chrome::controls::segmented;
use crate::chrome::controls::{Button, Kind, button};
use crate::document::Phase;
use crate::feed::hit::Hit;
use crate::file_tabs::{FileMode, Identity};
use crate::icons::Mark;
use crate::md_preview::adopt::FileRevision;
use crate::md_preview::{MdPreview, TOP, is_markdown};
use crate::md_preview_disk::DiskFollow;
#[cfg(feature = "probe")]
use crate::theme::height;
use crate::theme::{Styles, role, space};
use crate::{panes::Resource, views::Body};

/// A companion keeps its surface and admitted image route when its editor closes.
pub struct Companion {
    pub(crate) label: String,
    pub(crate) identity: Identity,
    pub(crate) session: ev_live::SessionKey,
    shared_root: Option<Arc<str>>,
    pub(crate) source: Source,
    pub(crate) disk: DiskFollow,
    reopen: Option<Reopen>,
    pub(crate) preview: Option<Box<MdPreview>>,
    line: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct PreviewOpen {
    companion: Option<u64>,
    line: Option<u32>,
}

#[derive(Clone, Copy)]
pub(crate) struct PreviewReturn {
    pub(crate) pane: crate::panes::PaneId,
    pub(crate) preview: u64,
    editor: u64,
    top: u32,
}

struct Reopen {
    editor: u64,
    line: Option<u32>,
}

pub(crate) enum Source {
    Editor(u64),
    Saved(Option<(ev_edit::buffer::Snapshot, FileRevision)>),
}

/// What the reader did in the preview's page this frame.
#[derive(Clone, Default)]
pub struct PageOut {
    /// Edit was pressed on a refusal.
    pub edit: bool,
    /// A link that responds was clicked: a web or mail link, or a heading
    /// of the document.
    pub link: Option<Arc<str>>,
    /// Clipboard contents requested by the preview.
    pub(crate) copy: Option<(usize, String)>,
    /// Fit was pressed on the diagram of the piece at this index.
    pub fit: Option<usize>,
}

/// The shared mode control used by legacy preview probes.
#[cfg(feature = "probe")]
pub(crate) fn head(ui: &mut Ui, styles: &Styles, mode: FileMode) -> Option<FileMode> {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .padding(Edges {
            left: space::S12,
            // the last segment's words end 24 before the edge
            right: space::S12,
            top: 0.0,
            bottom: 0.0,
        })
        .align(Align::End, Align::Center);
    let mut picked = None;
    ui.container(Id::new("file-head"), &row, |ui| {
        let modes = [FileMode::Edit, FileMode::Split, FileMode::Preview];
        let on = modes.iter().position(|&item| item == mode).unwrap_or(0);
        picked = segmented(
            ui,
            styles,
            Id::new("edit-preview"),
            &["Edit", "Split", "Preview"],
            on,
        )
        .map(|at| modes[at]);
    });
    picked
}

/// Declares the preview's page: its rows, or what stands in their place
/// (that it is being read, that it is empty, or why it cannot be shown,
/// with Edit). `focus` gives the rows the keyboard.
#[allow(clippy::too_many_lines)] // one preview declaration with its controls
pub(crate) fn page(
    ui: &mut Ui,
    styles: &Styles,
    (marks, float): (&mut Vec<Mark>, &mut crate::icons::FloatMarks),
    preview: &mut MdPreview,
    focus: bool,
    can_edit: bool,
) -> PageOut {
    let mut out = PageOut::default();
    preview.declare_area(ui);
    preview.presented_node = None;
    let surface = Id::new("md-preview");
    ui.spacer(Sizing::GROW, Sizing::Fixed(TOP));
    if let Some(words) = preview.words() {
        // borrowed: a frame that shows the same words makes no text
        let failed = preview.failed().is_some();
        let column = Style::column()
            .grow()
            .gap(space::S12)
            .padding(Edges::xy(space::S24, 0.0))
            .align(Align::Center, Align::Center);
        ui.container(Id::new("md-preview-area"), &Style::column().grow(), |ui| {
            // focus the same node before and after rows arrive.
            if focus {
                ui.focus(surface);
            }
            ui.control(surface, Role::List, "Markdown preview", &column, |ui, _| {
                let slot = if failed { role::TEXT_2 } else { role::TEXT_3 };
                let style = styles.ui.with_paint(ev_draw::color::Paint::indexed(slot));
                ui.label(Id::new("words"), words, &style, true);
                out.edit = failed
                    && can_edit
                    && button(
                        ui,
                        styles,
                        Some(marks),
                        Id::new("edit"),
                        Button::new(Kind::Secondary, "Edit"),
                    );
            });
        });
        return out;
    }
    preview.frame_search(ui);
    let area = ui.rect(Id::new("md-preview-area"));
    let mut response = None;
    let mut header = None;
    ui.container(Id::new("md-preview-area"), &Style::column().grow(), |ui| {
        if focus {
            ui.focus(surface);
        }
        let mut declared = preview.view.declare(ui);
        if let Some((order, text)) = preview.copy_code_controls(ui, float, surface)
            && declared
                .selection_copy
                .as_ref()
                .is_none_or(|(last, _)| order > *last)
        {
            declared.selection_copy = Some((order, text));
        }
        header = preview.diagram_header_controls(ui, styles);
        preview.presented_node = Some(declared.response.id());
        response = Some(declared);
    });
    match header {
        Some((index, crate::diagram::pose::Action::Fit)) => out.fit = Some(index),
        Some((index, crate::diagram::pose::Action::Source)) => {
            preview.toggle_source(index);
            ui.request_frame();
        }
        None => {}
    }
    // Cmd-F's bar floats over the preview's top, as over the feed
    if let (Some(area), Some(search)) = (area, preview.search()) {
        let bar = crate::chrome::search::bar(
            ui,
            styles,
            search.bar_input(),
            float,
            (Id::new("md-preview-area"), area.w),
            0.0,
            "Find in preview",
        );
        if bar.changed {
            preview.search_changed();
        }
        if bar.previous || bar.next || bar.submitted {
            preview.search_step(bar.next || bar.submitted, ui);
        }
        if bar.close {
            preview.leave_search(ui);
            if let Some(node) = preview.presented_node {
                ui.focus_node(node);
            }
        }
        if bar != crate::chrome::search::Outcome::default() {
            ui.request_frame();
        }
    }
    let Some(response) = response else {
        return out;
    };
    out.copy = response.selection_copy;
    if let Some(click) = response.click
        // a worker adoption may follow the last paint: the hit still
        // belongs to that presented row, not its replacement at index
        && click.hit.present
        && preview.document().ids.get(click.hit.index) == Some(&click.hit.id)
        && let Some(hit) = click.hit.hit
    {
        let index = click.hit.index;
        if hit == crate::feed::hit::IMAGE_RETRY {
            if preview.view.surface().hit_is_current(&click.hit)
                && preview.retry_image(click.hit.id)
            {
                ui.request_frame();
            }
        } else if let Some(hit) = Hit::decode(hit) {
            match hit {
                Hit::Link(span) => out.link = preview.link_at(index, span as usize),
                Hit::Source => preview.toggle_source(index),
                Hit::Fit => out.fit = Some(index),
                _ => {}
            }
            ui.request_frame();
        }
    }
    out
}

impl Desk {
    /// The live editor subscribed to by the companion, if it has one.
    pub fn preview_source(&self, serial: u64) -> Option<u64> {
        match self.views.companion(serial)?.source {
            Source::Editor(source) => Some(source),
            Source::Saved(_) => None,
        }
    }

    pub(crate) fn preview_companion(&self, source: u64) -> Option<u64> {
        self.views.iter().find_map(|view| match &view.body {
            Body::Preview(tab)
                if matches!(tab.source, Source::Editor(serial) if serial == source)
                    || tab
                        .reopen
                        .as_ref()
                        .is_some_and(|reopen| reopen.editor == source) =>
            {
                Some(view.serial)
            }
            _ => None,
        })
    }

    pub(crate) fn refresh_file_shared_root(
        &mut self,
        source: u64,
        session: &ev_live::SessionKey,
        shared_root: Option<Arc<str>>,
    ) {
        if let Some(serial) = self.preview_companion(source) {
            let companion = self.views.companion_mut(serial).expect("companion exists");
            if companion.reopen.is_some() && &companion.session != session {
                // keeping this route supersedes the saved preview's reopen
                self.detach_companion(source, Some(session));
            } else {
                companion.shared_root.clone_from(&shared_root);
            }
        }
        let tab = self.views.file_mut(source).expect("refreshed file");
        tab.host.adapter_mut().shared_root = shared_root;
    }

    pub(crate) fn detach_companion(
        &mut self,
        source: u64,
        next_session: Option<&ev_live::SessionKey>,
    ) {
        let companion = self.preview_companion(source);
        if companion
            .and_then(|serial| self.views.companion(serial))
            .is_some_and(|tab| tab.reopen.is_some() && next_session == Some(&tab.session))
        {
            // this saved preview is waiting for precisely this route
            return;
        }
        if self
            .preview_return
            .is_some_and(|request| request.editor == source)
        {
            self.preview_return = None;
        }
        let Some(serial) = companion else {
            return;
        };
        let companion = self.views.companion_mut(serial).expect("companion exists");
        if companion.reopen.take().is_some() {
            // closing a pending reopen must not replace the saved snapshot
            return;
        }
        let Some(tab) = self.views.file(source) else {
            return;
        };
        let saved = if !tab.dirty() && *tab.host.phase() == Phase::Ready {
            let editor = tab.host.editor();
            Some((
                editor.document().buffer().snapshot(),
                FileRevision::of(source, editor),
            ))
        } else {
            tab.host
                .saved_snapshot()
                .map(|(snapshot, generation, number)| {
                    (
                        snapshot.clone(),
                        FileRevision {
                            editor: source,
                            generation: *generation,
                            number: *number,
                        },
                    )
                })
        };
        let files = &tab.host.editor().files;
        self.set_saved_companion(
            serial,
            saved,
            (source, files.generation),
            files.version.clone(),
            tab.host.saved_eol(),
        );
    }

    fn set_saved_companion(
        &mut self,
        serial: u64,
        saved: Option<(ev_edit::buffer::Snapshot, FileRevision)>,
        load: (u64, u64),
        version: Option<String>,
        eol: &'static str,
    ) {
        let tab = self.views.companion_mut(serial).expect("companion exists");
        tab.source = Source::Saved(saved);
        tab.disk.detach(self.wiring.hub(), load, version, eol);
        let revision = self.preview_revision(serial);
        if self.preview_disk(serial).is_some()
            && self
                .views
                .preview(serial)
                .is_some_and(|preview| preview.shown_disk_revision(serial).is_some())
        {
            if let Some(preview) = self
                .views
                .companion_mut(serial)
                .and_then(|tab| tab.preview.as_mut())
            {
                preview.discard_unavailable_line(revision);
            }
            return;
        }
        if self
            .views
            .preview(serial)
            .is_some_and(|preview| !preview.shows_revision(revision))
        {
            self.dismiss_view_expansion(serial);
        }
        let tab = self.views.companion_mut(serial).expect("companion exists");
        if let Some(preview) = &mut tab.preview {
            preview.detach_source(revision);
        }
    }

    pub(crate) fn open_preview_tab(&mut self, source: u64) {
        if !self.toggle_json_preview(source)
            && !self.toggle_table_preview(source)
            && !self.open_html_preview(source)
        {
            if let Some((serial, line, revision)) = self.linked_editor_line(source) {
                self.views
                    .companion_mut(serial)
                    .and_then(|tab| tab.preview.as_mut())
                    .expect("linked preview")
                    .navigate_editor_line(line, revision);
                self.show_view(serial);
            } else {
                self.open_preview_tab_at(source, None);
            }
        }
    }

    /// A toggle of a ready, already linked editor takes its current place.
    /// A saved companion or pending reopen keeps its own place instead.
    fn linked_editor_line(&self, source: u64) -> Option<(u64, u32, FileRevision)> {
        let serial = self.preview_companion(source)?;
        let tab = self.views.file(source)?;
        let preview = self.views.preview(serial)?;
        if self.preview_source(serial) != Some(source)
            || *tab.host.phase() != Phase::Ready
            || tab.pending_route.is_some()
            // The disk preview can show other bytes than the editor. Its
            // reading position is independent of the draft's source line.
            || self.preview_disk(serial).is_some()
        {
            return None;
        }
        let editor = tab.host.editor();
        let revision = FileRevision::of(source, editor);
        let line = u32::try_from(editor.visible_lines().start).unwrap_or(u32::MAX);
        // Do not reset a fractional scroll offset for the same line and revision.
        let at_line = preview.top_line() == Some(line) && preview.shows_revision(Some(revision));
        (!at_line).then_some((serial, line, revision))
    }

    pub(crate) fn open_preview_tab_at(&mut self, source: u64, line: Option<u32>) {
        let Some(tab) = self
            .views
            .file(source)
            .filter(|tab| is_markdown(&tab.identity.path))
        else {
            return;
        };
        let linked = self.preview_companion(source);
        let matching = linked.or_else(|| self.saved_preview_for(tab));
        if tab.pending_route.is_some() {
            let route = self
                .views
                .file_mut(source)
                .unwrap()
                .pending_route
                .as_mut()
                .unwrap();
            let line = line.or_else(|| route.preview.as_ref().and_then(|open| open.line));
            route.preview = Some(PreviewOpen {
                companion: matching,
                line,
            });
            if let Some(serial) = matching {
                self.show_view(serial);
            }
            return;
        }
        if let Some(serial) = linked {
            if let Some(line) = line {
                if let Some(reopen) = self
                    .views
                    .companion_mut(serial)
                    .and_then(|tab| tab.reopen.as_mut())
                {
                    reopen.line = Some(line);
                } else {
                    self.navigate_companion(serial, line);
                }
            }
            self.show_view(serial);
            return;
        }
        let serial = self.attach_preview(source, matching, line);
        self.show_view(serial);
    }

    pub(crate) fn resume_preview_open(&mut self, source: u64, request: PreviewOpen) {
        // closing the requested companion cancels the open, not the route
        if request
            .companion
            .is_some_and(|serial| self.views.companion(serial).is_none())
        {
            return;
        }
        let serial = self.attach_preview(source, request.companion, request.line);
        if request.companion.is_none()
            && !self.covered()
            && self.command_resource() == Some(Resource::View(source))
        {
            self.show_view(serial);
        }
    }

    pub(crate) fn resume_preview_after_close(
        &mut self,
        source: u64,
        session: &ev_live::SessionKey,
        request: PreviewOpen,
    ) {
        // the close still wins for the editor; only the newer preview open
        // moves to the admitted route, backed by the acknowledged write
        let tab = self.views.file(source).expect("closing file");
        let Some((snapshot, generation, number)) = tab.host.saved_snapshot() else {
            return;
        };
        let saved = Some((
            snapshot.clone(),
            FileRevision {
                editor: source,
                generation: *generation,
                number: *number,
            },
        ));
        let files = &tab.host.editor().files;
        let version = files.version.clone();
        let load = (source, files.generation);
        let eol = tab.host.saved_eol();
        if let Some(serial) = request.companion {
            if self.views.companion(serial).is_none() {
                return; // explicitly closed while the save was pending
            }
            let shared_root = tab.host.adapter().shared_root.clone();
            self.rebind_companion(serial, session, shared_root);
            self.set_saved_companion(serial, saved, load, version, eol);
            if let Some(line) = request.line {
                self.navigate_companion(serial, line);
            }
            return;
        }
        let companion = Companion {
            label: format!("{} (preview)", tab.label),
            identity: tab.identity.clone(),
            session: session.clone(),
            shared_root: tab.host.adapter().shared_root.clone(),
            source: Source::Saved(saved),
            disk: DiskFollow::detached(version, eol),
            reopen: None,
            preview: None,
            line: request.line.unwrap_or(tab.preview_line),
        };
        let pane = self
            .panes
            .placement(Resource::View(source))
            .unwrap_or(self.panes.command());
        let serial = self.push_view_in(pane, session, Body::Preview(Box::new(companion)));
        if !self.covered() && self.command_resource() == Some(Resource::View(source)) {
            self.show_view(serial);
        }
    }

    fn saved_preview_for(&self, tab: &crate::file_tabs::FileTab) -> Option<u64> {
        self.views.iter().find_map(|view| match &view.body {
            Body::Preview(companion)
                if matches!(companion.source, Source::Saved(_))
                    && companion.identity.matches_route(
                        &tab.identity,
                        (&companion.session, &companion.shared_root),
                        (tab.session(), &tab.host.adapter().shared_root),
                    ) =>
            {
                Some(view.serial)
            }
            _ => None,
        })
    }

    fn attach_preview(&mut self, source: u64, matching: Option<u64>, line: Option<u32>) -> u64 {
        let tab = self.views.file(source).expect("admitted file");
        if let Some(serial) = matching.or_else(|| self.saved_preview_for(tab)) {
            let session = tab.session().clone();
            let shared_root = tab.host.adapter().shared_root.clone();
            self.set_file_mode(source, FileMode::Edit);
            self.apply_file_mode(source);
            let companion = self
                .views
                .companion_mut(serial)
                .expect("matching companion");
            companion.reopen = Some(Reopen {
                editor: source,
                line,
            });
            self.rebind_companion(serial, &session, shared_root);
            self.follow_ready_preview(source);
            return serial;
        }
        let mut companion = Companion {
            label: format!("{} (preview)", tab.label),
            identity: tab.identity.clone(),
            session: tab.session().clone(),
            shared_root: tab.host.adapter().shared_root.clone(),
            source: Source::Editor(source),
            disk: DiskFollow::default(),
            reopen: None,
            preview: None,
            line: tab.preview_line,
        };
        let owner = self.views.get(source).expect("source view").owner.clone();
        let pane = self
            .panes
            .placement(Resource::View(source))
            .unwrap_or(self.panes.command());
        self.set_file_mode(source, FileMode::Edit);
        self.apply_file_mode(source);
        let tab = self.views.file(source).expect("source view");
        if let Some(line) = line {
            companion.line = line;
        } else if *tab.host.phase() == Phase::Ready {
            companion.line =
                u32::try_from(tab.host.editor().visible_lines().start).unwrap_or(u32::MAX);
        }
        self.push_view_in(pane, &owner, Body::Preview(Box::new(companion)))
    }

    fn rebind_companion(
        &mut self,
        serial: u64,
        session: &ev_live::SessionKey,
        shared_root: Option<Arc<str>>,
    ) {
        let companion = self.views.companion_mut(serial).expect("companion exists");
        companion.shared_root = shared_root;
        if &companion.session == session {
            return;
        }
        companion.session = session.clone();
        companion.disk.rebind(self.wiring.hub());
        if let Some(preview) = &mut companion.preview {
            preview.rebind_image_source(
                session,
                &companion.identity.root,
                &companion.identity.path,
            );
        }
        self.dismiss_view_expansion(serial);
        self.views.reparent(serial, session);
        self.tabs_changed();
    }

    pub(crate) fn follow_ready_preview(&mut self, source: u64) {
        let Some(tab) = self.views.file(source) else {
            return;
        };
        if *tab.host.phase() == Phase::Loading || tab.pending_route.is_some() {
            return;
        }
        let request = self
            .preview_return
            .filter(|request| request.editor == source);
        if request.is_some() {
            self.preview_return = None;
        }
        if *tab.host.phase() != Phase::Ready {
            return;
        }
        let Some(serial) = self.preview_companion(source) else {
            return;
        };
        let companion = self.views.companion_mut(serial).expect("companion exists");
        let Some(reopen) = companion.reopen.take() else {
            return;
        };
        companion.source = Source::Editor(source);
        if let Some(preview) = &mut companion.preview {
            preview.change_source();
        }
        if let Some(line) = reopen.line {
            self.navigate_companion(serial, line);
        }
        if let Some(request) = request
            && request.pane == self.panes.command()
            && request.preview == serial
            && self.command_resource() == Some(Resource::View(serial))
            && !self.covered()
            && self.palette.is_none()
            && !self.expansion.blocked()
        {
            let tab = self.views.file_mut(source).expect("ready editor");
            tab.preview_line = request.top;
            tab.host.editor_mut().scroll_to_line(request.top as usize);
            self.show_file(source);
        }
    }

    fn navigate_companion(&mut self, serial: u64, line: u32) {
        let revision = self.preview_revision(serial);
        let companion = self.views.companion_mut(serial).expect("companion exists");
        if let Some(preview) = &mut companion.preview {
            preview.navigate_line(line, revision);
        } else {
            companion.line = line;
        }
    }

    pub(crate) fn handoff_preview_line(&mut self, source: u64) {
        let revision = self
            .views
            .file(source)
            .map(|tab| FileRevision::of(source, tab.host.editor()));
        if let Some(top) = self
            .preview_companion(source)
            .and_then(|serial| self.views.preview(serial))
            .and_then(|preview| preview.handoff_line(revision))
            && let Some(tab) = self.views.file_mut(source)
        {
            tab.preview_line = top;
            if *tab.host.phase() == Phase::Ready {
                tab.host.editor_mut().scroll_to_line(top as usize);
            }
        }
    }

    pub(crate) fn switch_preview_tab(&mut self) {
        if let Some(Resource::View(serial)) = self.command_resource() {
            if self.views.companion(serial).is_some() {
                self.return_to_preview_editor(serial);
            } else if self.html_preview_source(serial).is_some() {
                self.close_view(serial);
            } else {
                self.open_preview_tab(serial);
            }
        }
    }

    fn return_to_preview_editor(&mut self, serial: u64) {
        if let Some(source) = self.preview_source(serial) {
            self.handoff_preview_line(source);
            self.show_file(source);
            return;
        }
        let Some(companion) = self.views.companion(serial) else {
            return;
        };
        if !matches!(companion.source, Source::Saved(Some(_)))
            && self.preview_disk(serial).is_none()
        {
            return;
        }
        let top = companion
            .preview
            .as_deref()
            .and_then(MdPreview::top_line)
            .unwrap_or(companion.line);
        let pane = self.panes.command();
        let source = self.read_preview_editor(
            pane,
            &companion.session.clone(),
            companion.identity.clone(),
            companion.shared_root.clone(),
            top.saturating_add(1),
        );
        self.views
            .companion_mut(serial)
            .expect("saved companion")
            .reopen = Some(Reopen {
            editor: source,
            line: None,
        });
        self.set_file_mode(source, FileMode::Edit);
        self.preview_return = Some(PreviewReturn {
            pane,
            preview: serial,
            editor: source,
            top,
        });
        self.follow_ready_preview(source);
        self.tabs_changed();
        self.again = true;
    }

    pub(crate) fn retire_companion(&mut self, serial: u64) {
        self.dismiss_view_expansion(serial);
        if let Some(tab) = self.views.companion_mut(serial) {
            let hub = self.wiring.hub();
            tab.disk.retire(hub);
            if let Some(preview) = tab.preview.take() {
                self.md_retirement.retire(hub, preview);
            }
        }
    }

    pub(crate) fn remove_preview_tab(&mut self, serial: u64) {
        self.retire_companion(serial);
        self.views.remove(serial);
        self.forget_view(serial, None);
        self.tabs_changed();
        self.again = true;
    }

    pub(crate) fn preview_tab_page(
        &mut self,
        ui: &mut Ui,
        serial: u64,
        clipboard: &mut crate::feed::copy::FeedClipboard,
    ) {
        if self.command_resource() == Some(Resource::View(serial)) && self.take_preview_key(ui) {
            self.return_to_preview_editor(serial);
        }
        let source = self.preview_source(serial);
        let reopen = self
            .views
            .companion(serial)
            .and_then(|tab| tab.reopen.as_ref());
        let editor = reopen
            .map(|reopen| reopen.editor)
            .or_else(|| source.filter(|_| self.preview_disk(serial).is_none()));
        self.preview_source_status(ui, editor);
        self.preview_disk_status(ui, serial);
        self.sync_companion_preview(serial);
        let focus = self.command_resource() == Some(Resource::View(serial))
            && std::mem::take(&mut self.focus_view);
        let Some(preview) = self.views.preview_mut(serial) else {
            if editor.is_none() {
                let caption = ui.theme().caption;
                ui.label(
                    Id::new("source-status"),
                    "No saved version is available.",
                    &caption,
                    true,
                );
            }
            return;
        };
        let mut out = page(
            ui,
            &self.styles,
            (&mut self.marks, &mut self.float_marks),
            preview,
            focus,
            source.is_some(),
        );
        if let Some((order, text)) = out.copy.take() {
            clipboard.offer(order, crate::feed::copy::FeedCopy::Text(text));
        }
        if out.edit
            && let Some(source) = source
        {
            self.handoff_preview_line(source);
            self.show_file(source);
        }
        self.file_preview_out(serial, &out);
    }

    fn preview_source_status(&mut self, ui: &mut Ui, editor: Option<u64>) {
        let Some(tab) = editor.and_then(|editor| self.views.file_mut(editor)) else {
            return;
        };
        if ui.presentation_visible() && std::mem::take(&mut tab.unstarted) {
            tab.host.start();
            tab.describe();
        }
        if *tab.host.phase() == Phase::Ready {
            return;
        }
        let caption = ui.theme().caption;
        ui.label(Id::new("source-status"), &tab.page, &caption, true);
        if matches!(tab.host.phase(), Phase::Failed(_))
            && button(
                ui,
                &self.styles,
                None,
                Id::new("retry-source"),
                Button::new(Kind::Secondary, "Retry"),
            )
        {
            tab.host.start();
            tab.describe();
            self.again = true;
        }
    }

    /// Toggle File Preview: the Markdown file on screen switches between
    /// the editor and its preview. Any other file stays as it is.
    pub fn toggle_file_preview(&mut self) {
        if let Some(serial) = self.views.shown_file().map(|tab| tab.serial) {
            self.toggle_file_mode(serial);
        }
    }

    pub(crate) fn toggle_file_mode(&mut self, serial: u64) {
        if let Some(tab) = self.views.file(serial) {
            let mode = match tab.next_mode.unwrap_or(tab.mode) {
                FileMode::Edit => FileMode::Preview,
                FileMode::Split | FileMode::Preview => FileMode::Edit,
            };
            self.set_file_mode(serial, mode);
        }
    }

    /// Queues a mode for the next declaration. A link can still name the
    /// first preview line before that declaration.
    pub(crate) fn set_file_mode(&mut self, serial: u64, mode: FileMode) {
        let Some(tab) = self.views.file_mut(serial) else {
            return;
        };
        if tab.next_mode.unwrap_or(tab.mode) == mode {
            return;
        }
        if !is_markdown(&tab.identity.path) {
            if mode == FileMode::Edit
                && crate::table_preview::Format::of(&tab.identity.path).is_some()
            {
                tab.next_mode = (mode != tab.mode).then_some(mode);
                self.again = true;
            }
            return;
        }
        if !tab.mode.shows_preview() && mode.shows_preview() && *tab.host.phase() == Phase::Ready {
            let first = tab.host.editor().visible_lines().start;
            tab.preview_line = u32::try_from(first).unwrap_or(u32::MAX);
        } else if !mode.shows_preview()
            && let Some(top) = tab.preview.as_deref().and_then(MdPreview::top_line)
        {
            tab.preview_line = top;
            // hand off before an explicit file open overrides the editor location.
            if tab.mode == FileMode::Preview && *tab.host.phase() == Phase::Ready {
                tab.host.editor_mut().scroll_to_line(top as usize);
            }
        }
        tab.next_mode = (mode != tab.mode).then_some(mode);
        self.again = true;
    }

    pub(crate) fn apply_file_mode(&mut self, serial: u64) {
        let Some(tab) = self.views.file_mut(serial) else {
            return;
        };
        let Some(mode) = tab.next_mode.take() else {
            return;
        };
        tab.mode = mode;
        tab.focus = true;
        if let Some(preview) = tab.preview.take_if(|_| !mode.shows_preview()) {
            self.md_retirement.retire(self.wiring.hub(), preview);
        }
    }

    /// Detaches the full retained view before its file tab goes away.
    pub(crate) fn retire_file_preview(&mut self, serial: u64) {
        self.reconcile_expansion();
        if let Some(tab) = self.views.file_mut(serial) {
            tab.mode = FileMode::Edit;
            tab.next_mode = None;
            if let Some(preview) = tab.preview.take() {
                self.md_retirement.retire(self.wiring.hub(), preview);
            }
        }
    }

    /// Window shutdown and bulk replacement cannot leave a retained
    /// preview to be destroyed with the file's editor on the UI thread.
    pub(crate) fn retire_file_previews(&mut self) {
        for view in &mut self.views.list {
            let preview = match &mut view.body {
                Body::File(tab) => {
                    tab.mode = FileMode::Edit;
                    tab.next_mode = None;
                    tab.preview.take()
                }
                Body::Preview(tab) => {
                    tab.disk.retire(self.wiring.hub());
                    tab.preview.take()
                }
                _ => None,
            };
            if let Some(preview) = preview {
                self.md_retirement.retire(self.wiring.hub(), preview);
            }
        }
    }

    /// Makes the preview before declaration. Its post-layout paint asks
    /// for rows only once the actual preview area is known.
    pub(crate) fn sync_file_preview(&mut self, serial: u64) {
        let Some(tab) = self.views.file_mut(serial) else {
            return;
        };
        if !tab.mode.shows_preview() || *tab.host.phase() != Phase::Ready {
            return;
        }
        if tab.preview.is_none() {
            let key =
                ev_live::SessionKey::new(&tab.session().machine, &format!("preview-{serial}"));
            #[allow(unused_mut)] // a probe build hands it the window's gate
            let mut preview = MdPreview::new(
                &self.cx,
                &self.styles,
                &self.pictures,
                key,
                tab.preview_line,
            );
            #[cfg(feature = "probe")]
            {
                preview.gate = self.md_gate.clone();
            }
            preview.set_image_source(tab.session(), &tab.identity.root, &tab.identity.path);
            tab.preview = Some(Box::new(preview));
        }
    }

    fn sync_companion_preview(&mut self, serial: u64) {
        if self.views.preview(serial).is_some() || self.preview_revision(serial).is_none() {
            return;
        }
        let Some(tab) = self.views.companion_mut(serial) else {
            return;
        };
        let key = ev_live::SessionKey::new(&tab.session.machine, &format!("preview-{serial}"));
        let mut preview = MdPreview::new(&self.cx, &self.styles, &self.pictures, key, tab.line);
        #[cfg(feature = "probe")]
        {
            preview.gate = self.md_gate.clone();
        }
        preview.set_image_source(&tab.session, &tab.identity.root, &tab.identity.path);
        tab.preview = Some(Box::new(preview));
    }

    /// Takes the key of Toggle File Preview from this frame's events, as
    /// bound now, before the editor reads them: a focused editor would
    /// take Cmd-Shift-V for a paste and the window would never see it.
    /// Returns whether it was pressed.
    pub(crate) fn take_preview_key(&self, ui: &Ui) -> bool {
        let mut pressed = false;
        for e in ui.events() {
            let ev_host::Event::Key(key) = &e.event else {
                continue;
            };
            if e.consumed() {
                continue;
            }
            let focus = crate::shortcuts::Focus::default();
            if self.keys.action(key, focus) == Some(crate::keys::Action::ToggleFilePreview) {
                e.consume();
                pressed = true;
            }
        }
        pressed
    }

    /// Carries out what the reader did in a preview's page.
    pub(crate) fn file_preview_out(&mut self, serial: u64, out: &PageOut) {
        if out.edit {
            self.set_file_mode(serial, FileMode::Edit);
        }
        // only the links a preview leaves live reach here: a heading of
        // the document, or a web or mail destination for the system
        if let Some(link) = &out.link {
            if link.starts_with('#') {
                if let Some(preview) = self.views.preview_mut(serial) {
                    preview.go_to_anchor(link);
                }
            } else if ev_live::row::document::responds(link) {
                (self.opener)(link);
            }
            self.again = true;
        }
        if let Some(index) = out.fit
            && let Some(preview) = self.views.preview_mut(serial)
        {
            preview.fit_diagram(index, self.md_retirement.tiles(self.wiring.hub()));
            self.again = true;
        }
    }

    /// Takes the document a preview asked for.
    pub(crate) fn md_preview_answer(
        &mut self,
        serial: u64,
        answer: crate::md_preview::Answer,
        ui: &mut Ui,
    ) {
        if let Some(preview) = self.views.preview_mut(serial) {
            preview.answer(answer, self.wiring.hub(), &self.md_retirement);
            ui.request_frame();
        } else {
            answer.retire(self.wiring.hub(), &self.md_retirement);
        }
        self.md_previews_consumed += 1;
    }

    /// The gate the derivations of this window's previews wait on: a
    /// test closes it to order an edit before an answer.
    #[cfg(feature = "probe")]
    pub fn md_gate(&self) -> &crate::md_preview::Gate {
        &self.md_gate
    }

    /// How many answers of previews the window took: a barrier for a test
    /// that asserts what an answer did not change.
    pub fn md_previews_consumed(&self) -> u64 {
        self.md_previews_consumed
    }

    /// Holds whole-preview destruction on the worker, for lifetime tests.
    #[cfg(feature = "probe")]
    pub fn hold_preview_retirement(&self, on: bool) {
        self.md_retirement.hold(on);
    }

    /// Which thread released whole previews, after all fields dropped.
    #[cfg(feature = "probe")]
    pub fn preview_retirement_stats(&self) -> crate::md_preview::CloseStats {
        self.md_retirement.stats()
    }

    /// Cmd-F with a preview on screen: its rows' search, in the feed's
    /// bar. Returns whether a preview took it.
    pub(crate) fn start_preview_search(&mut self) -> bool {
        if self.covered() || self.expansion.blocked() {
            return false;
        }
        let waker = self.cx.waker.clone();
        let Some(preview) = self.shown_preview_mut() else {
            return false;
        };
        preview.start_search(&waker);
        self.again = true;
        true
    }

    /// Whether a visible preview has a saved-file update or a finished scan.
    pub(crate) fn preview_ready(&self) -> bool {
        self.views.iter().any(|view| {
            self.resource_visible(Resource::View(view.serial))
                && (matches!(&view.body, Body::Preview(tab) if tab.disk.pending())
                    || self
                        .views
                        .preview(view.serial)
                        .is_some_and(MdPreview::search_ready))
        })
    }

    /// The previews' rows whose pictures the store reported prepare
    /// again; returns whether any did.
    pub(crate) fn previews_pictures_changed(
        &mut self,
        changed: &[(ev_live::SessionKey, u64)],
    ) -> bool {
        let mut any = false;
        for preview in self.views.previews_mut() {
            any |= preview.pictures_changed(changed);
        }
        any
    }

    /// The previews' diagrams draw again in the theme now shown.
    pub(crate) fn previews_theme_changed(&mut self) {
        for preview in self.views.previews_mut() {
            preview.theme_changed();
        }
    }

    /// The file tab on screen, to change: a test types into its editor.
    pub fn shown_file_tab_mut(&mut self) -> Option<&mut crate::file_tabs::FileTab> {
        self.views.shown_file_mut()
    }

    /// The preview of the file on screen, when it shows one.
    pub fn shown_preview(&self) -> Option<&MdPreview> {
        let serial = self.views.shown?;
        self.views.preview(serial)
    }

    /// The preview of the file on screen, to change: a test or a pose.
    pub fn shown_preview_mut(&mut self) -> Option<&mut MdPreview> {
        let serial = self.views.shown?;
        self.views.preview_mut(serial)
    }
}

impl Desk {
    /// Poses a Markdown file tab for a screenshot: each pose opens its
    /// file afresh (the tabs of the pose before are gone).
    #[cfg(target_os = "macos")]
    pub fn pose_preview(&mut self, pose: crate::auto::PreviewPose) {
        use crate::auto::PreviewPose;
        let (path, text) = match pose {
            PreviewPose::Readme | PreviewPose::Editor => {
                ("README.md", crate::auto::PREVIEW_README.to_owned())
            }
            PreviewPose::Plan => ("docs/plan.md", crate::auto::PREVIEW_PLAN.to_owned()),
            PreviewPose::Code => ("example.md", crate::auto::PREVIEW_CODE.to_owned()),
            PreviewPose::Refused => ("README.md", "- item\n".repeat(1281)),
            PreviewPose::SourceFallback => (
                "README.md",
                format!(
                    "# Bounded diagram\n\n```mermaid\nflowchart LR\nA-->B\n%% {}\n```\n\nThe document continues after the diagram.\n",
                    ";".repeat(770)
                ),
            ),
        };
        self.stage_file(path, &text, crate::file_tabs::Staged::Normal);
        if pose != PreviewPose::Editor {
            self.toggle_file_preview();
        }
        self.again = true;
    }

    /// Whether the pose shows what it asks for, its rows drawn: a
    /// screenshot waits for it.
    #[cfg(target_os = "macos")]
    pub fn preview_posed(&mut self, pose: crate::auto::PreviewPose) -> bool {
        if pose == crate::auto::PreviewPose::Editor {
            return self.views.shown_file().is_some();
        }
        self.shown_preview().is_some_and(|p| {
            p.shown().is_some() && !p.asking() && (p.failed().is_some() || p.drawn())
        })
    }
}
