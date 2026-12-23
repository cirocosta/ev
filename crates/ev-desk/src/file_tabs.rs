//! File tabs: a workspace file open in an `ev-edit` editor, beside the
//! session tabs.
//!
//! A file tab is not a session tab: it has no follow, no feed and no
//! composer, so a frame that shows a session pays nothing for it. The
//! session tabs stay in [`Tabs`](crate::tabs::Tabs); a file is a
//! [`View`] of its session, and at most one view is on screen:
//! [`Views::shown`].
//!
//! One tab per file: the identity is the machine, the workspace (the
//! session's directory, so two sessions of one workspace share a tab) and
//! the path with its `.` segments removed (an absolute path stays
//! absolute: it is another file than the same words under the workspace,
//! and it is keyed without the workspace, being one file from all of them).
//! A `..` is not collapsed: the server follows links before it applies one.
//! The server does not report the path it resolves a link to, so two names
//! of one file through a link are
//! two tabs: the version check still refuses the second save over the
//! first.
//!
//! The data flows as the rules say: the host's adapter asks the hub, the
//! answer comes back as [`Mail::Document`] with the tab's serial and the
//! request's ticket, and [`Host::answer`] drops what is out of date.

use std::sync::Arc;

use ev_draw::color::Paint;
use ev_edit::editor::EditEnv;
use ev_live::SessionKey;
use ev_ui::{Align, Geometry, Id, Sizing, Style, Ui};

use crate::app::Desk;
use crate::document::{Answered, Host, LoadFailure, Loaded, Phase, Poster, Step};
use crate::file_doc::FileAdapter;
use crate::json_preview::{self, Format as JsonFormat};
use crate::md_preview::adopt::{FileRevision, PreviewBasis, PreviewText};
use crate::md_preview_disk::DiskPreview;
use crate::md_preview_ops::{PreviewOpen, Source};
use crate::panes::Resource;
use crate::record::workbench::{FileReference, OpenFile};
use crate::table_preview::{self, Format as TableFormat};
use crate::theme::role;
use crate::views::{Body, View, Views};
use crate::wiring::Mail;

/// Which file a tab shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub machine: Arc<str>,
    pub root: Arc<str>,
    pub path: String,
}

impl Identity {
    pub(crate) fn matches_absolute_path(&self, target: &str) -> bool {
        if self.path.starts_with('/') {
            return self.path == target;
        }
        if !self.root.starts_with('/') {
            return false;
        }
        target.strip_prefix(self.root.as_ref()).and_then(|rest| {
            if self.root.ends_with('/') {
                Some(rest)
            } else {
                rest.strip_prefix('/')
            }
        }) == Some(self.path.as_str())
    }

    pub(crate) fn matches_route(
        &self,
        other: &Self,
        (session, shared): (&SessionKey, &Option<Arc<str>>),
        (other_session, other_shared): (&SessionKey, &Option<Arc<str>>),
    ) -> bool {
        self == other && (session == other_session || (shared.is_some() && shared == other_shared))
    }

    /// The owning machine's spelling, without consulting the viewer filesystem.
    pub(crate) fn absolute_path(&self) -> Option<String> {
        if self.path.starts_with('/') {
            Some(self.path.clone())
        } else if self.root.starts_with('/') {
            let separator = if self.root.ends_with('/') { "" } else { "/" };
            Some(format!("{}{separator}{}", self.root, self.path))
        } else {
            None
        }
    }
}

impl From<&FileTab> for FileReference {
    fn from(tab: &FileTab) -> Self {
        let identity = &tab.identity;
        Self {
            machine: identity.machine.to_string(),
            root: identity.root.to_string(),
            path: identity.path.clone(),
            session: Some(crate::persist::record_key(tab.session())),
            extra: std::collections::BTreeMap::new(),
        }
    }
}

/// Which surfaces a file tab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileMode {
    Edit,
    Split,
    Preview,
}

impl FileMode {
    pub(crate) fn shows_editor(self) -> bool {
        self != Self::Preview
    }

    pub(crate) fn shows_preview(self) -> bool {
        self != Self::Edit
    }
}

// Leave enough room for the editor and the preview's reading gutter.
const SIDE_BY_SIDE: f32 = 840.0;

/// A requested route that cannot replace the admitted one yet.
pub(crate) struct PendingRoute {
    session: SessionKey,
    pub(crate) preview: Option<PreviewOpen>,
}

/// One open file.
pub struct FileTab {
    /// Names the tab for good, as a session tab's serial does.
    pub serial: u64,
    pub identity: Identity,
    pub host: Host<FileAdapter>,
    pub(crate) pending_route: Option<PendingRoute>,
    /// The file's name, for the strip.
    pub label: String,
    /// What the page says while the editor is not on screen.
    pub(crate) page: String,
    /// The editor takes the keyboard when the tab is next declared.
    pub(crate) focus: bool,
    /// The line the file opens on or was last seen on, from 1 (0: none).
    line: u32,
    /// Restored from the records and not shown since: nothing was asked of
    /// the server yet. The first time it is shown it reads the file.
    pub(crate) unstarted: bool,
    /// The surfaces declared by the file tab.
    pub mode: FileMode,
    /// A change takes effect at declaration so paint sees the same mode.
    pub(crate) next_mode: Option<FileMode>,
    /// The preview body in the presented layout, including its Find float.
    preview_root: Option<Id>,
    /// Made the first frame the preview shows and retained across modes
    /// that still show it.
    pub preview: Option<Box<crate::md_preview::MdPreview>>,
    json: Option<Box<json_preview::View>>,
    json_epoch: u64,
    toggle_json: bool,
    table_preview: Option<Box<table_preview::View>>,
    table_epoch: u64,
    /// The line of the file (from 0) the next preview shows at its top.
    pub(crate) preview_line: u32,
}

impl FileTab {
    fn json_revision(&self) -> json_preview::Revision {
        let editor = self.host.editor();
        json_preview::Revision(
            self.serial,
            self.json_epoch,
            editor.files.generation,
            editor.document().buffer().revision(),
        )
    }

    fn table_ticket(&self) -> table_preview::Ticket {
        table_preview::Ticket {
            revision: FileRevision::of(self.serial, self.host.editor()),
            epoch: self.table_epoch,
        }
    }

    /// The admitted route, independent of the view's visual owner.
    pub fn session(&self) -> &SessionKey {
        self.host.adapter().session()
    }

    /// Whether unsaved edits are in the editor.
    pub fn dirty(&self) -> bool {
        self.host.dirty()
    }

    pub(crate) fn describe(&mut self) {
        let path = &self.identity.path;
        self.page = match self.host.phase() {
            Phase::Loading => format!("Loading {path}..."),
            Phase::Unsupported(why) | Phase::Refused(why) => {
                format!("Could not open {path}: {why}")
            }
            Phase::Failed(why) => format!("Could not open {path}: {why}."),
            Phase::Ready => String::new(),
        };
    }
}

impl Views {
    /// Whether a save is out: its outcome is not known yet.
    pub fn any_file_saving(&self) -> bool {
        self.file_iter().any(|tab| tab.host.saving())
    }

    /// The first file that quitting would lose: it has unsaved edits, or
    /// a save is out whose outcome is not known.
    pub fn first_blocking_file(&self) -> Option<u64> {
        self.file_iter()
            .find(|tab| tab.dirty() || tab.host.saving())
            .map(|tab| tab.serial)
    }
}

/// Which file `path` is on `machine`, for a session whose workspace is
/// `cwd`. An absolute path is the same file from every workspace (the
/// server joins it to the workspace and an absolute path wins), so it is
/// keyed by the machine and the path alone.
///
/// A `..` is left in the path: the server resolves it on the file system
/// after following links, so `a/../b` is `b` only when `a` is no link,
/// which the viewer cannot know. Two spellings of one file stay two tabs;
/// the version check still refuses the second save over the first.
fn identity_of(machine: &Arc<str>, cwd: &Arc<str>, path: String) -> Identity {
    let root = if path.starts_with('/') {
        Arc::from("")
    } else {
        Arc::clone(cwd)
    };
    Identity {
        machine: Arc::clone(machine),
        root,
        path,
    }
}

/// The path without the segments that name nothing. A path that starts
/// at the root keeps its `/`: the server reads `/tmp/x` as that file, not
/// as `tmp/x` of the workspace, so the two are two files and two tabs.
pub fn normalized(path: &str) -> String {
    let rest = path
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/");
    if path.starts_with('/') && !rest.is_empty() {
        format!("/{rest}")
    } else {
        rest
    }
}

pub(crate) fn is_raster_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ["png", "jpg", "jpeg", "gif", "webp"]
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

pub(crate) fn raster_path(root: &str, path: &str) -> Option<Arc<str>> {
    if !root.starts_with('/') || !is_raster_path(path) {
        return None;
    }
    let path = if path.starts_with('/') {
        let root = root.trim_end_matches('/');
        path.strip_prefix(root)?.strip_prefix('/')?
    } else {
        path
    };
    (path.len() <= 4096
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && !part.eq_ignore_ascii_case(".git")
                && part.len() <= 255
                && !part.contains(['\\', ':'])
                && !part.chars().any(char::is_control)
        }))
    .then(|| Arc::from(path))
}

enum InitialLoad {
    Read,
    Transcript(String),
    OnShow,
    Staged(Result<Loaded, LoadFailure>),
}

impl Desk {
    pub(crate) fn open_transcript_file(
        &mut self,
        origin: crate::panes::PaneId,
        session: &SessionKey,
        text: String,
    ) {
        let identity = identity_of(
            &session.machine,
            &Arc::from(""),
            format!("{}.jsonl", session.id),
        );
        // a fresh snapshot must not inherit an editable tab's draft or route
        let serial = self.make_file_tab(
            origin,
            session,
            identity,
            0,
            None,
            InitialLoad::Transcript(text),
        );
        // the snapshot is already staged. leave Home open in other panes.
        self.select_resource(Resource::View(serial));
        self.tabs_changed();
        self.again = true;
    }

    /// Opens `path` of the workspace of `session` in a file tab, or shows
    /// the tab it is already in.
    #[cfg(all(target_os = "macos", feature = "perf"))]
    pub(crate) fn open_workspace_file(&mut self, session: &SessionKey, path: &str, line: u32) {
        let cwd = self.session_root(session);
        self.open_workspace_file_in(session, &cwd, path, line);
    }

    /// Opens `path` under `cwd`, the root of the Files view that lists it
    /// (the session's folder, unless the view's root was changed).
    pub(crate) fn open_workspace_file_in(
        &mut self,
        session: &SessionKey,
        cwd: &Arc<str>,
        path: &str,
        line: u32,
    ) {
        self.open_workspace_file_as(session, cwd, path, line, false);
    }

    /// Opens `path` under `cwd` as [`Desk::open_workspace_file_in`] does,
    /// as a preview when `preview` and the file is Markdown (a link was
    /// followed), in the editor otherwise: the way it opens decides.
    pub(crate) fn open_workspace_file_as(
        &mut self,
        session: &SessionKey,
        cwd: &Arc<str>,
        path: &str,
        line: u32,
        preview: bool,
    ) {
        self.open_workspace_file_as_in(self.panes.command(), session, cwd, path, line, preview);
    }

    pub(crate) fn open_workspace_file_as_in(
        &mut self,
        origin: crate::panes::PaneId,
        session: &SessionKey,
        cwd: &Arc<str>,
        path: &str,
        line: u32,
        preview: bool,
    ) {
        if self.panes.pane(origin).is_none() {
            return;
        }
        let path = normalized(path);
        if path.is_empty() {
            return;
        }
        if is_raster_path(&path) {
            let root = self.session_root(session);
            if &root != cwd {
                self.notify("Pictures must be inside the session workspace".into());
                return;
            }
            let route = self.hub().document_image_route(&session.machine);
            if self
                .tabs
                .find(session)
                .and_then(|at| self.tabs.get(at))
                .and_then(|tab| tab.data.facts().image_origin())
                .is_some_and(|origin| !origin.is_current())
            {
                self.notify("The machine connection changed".into());
                return;
            }
            self.open_workspace_picture(session, &root, &path, route);
            return;
        }
        let identity = identity_of(&session.machine, cwd, path);
        let shared_root = self.shared_file_root(session, cwd);
        let serial = self.open_file_route(origin, session, identity, line, shared_root, preview);
        if self
            .views
            .file(serial)
            .is_some_and(|tab| tab.next_mode.unwrap_or(tab.mode) != FileMode::Split)
        {
            self.set_file_mode(serial, FileMode::Edit);
        }
        if !preview
            && self.preview_companion(serial).is_some()
            && !self.resource_visible(Resource::View(serial))
        {
            self.handoff_preview_line(serial, line > 0);
        }
        if line > 0
            && let Some(tab) = self.views.file_mut(serial)
        {
            tab.line = line;
            tab.preview_line = line - 1;
            if let Some(preview) = tab.preview.as_mut() {
                preview.show_line(line - 1);
            }
            if *tab.host.phase() == Phase::Ready {
                tab.host
                    .editor_mut()
                    .document_mut()
                    .goto_line(line as usize);
            } else {
                // still loading: the newer request names where it opens
                tab.host.set_line(line as usize);
            }
        }
        self.show_file_editor(serial);
        if preview {
            self.open_preview_tab_at(serial, line.checked_sub(1));
        }
    }

    pub(crate) fn open_workspace_picture(
        &mut self,
        session: &SessionKey,
        root: &Arc<str>,
        path: &str,
        route: Option<ev_live::DirectoryRoute>,
    ) {
        let Some(path) = raster_path(root, path) else {
            self.notify("Pictures must be inside the session workspace".into());
            return;
        };
        self.open_workspace_raster(
            ev_live::DocumentImageRequest {
                session: session.clone(),
                root: Arc::clone(root),
                document: Arc::clone(&path),
                path,
            },
            route,
        );
    }

    /// Finds or creates the editor and requests its route, without selecting it.
    fn open_file_route(
        &mut self,
        origin: crate::panes::PaneId,
        session: &SessionKey,
        identity: Identity,
        line: u32,
        shared_root: Option<Arc<str>>,
        preview: bool,
    ) -> u64 {
        let found = self
            .views
            .file_iter()
            .find(|t| {
                !t.host.adapter().is_transcript()
                    && t.identity.matches_route(
                        &identity,
                        (t.session(), &t.host.adapter().shared_root),
                        (session, &shared_root),
                    )
            })
            .map(|tab| tab.serial);
        match found {
            // opened again from here: the tab is placed after this
            // conversation, which is open, rather than the one that first
            // opened it, which may close
            Some(serial) => {
                self.views.reparent(serial, session);
                let tab = self.views.file_mut(serial).expect("found file");
                let previous = tab.pending_route.take();
                tab.pending_route = if tab.session() == session {
                    None
                } else {
                    Some(PendingRoute {
                        session: session.clone(),
                        preview: previous
                            .filter(|route| preview && &route.session == session)
                            .and_then(|route| route.preview),
                    })
                };
                tab.host
                    .editor_mut()
                    .files
                    .save_route_blocked(tab.pending_route.is_some());
                if tab.pending_route.is_none() {
                    self.refresh_file_shared_root(serial, session, shared_root);
                }
                self.admit_file_route(serial);
                serial
            }
            None => self.make_file_tab(
                origin,
                session,
                identity,
                line,
                shared_root,
                InitialLoad::Read,
            ),
        }
    }

    /// Opens on the preview's admitted route without selecting the editor.
    pub(crate) fn read_preview_editor(
        &mut self,
        origin: crate::panes::PaneId,
        session: &SessionKey,
        identity: Identity,
        shared_root: Option<Arc<str>>,
        line: u32,
    ) -> u64 {
        let serial = self.open_file_route(origin, session, identity, line, shared_root, false);
        let tab = self.views.file_mut(serial).expect("preview editor");
        tab.focus = false;
        if tab.pending_route.is_none() && *tab.host.phase() != Phase::Ready {
            tab.host.set_line(line as usize);
            if std::mem::take(&mut tab.unstarted) {
                tab.host.start();
                tab.describe();
            }
        }
        serial
    }

    fn admit_file_route(&mut self, serial: u64) {
        let Some(tab) = self.views.file_mut(serial) else {
            return;
        };
        if tab.pending_route.is_none() || !tab.host.change_route() {
            return;
        }
        let route = tab.pending_route.take().expect("pending route");
        self.detach_companion(serial, Some(&route.session));
        self.claim_resource(Resource::View(serial));
        let tab = self.views.file_mut(serial).expect("admitted file");
        tab.host.adapter_mut().rebind(&route.session);
        tab.json_epoch += 1;
        tab.table_epoch += 1;
        if let Some(preview) = tab.preview.take() {
            self.md_retirement.retire(self.wiring.hub(), preview);
        }
        if !tab.unstarted && *tab.host.phase() != Phase::Ready {
            tab.host.start();
            tab.describe();
        }
        self.tabs_dirty = true;
        if let Some(request) = route.preview {
            self.resume_preview_open(serial, request);
        }
    }

    fn shared_file_root(&self, session: &SessionKey, cwd: &Arc<str>) -> Option<Arc<str>> {
        // With identical native cwd and path inputs the same server resolves
        // the same target. Do not infer equivalence from display roots,
        // aliases, or managed and pod workspaces.
        self.tabs
            .find(session)
            .and_then(|at| self.tabs.get(at))
            .map(|tab| &tab.data.facts().facts)
            .filter(|facts| facts.native_file_root && facts.cwd == *cwd)
            .map(|facts| Arc::clone(&facts.cwd))
    }

    fn make_file_tab(
        &mut self,
        origin: crate::panes::PaneId,
        session: &SessionKey,
        identity: Identity,
        line: u32,
        shared_root: Option<Arc<str>>,
        initial: InitialLoad,
    ) -> u64 {
        let serial = self.views.next_serial();
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let post: Poster = Arc::new(move |ticket, answer| {
            inbox.push(Mail::Document(serial, ticket, answer), &waker);
        });
        let mut adapter = FileAdapter::new(
            self.wiring.hub().file_requests(),
            session.clone(),
            &identity.path,
            shared_root,
        );
        adapter.transcript = matches!(initial, InitialLoad::Transcript(_));
        adapter.local = self.local.is_some() && !adapter.is_transcript();
        let transcript = adapter.is_transcript();
        let mut host = Host::new(adapter, Id::new("editor"), EditEnv::from(&self.cx), post);
        if transcript {
            host.editor_mut().set_read_only(true);
        }
        host.set_line((line as usize).max(1));
        let unstarted = matches!(initial, InitialLoad::OnShow);
        match initial {
            InitialLoad::Read => host.start(),
            InitialLoad::Transcript(text) => host.stage_load(Ok(Loaded {
                text,
                version: None,
                head: None,
            })),
            InitialLoad::OnShow => {}
            InitialLoad::Staged(result) => host.stage_load(result),
        }
        let label = identity
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&identity.path)
            .to_owned();
        let mut tab = FileTab {
            serial,
            identity,
            host,
            pending_route: None,
            label,
            page: String::new(),
            focus: !transcript,
            line,
            unstarted,
            mode: FileMode::Edit,
            next_mode: None,
            preview_root: None,
            preview: None,
            // a transcript is opened to be read: its records come first
            json: transcript.then(Box::default),
            json_epoch: 0,
            toggle_json: false,
            table_preview: None,
            table_epoch: 0,
            preview_line: line.saturating_sub(1),
        };
        tab.describe();
        self.views.list.push(View {
            serial,
            owner: session.clone(),
            body: Body::File(Box::new(tab)),
        });
        self.register_view_in(origin, serial);
        serial
    }

    /// Opens the file tabs the records remember, in order, without asking
    /// the server for any: a tab reads its file when it is first shown.
    /// The one that was on screen is shown again.
    pub(crate) fn restore_file_tabs(&mut self, files: &[OpenFile]) {
        let mut shown = None;
        for record in files {
            let identity = Identity {
                machine: Arc::from(record.session.0.as_str()),
                root: Arc::from(if record.path.starts_with('/') {
                    ""
                } else {
                    record.root.as_str()
                }),
                path: normalized(&record.path),
            };
            let session = SessionKey::new(&record.session.0, &record.session.1);
            if identity.path.is_empty()
                || self
                    .views
                    .file_iter()
                    .any(|t| t.session() == &session && t.identity == identity)
            {
                continue;
            }
            let serial = self.make_file_tab(
                self.panes.command(),
                &session,
                identity,
                record.line,
                None,
                InitialLoad::OnShow,
            );
            if record.shown {
                shown = Some(serial);
            }
        }
        if let Some(serial) = shown {
            self.show_file(serial);
        }
    }

    /// The file tabs as the records keep them: no text, only which file,
    /// from which session, where the cursor is and whether it is shown.
    pub(crate) fn open_files(&self) -> Vec<OpenFile> {
        self.views
            .file_iter()
            .filter(|tab| !tab.host.adapter().is_transcript())
            .map(|tab| OpenFile {
                session: crate::persist::record_key(tab.session()),
                root: tab.identity.root.to_string(),
                path: tab.identity.path.clone(),
                line: match tab.host.phase() {
                    Phase::Ready => {
                        u32::try_from(tab.host.editor().document().line() + 1).unwrap_or(0)
                    }
                    _ => tab.line,
                },
                shown: self.views.shown == Some(tab.serial),
                extra: std::collections::BTreeMap::new(),
            })
            .collect()
    }

    /// A source location or an editor prompt must be visible. Apply the
    /// switch at declaration and cancel a pending switch away from Edit.
    pub(crate) fn show_file_editor(&mut self, serial: u64) {
        if let Some(tab) = self.views.file_mut(serial) {
            tab.toggle_json = tab.json.is_some();
            if TableFormat::of(&tab.identity.path).is_some() {
                self.set_file_mode(serial, FileMode::Edit);
            }
        }
        self.show_file(serial);
    }

    /// Puts the file's tab on screen.
    pub fn show_file(&mut self, serial: u64) {
        if self.views.file(serial).is_none() {
            return;
        }
        self.drop_blank_start();
        self.select_resource(crate::panes::Resource::View(serial));
        self.tabs_changed();
        if let Some(tab) = self.views.file_mut(serial) {
            tab.focus = true;
            if !self.restoring && std::mem::take(&mut tab.unstarted) {
                tab.host.start();
                tab.describe();
            }
        }
        self.again = true;
    }

    /// An adapter's answer reached the UI thread.
    pub(crate) fn document_answer(
        &mut self,
        ui: &Ui,
        serial: u64,
        ticket: u64,
        answer: crate::document::Answer,
    ) -> bool {
        self.documents_consumed += 1;
        let Some(tab) = self.views.file_mut(serial) else {
            return false;
        };
        let Err(answer) = tab.host.stage_reload(ui, ticket, answer) else {
            self.again = true;
            return true;
        };
        let first_local_load = self.local.is_some() && *tab.host.phase() != Phase::Ready;
        let answered = tab.host.answer(ticket, answer);
        if answered == Answered::Stale {
            return false;
        }
        if first_local_load && *tab.host.phase() == Phase::Ready {
            tab.host.editor_mut().start_insert();
        }
        // what the answer queued (the save a claim retries, a reload) goes
        // out now: a hidden tab is not shown, so nothing else would send it
        let queued = tab.host.pump();
        tab.describe();
        if answered == Answered::Applied(Step::Close) {
            self.views.file_closing.push((serial, true));
        } else if queued == Step::Close {
            self.views.file_closing.push((serial, false));
        } else {
            self.admit_file_route(serial);
            self.follow_ready_preview(serial);
        }
        self.again = true;
        false
    }

    /// Settles a reload even when declaration skipped its editor.
    pub(crate) fn settle_file_reload(&mut self, ui: &mut Ui, serial: u64) {
        if let Some(tab) = self.views.file_mut(serial) {
            let step = tab.host.settle_hidden_reload(ui);
            tab.describe();
            if step == Step::Close {
                self.views.file_closing.push((serial, false));
            } else {
                self.admit_file_route(serial);
                self.follow_ready_preview(serial);
            }
        }
    }

    /// Asks the file's editor to close its tab: it closes at once when
    /// nothing is unsaved and asks otherwise, on the tab itself.
    pub fn close_file(&mut self, serial: u64) {
        let Some(tab) = self.views.file_mut(serial) else {
            return;
        };
        if *tab.host.phase() != Phase::Ready {
            // nothing of the reader's is in it
            self.views.file_closing.push((serial, false));
            self.again = true;
            return;
        }
        tab.host.editor_mut().request_close();
        if tab.host.pump() == Step::Close {
            self.views.file_closing.push((serial, false));
        } else {
            // the question is on the tab: show it, with its conversation
            // and the keyboard, as showing the file does
            self.show_file_editor(serial);
        }
        self.again = true;
    }

    /// Follows the claims of control that file tabs sent: each ends as
    /// the hub's outcome of its request says, and the tab hears of it as
    /// an answer to its claim. Unknown is neither success nor failure:
    /// the draft stays and the tab says the answer was lost.
    pub(crate) fn settle_file_claims(&mut self) {
        let hub = self.wiring.hub();
        let requests = Arc::clone(&self.requests);
        for tab in self.views.file_iter_mut() {
            tab.host.adapter_mut().settle_claims(hub, &requests);
        }
    }

    /// Removes the tabs that closed this frame.
    pub(crate) fn apply_file_closes(&mut self) {
        for (serial, saved) in std::mem::take(&mut self.views.file_closing) {
            if saved
                && let Some(tab) = self.views.file_mut(serial)
                && tab.dirty()
            {
                // typed after the save was answered: not part of it
                tab.host.editor_mut().files.notice =
                    "Saved, but newer edits remain unsaved. Save again before closing.".into();
                continue;
            }
            let owner = self.views.get(serial).map(|view| view.owner.clone());
            self.detach_companion(serial, None);
            if saved
                && let Some(route) = self
                    .views
                    .file_mut(serial)
                    .and_then(|tab| tab.pending_route.take())
                && let Some(request) = route.preview
            {
                self.resume_preview_after_close(serial, &route.session, request);
            }
            self.retire_file_preview(serial);
            self.views.list.retain(|view| view.serial != serial);
            self.again = true;
            self.forget_view(serial, owner.as_ref());
            // Remove the source first so closing a focused snapshot cannot
            // select it again. A late reply still drains its worker slot.
            if let Some(preview) = self.html_preview_for(serial) {
                self.close_view(preview);
            }
            self.tabs_changed();
        }
    }

    pub(crate) fn toggle_json_preview(&mut self, serial: u64) -> bool {
        let Some(tab) = self.views.file_mut(serial) else {
            return false;
        };
        if JsonFormat::of(&tab.identity.path).is_none() {
            return false;
        }
        if *tab.host.phase() == Phase::Ready && tab.host.editor().files.discard.is_none() {
            tab.toggle_json = true;
            self.again = true;
        }
        true
    }

    pub(crate) fn toggle_table_preview(&mut self, serial: u64) -> bool {
        let Some(tab) = self.views.file_mut(serial) else {
            return false;
        };
        if TableFormat::of(&tab.identity.path).is_none() {
            return false;
        }
        if *tab.host.phase() == Phase::Ready && tab.host.editor().files.discard.is_none() {
            let mode = match tab.next_mode.unwrap_or(tab.mode) {
                FileMode::Preview => FileMode::Edit,
                _ => FileMode::Preview,
            };
            tab.next_mode = (mode != tab.mode).then_some(mode);
            self.again = true;
        }
        true
    }

    fn take_json_preview(&mut self) {
        if let Some((revision, model)) = self.json_worker.take()
            && self.resource_visible(Resource::View(revision.0))
            && let Some(tab) = self.views.file_mut(revision.0)
            && *tab.host.phase() == Phase::Ready
            && tab.json_revision() == revision
            && let Some(view) = &mut tab.json
        {
            view.adopt(revision, model);
        }
    }

    pub(crate) fn table_preview_answer(&mut self, answer: table_preview::Answer) {
        debug_assert!(self.table_job == Some(answer.ticket));
        self.table_job = None;
        let Some(tab) = self.views.file_mut(answer.ticket.revision.editor) else {
            return;
        };
        if tab.mode == FileMode::Preview
            && *tab.host.phase() == Phase::Ready
            && tab.table_ticket() == answer.ticket
            && let Some(view) = &mut tab.table_preview
        {
            view.adopt(answer);
            self.again = true;
        }
    }

    #[cfg(feature = "probe")]
    pub fn hold_json_preview_answer(&mut self, hold: bool) {
        self.json_worker.hold = hold;
        self.again = true;
    }

    #[cfg(feature = "probe")]
    pub fn json_preview_pending(&self) -> bool {
        self.json_worker.pending()
    }

    fn sync_table_preview(&mut self, serial: u64, format: TableFormat, visible: bool) {
        let Some(tab) = self.views.file_mut(serial) else {
            return;
        };
        if tab.mode != FileMode::Preview {
            tab.table_preview = None;
            return;
        }
        if !visible || *tab.host.phase() != Phase::Ready {
            return;
        }
        if tab.table_preview.is_none() {
            tab.table_epoch += 1;
            tab.table_preview = Some(Box::default());
        }
        let ticket = tab.table_ticket();
        if self.table_job.is_none()
            && tab
                .table_preview
                .as_ref()
                .is_some_and(|view| !view.current(ticket))
        {
            self.table_job = Some(ticket);
            ticket.dispatch(
                self.wiring.hub(),
                (&self.inbox, &self.cx.waker),
                tab.host.editor().document(),
                format,
            );
        }
    }

    /// Declares the file's editor, preview, or both.
    #[allow(clippy::too_many_lines)] // one declaration of the page, top to bottom
    pub(crate) fn file_page(
        &mut self,
        ui: &mut Ui,
        serial: u64,
        width: f32,
        clipboard: &mut crate::feed::copy::FeedClipboard,
    ) {
        // Consume the shortcut before the editor can treat it as paste.
        // Let the editor apply queued text before switching to the preview.
        let command = self.command_resource() == Some(Resource::View(serial));
        let preview_key = command && self.take_preview_key(ui);
        #[cfg(feature = "probe")]
        let companion = self.preview_companion(serial).is_some();
        self.apply_file_mode(serial);
        let table_format = self
            .views
            .file(serial)
            .and_then(|tab| TableFormat::of(&tab.identity.path));
        if let Some(format) = table_format {
            self.sync_table_preview(serial, format, ui.presentation_visible());
        } else {
            self.sync_file_preview(serial);
        }
        if let Some(tab) = self.views.file_mut(serial)
            && std::mem::take(&mut tab.toggle_json)
        {
            tab.json_epoch += 1;
            tab.json = tab.json.is_none().then(Box::default);
            tab.focus = tab.json.is_none();
        }
        self.take_json_preview();
        let Some(tab) = self.views.file_mut(serial) else {
            return;
        };
        if ui.presentation_visible() && std::mem::take(&mut tab.unstarted) {
            tab.host.start();
            tab.describe();
        }
        tab.preview_root = None;
        let focus = tab.focus && *tab.host.phase() == Phase::Ready;
        if focus {
            tab.focus = false;
        }
        let mut closed = false;
        let mut retry = false;
        let mut editor_top = None;
        #[cfg(feature = "probe")]
        let mut picked = None;
        let table_ticket = table_format.map(|_| tab.table_ticket());
        let mut preview_out = crate::md_preview_ops::PageOut::default();
        let styles = self.styles;
        let (marks, float) = (&mut self.marks, &mut self.float_marks);
        let json_format = JsonFormat::of(&tab.identity.path);
        let revision = tab.json_revision();
        let mut toggle_json = false;
        if let Some(format) = json_format
            && ui.presentation_visible()
            && *tab.host.phase() == Phase::Ready
            && tab
                .json
                .as_ref()
                .is_some_and(|view| !view.current(revision))
        {
            self.json_worker.start(
                self.wiring.hub(),
                (&self.inbox, &self.cx.waker),
                revision,
                format,
                tab.host.editor().document(),
            );
        }
        ui.scope(Id::new("file").with(serial), |ui| {
            let t = ui.theme();
            let (heading, caption) = (t.heading, t.caption);
            let column = Style::column().grow();
            ui.container(Id::new("file-page"), &column, |ui| {
                #[cfg(feature = "probe")]
                if !companion && crate::md_preview::is_markdown(&tab.identity.path) {
                    picked = crate::md_preview_ops::head(ui, &styles, tab.mode);
                }
                if *tab.host.phase() == Phase::Ready {
                    if json_format.is_some() && tab.host.editor().files.discard.is_none() {
                        let shown = tab.json.as_deref().map(|view| (view, revision));
                        let source = tab.host.adapter().is_transcript();
                        toggle_json = json_preview::toggle(ui, &styles, shown, source);
                        if let Some(view) = &mut tab.json {
                            view.show(ui, (&styles, marks), revision);
                            return;
                        }
                    }
                    if let (Some(format), Some(ticket), Some(view)) =
                        (table_format, table_ticket, &mut tab.table_preview)
                    {
                        view.show(ui, &styles, width, format, ticket);
                        return;
                    }
                    let beside = tab.mode == FileMode::Split && width >= SIDE_BY_SIDE;
                    let body = if beside {
                        Style::row()
                    } else {
                        Style::column()
                    }
                    .grow();
                    let section = Style::column().grow().clip();
                    ui.container(Id::new("file-body"), &body, |ui| {
                        if tab.mode.shows_editor() {
                            let editor = Id::new("file-editor");
                            let laid_out = ui.rect(editor).is_some();
                            ui.container(editor, &section, |ui| {
                                if focus {
                                    tab.host.editor_mut().request_focus();
                                }
                                closed = tab.host.show_dressed(ui, &styles, float) == Step::Close;
                                let lines = tab.host.editor().visible_lines();
                                if laid_out && ui.presentation_visible() && !lines.is_empty() {
                                    editor_top = Some(lines.start);
                                }
                            });
                        }
                        if tab.mode == FileMode::Split {
                            let line = Sizing::Fixed(1.0);
                            let (w, h) = if beside {
                                (line, Sizing::GROW)
                            } else {
                                (Sizing::GROW, line)
                            };
                            let divider = Style::row().size(w, h).fill(Paint::indexed(role::LINE));
                            ui.container(Id::new("divider"), &divider, |_| {});
                        }
                        if let Some(preview) =
                            tab.preview.as_mut().filter(|_| tab.mode.shows_preview())
                        {
                            let id = Id::new("file-preview");
                            tab.preview_root = Some(ui.scoped(id));
                            ui.container(id, &section, |ui| {
                                preview_out = crate::md_preview_ops::page(
                                    ui,
                                    &styles,
                                    (marks, float),
                                    preview,
                                    focus && tab.mode == FileMode::Preview,
                                    true,
                                );
                            });
                        }
                    });
                    return;
                }
                let style = Style::column()
                    .grow()
                    .gap(10.0)
                    .align(Align::Center, Align::Center);
                ui.container(Id::new("notice"), &style, |ui| {
                    ui.label(Id::new("what"), &tab.page, &heading, false);
                    if !tab.host.adapter().is_transcript()
                        && matches!(tab.host.phase(), Phase::Failed(_))
                    {
                        retry = crate::chrome::start::button(
                            ui,
                            &styles,
                            Id::new("retry"),
                            "Retry",
                            true,
                        );
                    } else if matches!(tab.host.phase(), Phase::Unsupported(_)) {
                        ui.label(
                            Id::new("hint"),
                            "The viewer opens UTF-8 text within the server's file size limit.",
                            &caption,
                            false,
                        );
                    }
                });
                ui.spacer(Sizing::Fixed(0.0), Sizing::Fixed(0.0));
            });
        });
        if toggle_json {
            tab.toggle_json = true;
            self.again = true;
        }
        if retry {
            tab.host.start();
            tab.describe();
            self.again = true;
        }
        if let Some(top) = editor_top {
            self.note_companion_editor_top(serial, top);
        }
        if closed {
            self.views.file_closing.push((serial, false));
            self.again = true;
        } else if preview_key {
            self.open_preview_tab(serial);
        }
        #[cfg(feature = "probe")]
        if let Some(mode) = picked {
            self.set_file_mode(serial, mode);
        }
        if let Some((order, text)) = preview_out.copy.take() {
            clipboard.offer(order, crate::feed::copy::FeedCopy::Text(text));
        }
        self.file_preview_out(serial, &preview_out);
    }

    /// Handles Search left over after the focused widget processed its keys.
    pub(crate) fn start_split_find(&mut self, geometry: Geometry<'_>, target: Option<Id>) -> bool {
        if self.covered() || self.expansion.blocked() {
            return false;
        }
        let resource = self.command_resource();
        let node = target.and_then(|id| geometry.get(id));
        if (target.is_some() && node.is_none())
            || self
                .pane_in(geometry, target)
                .is_some_and(|pane| pane != self.panes.command())
            || self
                .resource_in(geometry, target)
                .is_some_and(|origin| Some(origin) != resource)
        {
            // a later selection can move focus before this key is delivered.
            return true;
        }
        let Some(Resource::View(serial)) = resource else {
            return false;
        };
        let Some(tab) = self
            .views
            .file(serial)
            .filter(|tab| tab.mode == FileMode::Split && *tab.host.phase() == Phase::Ready)
        else {
            return false;
        };
        let in_preview = std::iter::successors(node, |node| geometry.node(node.parent()?))
            .any(|node| Some(node.id()) == tab.preview_root);
        let tab = self.views.file_mut(serial).expect("selected file");
        if in_preview && let Some(preview) = &mut tab.preview {
            preview.start_search(&self.cx.waker);
        } else {
            tab.host.editor_mut().open_find_bar();
        }
        self.again = true;
        true
    }

    /// Whether the editor on screen asks for a frame.
    pub(crate) fn file_wants_frame(&self) -> bool {
        self.views.iter().any(|view| {
            self.resource_visible(crate::panes::Resource::View(view.serial))
                && matches!(&view.body, crate::views::Body::File(tab)
                    if tab.json.is_none() && tab.mode.shows_editor() && tab.host.editor().wants_frame())
        })
    }

    /// Paints the same editor and preview that declaration laid out.
    pub(crate) fn paint_preview_tab(&mut self, cx: &mut ev_ui::PaintCx, serial: u64) -> bool {
        if self.views.companion(serial).is_none() {
            return false;
        }
        self.paint_file_preview(cx, serial, false);
        true
    }

    pub(crate) fn paint_file(&mut self, cx: &mut ev_ui::PaintCx, serial: u64) -> bool {
        let command = self.command_resource() == Some(crate::panes::Resource::View(serial));
        let Some(tab) = self.views.file_mut(serial) else {
            return false;
        };
        if *tab.host.phase() == Phase::Ready && tab.mode.shows_editor() && tab.json.is_none() {
            tab.host.editor_mut().paint(cx);
        }
        let mode = tab.mode;
        if mode.shows_preview() {
            if let Some(table) = &mut tab.table_preview {
                if command && let Some(cells) = table.semantics(cx) {
                    self.home_semantics.grid(cells);
                }
            } else {
                self.paint_file_preview(cx, serial, mode == FileMode::Split);
            }
        }
        true
    }

    fn paint_file_preview(&mut self, cx: &mut ev_ui::PaintCx, serial: u64, split: bool) {
        let (basis, retained) = self.preview_frame(serial);
        if basis.is_none() && !retained {
            return;
        }
        let Some(preview) = self.views.preview_mut(serial) else {
            return;
        };
        let hub = self.wiring.hub();
        let geometry = preview.paint(cx, basis.as_ref(), split, hub, &self.md_retirement);
        if let (Some(geometry), Some(basis)) = (geometry, basis.filter(PreviewBasis::current)) {
            preview.load_visible_images(basis.revision, hub, (serial, &self.inbox, &self.cx.waker));
            self.schedule_file_preview(serial, geometry);
        }
    }

    pub(crate) fn finalize_expansion_file(&mut self, cx: &mut ev_ui::PaintCx, serial: u64) {
        let (basis, retained) = self.preview_frame(serial);
        if basis.is_none() && !retained {
            return;
        }
        let split = self
            .views
            .file(serial)
            .is_some_and(|tab| tab.mode == FileMode::Split);
        let geometry = self.views.preview_mut(serial).and_then(|preview| {
            preview.finalize_expansion(
                cx,
                basis.as_ref(),
                split,
                self.wiring.hub(),
                &self.md_retirement,
            )
        });
        if let (Some(geometry), Some(_)) = (geometry, basis.filter(PreviewBasis::current)) {
            self.schedule_file_preview(serial, geometry);
        }
    }

    fn preview_editor(&self, serial: u64) -> Option<&FileTab> {
        let source = self.preview_source(serial).unwrap_or(serial);
        self.views
            .file(source)
            .filter(|tab| *tab.host.phase() == Phase::Ready)
    }

    pub(crate) fn preview_revision(&self, serial: u64) -> Option<FileRevision> {
        self.preview_frame(serial).0.map(|basis| basis.revision)
    }

    fn preview_frame(&self, serial: u64) -> (Option<PreviewBasis>, bool) {
        let basis = match self.preview_disk(serial) {
            Some(DiskPreview::Current(_, revision, route)) => Some(PreviewBasis {
                revision,
                route: route.cloned(),
            }),
            Some(DiskPreview::Retained) => return (None, true),
            None => self
                .preview_editor(serial)
                .map(|tab| FileRevision::of(tab.serial, tab.host.editor()))
                .or_else(|| {
                    self.saved_preview_text(serial)
                        .map(|(_, revision)| *revision)
                })
                .map(|revision| PreviewBasis {
                    revision,
                    route: None,
                }),
        };
        (basis, false)
    }

    fn saved_preview_text(
        &self,
        serial: u64,
    ) -> Option<&(ev_edit::buffer::Snapshot, FileRevision)> {
        match &self.views.companion(serial)?.source {
            Source::Saved(saved) => saved.as_ref(),
            Source::Editor(_) => None,
        }
    }

    fn schedule_file_preview(&mut self, serial: u64, geometry: crate::md_preview::adopt::Geometry) {
        let (source, revision) = match self.preview_disk(serial) {
            Some(DiskPreview::Current(file, revision, _)) => {
                (PreviewText::Disk(Arc::clone(file)), revision)
            }
            Some(DiskPreview::Retained) => return,
            None => {
                if let Some(tab) = self.preview_editor(serial) {
                    let editor = tab.host.editor();
                    (
                        PreviewText::Editor(editor.document().buffer().snapshot()),
                        FileRevision::of(tab.serial, editor),
                    )
                } else if let Some((snapshot, revision)) = self.saved_preview_text(serial) {
                    (PreviewText::Editor(snapshot.clone()), *revision)
                } else {
                    return;
                }
            }
        };
        let Some(preview) = self.views.preview_mut(serial) else {
            return;
        };
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        preview.sync(
            self.wiring.hub(),
            (source, revision),
            geometry,
            self.settings.files.settings.as_deref(),
            move |answer| {
                inbox.push(
                    crate::wiring::Mail::MdPreview(serial, Box::new(answer)),
                    &waker,
                );
            },
        );
    }
}

/// What a screenshot shows of a file tab.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Staged {
    /// The file as loaded, NORMAL mode.
    Normal,
    /// A line typed in INSERT mode: the tab is dirty.
    Insert,
    /// A save that the server refused for a stale version.
    Conflict,
    /// A file the server will not serve as text.
    Binary,
    /// The file as loaded with a find for `40` open and on its first match.
    Find,
}

impl Desk {
    /// Opens `path` of the active session with canned content for a pose,
    /// without requesting a read.
    pub fn stage_file(&mut self, path: &str, text: &str, staged: Staged) {
        let Some(session) = self.tabs.active_tab().map(|tab| tab.key.clone()) else {
            return;
        };
        // each pose starts from no file tabs: poses share one window
        self.retire_file_previews();
        self.views
            .list
            .retain(|view| !matches!(view.body, Body::File(_) | Body::Preview(_)));
        self.reconcile_panes();
        let path = normalized(path);
        if path.is_empty() {
            return;
        }
        let cwd = self.session_root(&session);
        let identity = identity_of(&session.machine, &cwd, path);
        let result = if staged == Staged::Binary {
            Err(LoadFailure::Unsupported(
                "file must contain UTF-8 text".into(),
            ))
        } else {
            Ok(Loaded {
                text: text.to_owned(),
                version: Some("v1".into()),
                head: None,
            })
        };
        let serial = self.make_file_tab(
            self.panes.command(),
            &session,
            identity,
            0,
            self.shared_file_root(&session, &cwd),
            InitialLoad::Staged(result),
        );
        self.show_file(serial);
        let Some(tab) = self.views.shown_file_mut() else {
            return;
        };
        let editor = tab.host.editor_mut();
        if matches!(staged, Staged::Insert | Staged::Conflict) {
            let cx = ev_edit::doc::Cx::default();
            let key = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::char('i'))
                .with_text("i");
            editor.document_mut().key(&key, &cx);
            let typed = ev_host::TextEvent::Commit("// reviewed\n".into());
            editor.document_mut().text_event(&typed, &cx);
        }
        if staged == Staged::Find {
            let doc = editor.document_mut();
            doc.open_find_bar();
            doc.set_find_query("40");
        }
        if staged == Staged::Conflict {
            editor.files.save_failed(Some("conflict"), "");
            editor.files.notice = crate::document::CONFLICT_NOTICE.into();
        }
        self.again = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{Identity, identity_of, normalized};
    use std::sync::Arc;

    #[test]
    fn borrowed_absolute_comparison_matches_the_existing_spelling() {
        for root in ["", "/", "/a", "/a/", "/a//", "relative", "/é"] {
            for path in ["", "x", "/x", "a/b", "/", "é"] {
                let identity = Identity {
                    machine: Arc::from("local"),
                    root: Arc::from(root),
                    path: path.into(),
                };
                for target in ["", "/", "/x", "/a/x", "/a//x", "/é/é", "relative/x"] {
                    assert_eq!(
                        identity.matches_absolute_path(target),
                        identity.absolute_path().as_deref() == Some(target),
                        "{root:?} {path:?} {target:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_absolute_path_is_one_file_from_every_workspace() {
        let machine: Arc<str> = Arc::from("m");
        let (one, two): (Arc<str>, Arc<str>) = (Arc::from("/w/one"), Arc::from("/w/two"));
        let abs = |cwd: &Arc<str>| identity_of(&machine, cwd, "/tmp/x.txt".into());
        assert_eq!(abs(&one), abs(&two));
        let rel = |cwd: &Arc<str>| identity_of(&machine, cwd, "x.txt".into());
        assert_ne!(rel(&one), rel(&two), "a relative path is the workspace's");
        assert_ne!(abs(&one), rel(&one));
    }

    #[test]
    fn dots_and_doubled_slashes_go_and_a_root_stays() {
        assert_eq!(normalized("./a//b/./c.txt"), "a/b/c.txt");
        assert_eq!(normalized("/tmp/x.txt"), "/tmp/x.txt");
        assert_eq!(normalized("//tmp/./x.txt"), "/tmp/x.txt");
        assert_eq!(normalized("tmp/x.txt"), "tmp/x.txt");
        assert_eq!(normalized("/"), "");
        assert_eq!(normalized("./"), "");
    }
}
