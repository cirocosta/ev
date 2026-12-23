//! The Files view: the session's workspace as a lazy tree
//! with git badges, as the old explorer (`ev-view/src/session/exploring.rs`)
//! shows it.
//!
//! Folders load when they are opened, through `Hub::list_dir`; a listing
//! that says `git_deferred` is followed by `Hub::file_status`. The rows
//! are the flattened open tree, rebuilt when an answer or a click changes
//! it and not per frame.
//!
//! Not built: the right-click menu, the read-count colors and the tooltips,
//! which need the summary's reads and a tooltip widget.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ev_live::{DirectoryListing, FolderRoute};
use ev_protocol::FileEntry;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Truncate, Ui, slot};
use rustc_hash::{FxHashMap, FxHashSet};

use super::details::Look;
use super::rows;
use crate::icons::{self, Icon, Mark};
use crate::theme::ink;
use crate::theme::{height, icon, radius, slots, space};

/// The rows the tab declares before it says the list is cut.
const ROW_LIMIT: usize = 2000;
const ROW_GAP: f32 = space::S4;
const ROW_PITCH: f32 = height::SMALL + ROW_GAP;

/// One folder's state.
enum Dir {
    Loading,
    Failed(String),
    Loaded {
        entries: Arc<DirectoryListing>,
        /// Git status by name, from `file_status` when the listing had
        /// none.
        status: FxHashMap<String, String>,
        fresh_at: Option<u64>,
        route: Option<FolderRoute>,
        seen_at: Option<u64>,
    },
}

/// What a row is.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Kind {
    Folder {
        open: bool,
    },
    File,
    /// A line in the list that says something: loading, empty, failed.
    Note,
    /// A note that a click turns into a retry of this folder.
    Retry,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    id: Id,
    depth: u8,
    name: String,
    path: String,
    kind: Kind,
    git: &'static str,
}

/// The tree of one session's workspace.
#[derive(Default)]
pub struct Tree {
    dirs: FxHashMap<String, Dir>,
    open: FxHashSet<String>,
    rows: Vec<Row>,
    dirty: bool,
    started: bool,
    was_running: bool,
    /// At most one outstanding listing and one newer refresh per path.
    asked: FxHashMap<String, FolderRequest>,
    /// The ticket of the listing each folder shows.
    listed_from: FxHashMap<String, u64>,
    status_due: FxHashMap<String, Option<FolderRoute>>,
    /// Last accepted change to names, reachability or listing completeness.
    pub(crate) names_ticket: Option<u64>,
    revision: u64,
    // Skipped folders owe this refresh without visiting their caches.
    refresh_epoch: u64,
}

struct FolderRequest {
    ticket: u64,
    picker_only: bool,
    refresh_epoch: u64,
    state: FolderState,
}

enum FolderState {
    Waiting(Arc<AtomicU64>),
    Settled,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Listed {
    Stale,
    Refresh,
    Kept,
    Applied,
}

/// Pane-local cursor and find preview; directory data can be shared.
#[derive(Default)]
pub struct Presentation {
    cursor: Option<Id>,
    find: Option<Find>,
    start: bool,
    input_nodes: Option<(Id, Id)>,
    forwarding: bool,
    focus_cancelled: bool,
}

struct Hit {
    id: Id,
    ranges: Vec<Range<usize>>,
}

struct Find {
    field: ev_ui::TextFieldState,
    query: String,
    hits: Vec<Hit>,
    current: Option<Id>,
    revision: u64,
    count: String,
    focus: bool,
    saved_focus: Option<Id>,
    saved_scroll: f32,
    reveal: u8,
}

impl Find {
    fn new(saved_focus: Option<Id>, saved_scroll: f32) -> Self {
        Self {
            field: ev_ui::TextFieldState::default(),
            query: String::new(),
            hits: Vec::new(),
            current: None,
            revision: 0,
            count: String::new(),
            focus: true,
            saved_focus,
            saved_scroll,
            reveal: 0,
        }
    }

    fn active(&self) -> Option<Id> {
        self.current
    }

    fn scan(&mut self, tree: &Tree) {
        let query = self.field.text();
        if query == self.query && self.revision == tree.revision {
            return;
        }
        let changed = query != self.query;
        query.clone_into(&mut self.query);
        self.revision = tree.revision;
        self.hits.clear();
        if !query.is_empty() {
            for row in &tree.rows {
                if !matches!(row.kind, Kind::File | Kind::Folder { .. }) {
                    continue;
                }
                let ranges: Vec<_> = row
                    .name
                    .match_indices(query)
                    .map(|(at, _)| at..at + query.len())
                    .collect();
                if !ranges.is_empty() {
                    self.hits.push(Hit { id: row.id, ranges });
                }
            }
        }
        if changed {
            self.current = self.hits.first().map(|hit| hit.id);
            self.reveal = 2;
        } else if !self.hits.iter().any(|hit| Some(hit.id) == self.current) {
            // a vanished preview never silently selects its replacement
            self.current = None;
        }
        self.recount();
    }

    fn recount(&mut self) {
        self.count = if self.query.is_empty() {
            String::new()
        } else if self.hits.is_empty() {
            "no match".to_owned()
        } else if let Some(at) = self
            .hits
            .iter()
            .position(|hit| Some(hit.id) == self.current)
        {
            format!("{} of {}", at + 1, self.hits.len())
        } else {
            self.hits.len().to_string()
        };
    }

    fn step(&mut self, forward: bool) {
        let len = self.hits.len();
        if len == 0 {
            return;
        }
        let at = self
            .hits
            .iter()
            .position(|hit| Some(hit.id) == self.current);
        let next = match (at, forward) {
            (None, true) => 0,
            (None, false) => len - 1,
            (Some(at), true) => (at + 1) % len,
            (Some(at), false) => (at + len - 1) % len,
        };
        self.current = Some(self.hits[next].id);
        self.reveal = 2;
        self.recount();
    }
}

impl Presentation {
    /// Cmd-F searches the command pane; slash calls this only from the tree.
    pub fn start(&mut self) {
        self.start = true;
        self.focus_cancelled = false;
    }

    /// Appearance-only query for the synthetic native showcase.
    #[cfg(target_os = "macos")]
    pub(crate) fn pose_find(&mut self, query: &str) {
        let mut find = Find::new(None, 0.0);
        find.field.set_text(query);
        self.find = Some(find);
    }

    pub(crate) fn input(
        &mut self,
        cx: &mut ev_ui::EventCx,
        target: Option<Id>,
        event: &ev_host::Event,
    ) {
        use ev_host::{Event, Key, KeyState, Modifiers, PointerKind};
        let Some((tree, field)) = self.input_nodes else {
            return;
        };
        if let Event::Key(key) = event
            && key.state == KeyState::Down
            && matches!(key.key, Key::Char { typed: '/', .. })
            && key.modifiers == Modifiers::NONE
            && !self.forwarding
            && target == Some(tree)
            && cx.geometry().get(tree).is_some()
        {
            self.start();
            self.forwarding = true;
            cx.handled();
            cx.request_frame();
            return;
        }
        if !self.forwarding {
            return;
        }
        match event {
            Event::Key(key) if key.state == KeyState::Down && key.key == Key::Tab => {
                self.forwarding = false;
                self.focus_cancelled = true;
            }
            Event::Key(_) | Event::Text(..) if target == Some(tree) => {
                // preserve normal field editing, clipboard and IME handling.
                cx.forward_field_input(field);
            }
            Event::Focus(false)
            | Event::Pointer(ev_host::Pointer {
                kind: PointerKind::Down,
                ..
            })
            | Event::Key(_)
            | Event::Text(..) => {
                self.forwarding = false;
                self.focus_cancelled = true;
            }
            _ => {}
        }
    }

    fn find_keys(&mut self, ui: &Ui) -> super::search::Outcome {
        use ev_host::{Event, Key, KeyState, Modifiers};
        let mut out = super::search::Outcome::default();
        let viewport = ui.scoped(Id::new("files-list"));
        for e in ui
            .events()
            .filter(|e| e.target == Some(viewport) && !e.consumed())
        {
            let Event::Key(k) = &e.event else {
                continue;
            };
            if k.state != KeyState::Down {
                continue;
            }
            match k.key {
                Key::Char { typed: 'n', .. }
                    if k.modifiers == Modifiers::NONE && self.find.is_some() =>
                {
                    out.next = true;
                }
                Key::Char { typed: 'N', .. }
                    if k.modifiers == Modifiers::SHIFT && self.find.is_some() =>
                {
                    out.previous = true;
                }
                Key::Escape if self.find.is_some() => out.close = true,
                Key::Enter if self.find.is_some() => out.submitted = true,
                _ => continue,
            }
            e.consume();
        }
        out
    }

    fn find_frame(
        &mut self,
        ui: &mut Ui,
        styles: &crate::theme::Styles,
        floats: &mut crate::icons::FloatMarks,
        tree: &Tree,
    ) {
        self.input_nodes = Some((
            ui.scoped(Id::new("files-list")),
            Id::within(
                Id::within(ui.scoped(Id::new("find")), Id::new("query")),
                Id::new("field"),
            ),
        ));
        let keys = self.find_keys(ui);
        let (mut next, mut previous, mut close, mut submit) =
            (keys.next, keys.previous, keys.close, keys.submitted);
        let mut refocus = false;
        if std::mem::take(&mut self.start) {
            if let Some(find) = &mut self.find {
                find.field.select(0, find.field.text().len());
                find.focus = true;
            } else {
                self.find = Some(Find::new(
                    ui.focused(),
                    ui.scroll_offset_of(Id::new("files-list")),
                ));
            }
            ui.request_frame();
        }
        let Some(find) = &mut self.find else {
            return;
        };
        find.focus &= !std::mem::take(&mut self.focus_cancelled);
        find.scan(tree);
        // the tree supplies the width before the new find strip is laid out.
        if let Some(area) = ui
            .rect(Id::new("find-area"))
            .or_else(|| ui.rect(Id::new("files-list")))
        {
            self.forwarding = false;
            let out = super::search::bar(
                ui,
                styles,
                super::search::Input {
                    field: &mut find.field,
                    count: &find.count,
                    any: !find.hits.is_empty(),
                    focus: ui.focus_requests_allowed() && std::mem::take(&mut find.focus),
                },
                floats,
                (Id::new("find-area"), area.w),
                0.0,
                "Find in files",
            );
            next |= out.next;
            previous |= out.previous;
            refocus = out.next || out.previous;
            close |= out.close;
            submit |= out.submitted;
            if out.changed {
                find.scan(tree);
            }
        } else {
            ui.request_frame();
        }
        if next || previous {
            find.step(next);
            // pointer buttons return to the field; tree n/N keep tree focus.
            find.focus |= refocus;
            ui.request_frame();
        }
        if find.reveal > 0 {
            find.reveal -= 1;
            if let Some(at) = tree
                .rows
                .iter()
                .position(|row| Some(row.id) == find.current)
            {
                reveal(ui, at);
            }
            ui.request_frame();
        }
        if close || submit {
            let find = self.find.take().expect("find open");
            if submit {
                if find.current.is_some() {
                    self.cursor = find.current;
                }
                ui.focus(Id::new("files-list"));
            } else {
                ui.set_scroll_offset(Id::new("files-list"), find.saved_scroll);
                if !find.saved_focus.is_some_and(|id| ui.focus_node(id)) {
                    ui.focus(Id::new("files-list"));
                }
            }
            ui.request_frame();
        }
    }
}

fn reveal(ui: &mut Ui, at: usize) {
    let top = space::S24
        + height::CONTROL
        + ROW_GAP
        + f32::from(u16::try_from(at).unwrap_or(u16::MAX)) * ROW_PITCH;
    let offset = ui.scroll_offset_of(Id::new("files-list"));
    let room = ui.rect(Id::new("files-list")).map_or(0.0, |r| r.h);
    if top < offset + height::SMALL {
        ui.set_scroll_offset(Id::new("files-list"), (top - height::SMALL).max(0.0));
    } else if top + height::SMALL > offset + room - space::S24 {
        ui.set_scroll_offset(
            Id::new("files-list"),
            top + height::SMALL + space::S24 - room,
        );
    }
}

/// What the reader did in the tab.
#[derive(Default)]
pub struct Out {
    /// Folders to list: the data plane is asked for each.
    pub load: Vec<String>,
    pub(crate) revalidate: Vec<String>,
    /// A file was chosen: its path from the workspace.
    pub file: Option<String>,
    pub(crate) file_route: Option<FolderRoute>,
    pub(crate) status: Vec<(String, u64, Option<FolderRoute>)>,
    /// The first palette mark and the node that clips them.
    pub marks: Option<(usize, Id)>,
}

/// The badge of a git status and its palette slot.
fn badge(status: &str) -> Option<(&'static str, u8)> {
    match status {
        "M" => Some(("M", slots::LINK)),
        "A" => Some(("A", slots::RUNNING)),
        "?" => Some(("?", slots::RUNNING)),
        "D" => Some(("D", slots::FAILED)),
        "U" => Some(("U", slots::FAILED)),
        _ => None,
    }
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

impl Tree {
    /// Joins a read already in flight. A refresh schedules one follow-up
    /// unless the GET starts late enough to cover it.
    pub(crate) fn ask(&mut self, path: &str, refresh: bool) -> Option<(u64, Arc<AtomicU64>)> {
        self.ask_dir(path, refresh, false, self.refresh_epoch)
    }

    pub(crate) fn retry(&mut self, path: &str) -> Option<(u64, Arc<AtomicU64>)> {
        let request = self.asked.get(path)?;
        self.ask_dir(path, false, false, request.refresh_epoch)
    }

    pub(crate) fn ask_picker(&mut self, path: &str) -> Option<(u64, Arc<AtomicU64>)> {
        if !self.can_ask_picker(path) {
            return None;
        }
        self.ask_dir(path, false, true, self.refresh_epoch)
    }

    pub(crate) fn can_ask_picker(&self, path: &str) -> bool {
        !self.asked.contains_key(path) && !matches!(self.dirs.get(path), Some(Dir::Loaded { .. }))
    }

    pub(crate) fn forget_refused(&mut self, path: &str) {
        // The Files error remains clickable, but a future picker can try too.
        self.asked.remove(path);
    }

    fn ask_dir(
        &mut self,
        path: &str,
        refresh: bool,
        picker_only: bool,
        epoch: u64,
    ) -> Option<(u64, Arc<AtomicU64>)> {
        // A completion left over from a discarded tree cannot match the
        // first request of its replacement, even on the same host/path.
        static TICKETS: AtomicU64 = AtomicU64::new(1);

        if let Some(FolderRequest {
            state: FolderState::Waiting(generation),
            picker_only: pending_picker_only,
            refresh_epoch,
            ..
        }) = self.asked.get_mut(path)
        {
            *pending_picker_only &= picker_only;
            if refresh {
                *refresh_epoch = epoch;
                generation.fetch_add(1, Ordering::Relaxed);
            }
            return None;
        }
        let ticket = TICKETS.fetch_add(1, Ordering::Relaxed);
        let generation = Arc::new(AtomicU64::new(0));
        self.asked.insert(
            path.to_owned(),
            FolderRequest {
                ticket,
                picker_only,
                refresh_epoch: epoch,
                state: FolderState::Waiting(Arc::clone(&generation)),
            },
        );
        Some((ticket, generation))
    }

    /// Only the current request can settle its slot. Keep the displayed
    /// listing while a newer refresh still needs a read, even on failure.
    pub(crate) fn listed(
        &mut self,
        path: &str,
        ticket: u64,
        dispatched_refresh: Option<u64>,
        answer: Result<Arc<DirectoryListing>, String>,
    ) -> Listed {
        let Some(request) = self
            .asked
            .get_mut(path)
            .filter(|request| request.ticket == ticket)
        else {
            return Listed::Stale;
        };
        let FolderState::Waiting(generation) =
            std::mem::replace(&mut request.state, FolderState::Settled)
        else {
            return Listed::Stale;
        };
        let latest = generation.load(Ordering::Relaxed);
        if latest != 0 && (answer.is_err() || dispatched_refresh != Some(latest)) {
            return Listed::Refresh;
        }
        let refresh_epoch = request.refresh_epoch;
        if answer.is_err() && matches!(self.dirs.get(path), Some(Dir::Loaded { .. })) {
            return Listed::Kept;
        }
        if self.set_listing(path, answer) {
            self.names_ticket = Some(ticket);
        }
        if let Some(Dir::Loaded { fresh_at, .. }) = self.dirs.get_mut(path) {
            *fresh_at = Some(refresh_epoch);
        }
        self.listed_from.insert(path.to_owned(), ticket);
        Listed::Applied
    }

    /// A refused picker-only read has not explored this folder.
    pub(crate) fn forget_picker(&mut self, path: &str, ticket: u64) -> bool {
        let matching = self.asked.get(path).is_some_and(|request| {
            request.ticket == ticket
                && request.picker_only
                && matches!(request.state, FolderState::Waiting(_))
        });
        if matching {
            self.asked.remove(path);
        }
        matching
    }

    /// An obsolete route must not update the visible folder. Retire its
    /// ticket and let the caller use one new read for any waiting refresh.
    pub(crate) fn discard_request(&mut self, path: &str, ticket: u64) -> bool {
        self.asked.get_mut(path).is_some_and(|request| {
            request.ticket == ticket
                && !matches!(
                    std::mem::replace(&mut request.state, FolderState::Settled),
                    FolderState::Settled
                )
        })
    }

    /// No visible tree is asking for the replacement. Keep cached rows stale,
    /// or free the first-load slot for the tree or picker to discover again.
    pub(crate) fn defer_retry(&mut self, path: &str) {
        self.asked.remove(path);
        if let Some(Dir::Loaded {
            fresh_at, seen_at, ..
        }) = self.dirs.get_mut(path)
        {
            *fresh_at = None;
            *seen_at = None;
        }
        self.dirty = true;
    }

    #[cfg(test)]
    pub(crate) fn listing_ticket(&self, path: &str) -> Option<u64> {
        self.listed_from.get(path).copied()
    }

    #[cfg(test)]
    pub(crate) fn badge_status(&self, path: &str, name: &str) -> Option<&str> {
        match self.dirs.get(path)? {
            Dir::Loaded { status, .. } => status.get(name).map(String::as_str),
            _ => None,
        }
    }

    /// The git status that followed the listing `ticket` of `path`: it is
    /// kept only while that listing is the one shown, since a newer
    /// listing asks for its own status.
    pub fn statused(&mut self, path: &str, ticket: u64, status: &ev_live::DirectoryStatus) {
        if self.listed_from.get(path) == Some(&ticket) {
            self.set_status(path, status);
        }
    }

    /// Installs a listing and reports whether the picker inputs changed.
    pub fn set_listing(
        &mut self,
        path: &str,
        answer: Result<Arc<DirectoryListing>, String>,
    ) -> bool {
        self.status_due.remove(path);
        let previous = self.dirs.get(path);
        let changed = match (previous, &answer) {
            (Some(Dir::Loaded { entries, .. }), Ok(next)) => {
                entries.truncated != next.truncated
                    || !entries
                        .entries
                        .iter()
                        .map(|e| (&e.name, e.directory))
                        .eq(next.entries.iter().map(|e| (&e.name, e.directory)))
            }
            (Some(Dir::Failed(old)), Err(why)) => old != why,
            _ => true,
        };
        if changed && let Ok(next) = &answer {
            let may_have_removals = match previous {
                Some(Dir::Loaded { entries, .. }) => {
                    entries.truncated || entries.entries.iter().any(|e| e.directory)
                }
                _ => self.listed_from.contains_key(path),
            };
            if may_have_removals {
                self.retire_missing(path, next);
            }
        }
        let dir = match answer {
            Ok(listing) => Dir::Loaded {
                entries: listing,
                status: FxHashMap::default(),
                fresh_at: Some(self.refresh_epoch),
                route: None,
                seen_at: None,
            },
            Err(why) => Dir::Failed(why),
        };
        self.dirs.insert(path.to_owned(), dir);
        self.dirty = true;
        changed
    }

    fn retire_missing(&mut self, parent: &str, listing: &DirectoryListing) {
        // A complete listing proves which directories remain; a truncated
        // one can only prove that a name now reported as a file is gone.
        let names: FxHashSet<&str> = listing
            .entries
            .iter()
            .filter(|e| e.directory != listing.truncated)
            .map(|e| e.name.as_str())
            .collect();
        let keep = |path: &str| {
            let relative = if parent.is_empty() {
                Some(path)
            } else {
                path.strip_prefix(parent)
                    .and_then(|tail| tail.strip_prefix('/'))
            };
            relative.is_none_or(|tail| {
                tail.is_empty()
                    || names.contains(tail.split('/').next().unwrap_or(tail)) != listing.truncated
            })
        };
        // Reconcile retained state too: a previous truncated reply may have
        // hidden a child without proving it was removed.
        self.dirs.retain(|path, _| keep(path));
        self.asked.retain(|path, _| keep(path));
        self.listed_from.retain(|path, _| keep(path));
        self.status_due.retain(|path, _| keep(path));
        self.open.retain(|path| keep(path));
    }

    /// The git status of the names of `path`.
    pub fn set_status(&mut self, path: &str, status: &ev_live::DirectoryStatus) {
        if let Some(Dir::Loaded { status: have, .. }) = self.dirs.get_mut(path) {
            have.clone_from(
                &status
                    .entries
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            );
            self.dirty = true;
        }
    }

    /// Whether the listing of `path` asked for a git status.
    pub fn wants_status(&self, path: &str) -> bool {
        matches!(self.dirs.get(path), Some(Dir::Loaded { entries, .. }) if entries.git_deferred)
    }

    pub(crate) fn listing_route(&mut self, path: &str, route: Option<FolderRoute>) {
        if let Some(Dir::Loaded { route: owner, .. }) = self.dirs.get_mut(path) {
            owner.clone_from(&route);
        }
        if self.wants_status(path) {
            self.status_due.insert(path.to_owned(), route);
        }
    }

    fn revalidate_revealed(&mut self, out: &mut Out) {
        for path in std::iter::once("").chain(self.rows.iter().filter_map(|row| {
            matches!(row.kind, Kind::Folder { open: true }).then_some(row.path.as_str())
        })) {
            let waiting = self
                .asked
                .get_mut(path)
                .filter(|request| matches!(request.state, FolderState::Waiting(_)));
            let covered = waiting.is_some_and(|request| {
                // Files now needs this read even if the picker has closed.
                request.picker_only = false;
                request.refresh_epoch == self.refresh_epoch
            });
            if matches!(self.dirs.get(path), Some(Dir::Loading)) && !self.asked.contains_key(path) {
                out.load.push(path.to_owned());
                continue;
            }
            let Some(Dir::Loaded {
                fresh_at,
                route,
                seen_at,
                ..
            }) = self.dirs.get_mut(path)
            else {
                continue;
            };
            let previous = seen_at.replace(self.revision);
            if previous == Some(self.revision - 1)
                || (*fresh_at == Some(self.refresh_epoch)
                    && route.as_ref().is_none_or(FolderRoute::is_current))
                || covered
            {
                continue;
            }
            out.revalidate.push(path.to_owned());
        }
    }

    fn take_status(&mut self, out: &mut Out) {
        if self.status_due.is_empty() {
            return;
        }
        for path in std::iter::once("").chain(self.rows.iter().filter_map(|row| {
            matches!(row.kind, Kind::Folder { open: true }).then_some(row.path.as_str())
        })) {
            if let Some(route) = self.status_due.remove(path) {
                out.status
                    .push((path.to_owned(), self.listed_from[path], route));
            }
        }
    }

    /// The picker paths, unasked folders, and truncation from the current
    /// root-reachable listings, independent of which folders are expanded.
    pub(crate) fn picker_paths(&self, project_files: bool) -> (Vec<String>, Vec<String>, bool) {
        let (mut files, mut folders, mut partial) = (Vec::new(), Vec::new(), false);
        let mut pending = vec![String::new()];
        while let Some(path) = pending.pop() {
            if let Some(Dir::Loaded { entries, .. }) = self.dirs.get(&path) {
                partial |= entries.truncated;
                for entry in &entries.entries {
                    if entry.directory {
                        let child = join(&path, &entry.name);
                        if entry.name != ".git" && self.can_ask_picker(&child) {
                            folders.push(child.clone());
                        }
                        pending.push(child);
                    } else if project_files {
                        files.push(join(&path, &entry.name));
                    }
                }
            } else if matches!(self.dirs.get(&path), Some(Dir::Failed(_))) {
                partial = true;
            }
        }
        files.sort_unstable();
        folders.sort_unstable();
        (files, folders, partial)
    }

    /// How the root folder stands: `None` while it loads or was not
    /// asked for, the reason when it failed.
    pub fn root(&self) -> Option<Result<(), &str>> {
        match self.dirs.get("")? {
            Dir::Loaded { .. } => Some(Ok(())),
            Dir::Failed(why) => Some(Err(why)),
            Dir::Loading => None,
        }
    }

    /// Refresh the shown tree. A tree that has never been shown will
    /// ask for its root when it first appears.
    pub(crate) fn refresh_paths(&mut self) -> Vec<String> {
        if !self.started {
            return Vec::new();
        }
        self.refresh_epoch += 1;
        self.visible()
    }

    pub(crate) fn wants_retry(&self, path: &str) -> bool {
        self.started && self.visible().iter().any(|visible| visible == path)
    }

    /// Walk the reachable expanded tree, not the retained expansion set.
    fn visible(&self) -> Vec<String> {
        let mut paths = vec![String::new()];
        let mut room = ROW_LIMIT;
        self.select_visible("", &mut room, &mut paths);
        paths
    }

    fn select_visible(&self, path: &str, room: &mut usize, paths: &mut Vec<String>) {
        // Count the same entry and note rows as walk, without constructing them.
        let Some(Dir::Loaded { entries, .. }) = self.dirs.get(path) else {
            *room = room.saturating_sub(1);
            return;
        };
        if entries.entries.is_empty() {
            *room = room.saturating_sub(1);
        }
        for entry in &entries.entries {
            if *room == 0 {
                return;
            }
            *room -= 1;
            if entry.directory {
                let child = join(path, &entry.name);
                if self.open.contains(&child) {
                    if self.dirs.contains_key(&child) {
                        paths.push(child.clone());
                    }
                    self.select_visible(&child, room, paths);
                }
            }
        }
        if entries.truncated {
            *room = room.saturating_sub(1);
        }
    }

    /// Opens the folders along `path` (`["crates", "app"]` opens
    /// `crates` and `crates/app`), marking them as loading: the paths to
    /// list.
    pub fn open_along(&mut self, path: &[&str]) -> Vec<String> {
        let mut at = String::new();
        let mut paths = Vec::new();
        for part in path {
            at = join(&at, part);
            self.open.insert(at.clone());
            self.dirs.insert(at.clone(), Dir::Loading);
            paths.push(at.clone());
        }
        paths
    }

    /// The root is being listed by the caller: the tab asks no more.
    pub fn mark_started(&mut self) {
        self.started = true;
        self.dirs.entry(String::new()).or_insert(Dir::Loading);
        self.dirty = true;
    }

    /// Notes that a turn ended while the tab could be seen: the listing
    /// is old.
    pub fn turn_ended(&mut self, running: bool) -> bool {
        let ended = self.was_running && !running;
        self.was_running = running;
        ended && self.started
    }

    fn entry_git(entry: &FileEntry, status: &FxHashMap<String, String>) -> &'static str {
        let text = status
            .get(&entry.name)
            .map_or(entry.git_status.as_str(), String::as_str);
        badge(text).map_or("", |(b, _)| b)
    }

    /// Flattens the open tree.
    fn build(&mut self) {
        let mut rows = Vec::new();
        self.walk("", 0, &mut rows);
        self.rows = rows;
        self.revision += 1;
        self.dirty = false;
    }

    fn walk(&self, path: &str, depth: u8, rows: &mut Vec<Row>) {
        let note = |text: &str, kind: Kind| Row {
            id: Id::within(
                Id::new(path),
                if kind == Kind::Retry {
                    Id::new("retry")
                } else {
                    Id::within(Id::new("note"), Id::new(text))
                },
            ),
            depth,
            name: text.to_owned(),
            path: path.to_owned(),
            kind,
            git: "",
        };
        match self.dirs.get(path) {
            None => rows.push(note("Click to load folder", Kind::Retry)),
            Some(Dir::Loading) => rows.push(note("Loading...", Kind::Note)),
            Some(Dir::Failed(why)) => {
                rows.push(note(&format!("{why} - click to retry"), Kind::Retry));
            }
            Some(Dir::Loaded {
                entries, status, ..
            }) => {
                if entries.entries.is_empty() {
                    rows.push(note("Empty folder", Kind::Note));
                }
                for entry in &entries.entries {
                    if rows.len() >= ROW_LIMIT {
                        rows.push(note(
                            "Row limit reached. Collapse folders to see more.",
                            Kind::Note,
                        ));
                        return;
                    }
                    let child = join(path, &entry.name);
                    let open = entry.directory && self.open.contains(&child);
                    rows.push(Row {
                        id: Id::within(
                            Id::new(&child),
                            if entry.directory {
                                Id::new("folder")
                            } else {
                                Id::new("file")
                            },
                        ),
                        depth,
                        name: entry.name.clone(),
                        path: child.clone(),
                        kind: if entry.directory {
                            Kind::Folder { open }
                        } else {
                            Kind::File
                        },
                        git: Self::entry_git(entry, status),
                    });
                    if open {
                        self.walk(&child, depth.saturating_add(1), rows);
                    }
                }
                if entries.truncated {
                    rows.push(note(
                        "Listing incomplete (server limit). Refresh to rescan.",
                        Kind::Note,
                    ));
                }
            }
        }
    }

    /// A row was chosen: opens or closes a folder (asking for its
    /// listing the first time), or reports the file or the retry.
    fn activate(&mut self, at: usize, out: &mut Out) {
        let Some(row) = self.rows.get(at).cloned() else {
            return;
        };
        match row.kind {
            Kind::Folder { open: true } => {
                self.open.remove(&row.path);
            }
            Kind::Folder { open: false } => {
                self.open.insert(row.path.clone());
                if !self.dirs.contains_key(&row.path) {
                    self.dirs.insert(row.path.clone(), Dir::Loading);
                    out.load.push(row.path);
                }
            }
            Kind::File => {
                let parent = row.path.rsplit_once('/').map_or("", |(parent, _)| parent);
                out.file_route = match self.dirs.get(parent) {
                    Some(Dir::Loaded { route, .. }) => route.clone(),
                    _ => None,
                };
                out.file = Some(row.path);
            }
            Kind::Retry => {
                self.dirs.insert(row.path.clone(), Dir::Loading);
                out.load.push(row.path);
            }
            Kind::Note => {}
        }
        self.dirty = true;
    }
}

/// Asks for the root the first time the tree is declared and builds the
/// rows when something changed them.
fn begin(tree: &mut Tree, out: &mut Out) {
    if !tree.started {
        tree.started = true;
        if !matches!(tree.dirs.get(""), Some(Dir::Loaded { .. })) {
            // Revalidation handles unasked and pending reads. Retry a
            // settled picker error on the first Files presentation.
            if matches!(tree.dirs.get(""), Some(Dir::Failed(_))) && tree.asked.contains_key("") {
                out.load.push(String::new());
            }
            tree.dirs.insert(String::new(), Dir::Loading);
        }
        tree.dirty = true;
    }
    if tree.dirty {
        tree.build();
        tree.revalidate_revealed(out);
        tree.take_status(out);
    }
}

/// What the keyboard did over the tree in a frame.
#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // the keys of one frame
struct Keys {
    step: isize,
    open: bool,
    close: bool,
    home: bool,
    end: bool,
}

/// The keys of the tree: Up and Down move the cursor row, Right or Return
/// opens it, Left closes it, Home and End go to the ends. They are marked
/// used, so the area does not scroll by them.
fn keys(ui: &Ui, list: Id) -> Keys {
    use ev_host::{Event, Key, KeyState};
    let mut keys = Keys::default();
    for e in ui
        .events()
        .filter(|e| e.target == Some(list) && !e.consumed())
    {
        let Event::Key(k) = &e.event else {
            continue;
        };
        if k.state != KeyState::Down {
            continue;
        }
        match k.key {
            Key::Up => keys.step -= 1,
            Key::Down => keys.step += 1,
            Key::Right | Key::Enter => keys.open = true,
            Key::Left => keys.close = true,
            Key::Home => keys.home = true,
            Key::End => keys.end = true,
            _ => continue,
        }
        e.consume();
    }
    keys
}

impl Presentation {
    /// Applies the keys: the cursor moves within the rows, and a row the
    /// reader opened or closed is activated as a click would.
    fn key(&mut self, tree: &mut Tree, keys: &Keys, out: &mut Out) -> bool {
        if keys.step == 0 && !keys.home && !keys.end && !keys.open && !keys.close {
            return false;
        }
        let last = tree.rows.len().saturating_sub(1);
        let before = self.cursor;
        if (keys.open || keys.close) && !tree.rows.iter().any(|r| Some(r.id) == self.cursor) {
            return false;
        }
        let mut at = self
            .cursor
            .and_then(|id| tree.rows.iter().position(|r| r.id == id))
            .unwrap_or(0);
        if keys.home {
            at = 0;
        }
        if keys.end {
            at = last;
        }
        at = at.saturating_add_signed(keys.step).min(last);
        let Some(row) = tree.rows.get(at) else {
            return false;
        };
        self.cursor = Some(row.id);
        let wants = match row.kind {
            Kind::Folder { open: true } => keys.close,
            Kind::Folder { open: false } | Kind::File | Kind::Retry => keys.open,
            Kind::Note => false,
        };
        if wants {
            tree.activate(at, out);
        }
        wants || keys.home || keys.end || self.cursor != before
    }
}

/// The rows in a scroll area as wide as the page, under the location line,
/// in the reading column. The first mark they declared and the node that
/// clips the marks go to `out`.
#[allow(clippy::too_many_arguments)] // tree data and view-local presentation are separate owners
fn list(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    tree: &mut Tree,
    state: &mut Presentation,
    out: &mut Out,
    location: &str,
    grab: bool,
) {
    let first = marks.len();
    let viewport = ui.scoped(Id::new("files-list"));
    if grab {
        ui.focus(Id::new("files-list"));
    }
    let focused = ui.focused() == Some(viewport);
    let pressed = if state.find.is_none() {
        keys(ui, viewport)
    } else {
        Keys::default()
    };
    if state.key(tree, &pressed, out) {
        ui.request_frame();
        if let Some(at) = tree.rows.iter().position(|r| Some(r.id) == state.cursor) {
            reveal(ui, at);
        }
    }
    let scroll = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .padding(Edges {
            left: super::details::GUTTER,
            right: super::details::GUTTER,
            top: space::S24,
            bottom: space::S24,
        })
        .align(Align::Start, Align::Center);
    let mut clicked = false;
    let near = rows::near(ui, Id::new("files-list"), tree.rows.len(), ROW_PITCH);
    ui.scroll(Id::new("files-list"), &scroll, |ui| {
        let column = Style::column()
            .size(
                Sizing::grow_between(0.0, super::details::COLUMN),
                Sizing::FIT,
            )
            .gap(ROW_GAP);
        ui.container(Id::new("files-column"), &column, |ui| {
            // the path is the column's first line
            let bar = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
                .padding(Edges::xy(space::S8, 0.0))
                .align(Align::Start, Align::Center);
            ui.container(Id::new("location"), &bar, |ui| {
                ui.label_truncating(Id::new("where"), location, &look.small, Truncate::End);
            });
            let mut chosen = None;
            let mut hits = state.find.as_ref().map(|find| find.hits.iter().peekable());
            rows::skipped(ui, "before", near.start, ROW_PITCH, ROW_GAP);
            for (at, row) in tree.rows.iter().enumerate() {
                let hit = hits.as_mut().and_then(|hits| {
                    if hits.peek().is_some_and(|hit| hit.id == row.id) {
                        hits.next()
                    } else {
                        None
                    }
                });
                if !near.contains(&at) {
                    continue;
                }
                let preview = state.find.as_ref().and_then(Find::active) == Some(row.id);
                if line(
                    ui,
                    look,
                    marks,
                    row,
                    preview || (state.find.is_none() && focused && Some(row.id) == state.cursor),
                    preview,
                    hit.map_or(&[], |hit| &hit.ranges),
                ) {
                    chosen = Some(at);
                }
            }
            let after = tree.rows.len() - near.end;
            rows::skipped(ui, "after", after, ROW_PITCH, ROW_GAP);
            if let Some(at) = chosen {
                clicked = true;
                state.cursor = Some(tree.rows[at].id);
                tree.activate(at, out);
                ui.request_frame();
            }
        });
    });
    if clicked {
        ui.focus(Id::new("files-list"));
    }
    out.marks = Some((first, viewport));
}

/// The Files view's page: the tree in the reading column, under a line
/// with the machine and the folder. A preview beside it is a later
/// change.
#[allow(clippy::too_many_arguments)] // shared chrome, tree data and view-local presentation
pub fn view(
    ui: &mut Ui,
    styles: &crate::theme::Styles,
    marks: &mut Vec<Mark>,
    tree: &mut Tree,
    state: &mut Presentation,
    floats: &mut crate::icons::FloatMarks,
    location: &str,
    running: bool,
    grab: bool,
) -> (Out, bool) {
    let look = Look::new(styles);
    let mut out = Out::default();
    let visible = ui.presentation_visible();
    if visible {
        begin(tree, &mut out);
    }
    if state.cursor.is_none() {
        state.cursor = tree
            .rows
            .iter()
            .find(|r| matches!(r.kind, Kind::File | Kind::Folder { .. } | Kind::Retry))
            .map(|r| r.id);
    }
    if grab && state.find.is_some() {
        state.start();
    }
    let page = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("files-page"), &page, |ui| {
        state.find_frame(ui, styles, floats, tree);
        // reserve the bar's strip rather than painting it over early rows
        if state.find.is_some() {
            ui.container(
                Id::new("find-area"),
                &Style::row().size(Sizing::GROW, Sizing::Fixed(super::search::REVEAL_INSET)),
                |_| {},
            );
        }
        list(
            ui,
            &look,
            marks,
            tree,
            state,
            &mut out,
            location,
            grab && state.find.is_none(),
        );
    });
    let refresh = visible && tree.turn_ended(running);
    (out, refresh)
}

/// One row of the list; whether it was clicked.
fn line(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    row: &Row,
    cursor: bool,
    preview: bool,
    ranges: &[Range<usize>],
) -> bool {
    let left = space::S8 + f32::from(row.depth) * space::S16;
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::SMALL))
        .padding(Edges {
            left,
            right: space::S8,
            top: 0.0,
            bottom: 0.0,
        })
        .radius(radius::CONTROL)
        .align(Align::Start, Align::Center);
    if cursor {
        style = style.fill(ev_draw::color::Paint::indexed(slots::SELECTED));
    }
    let id = row.id;
    let git = badge(row.git);
    // only the status letter is colored, never the name
    let text = ink(&look.small, slot::TEXT_DIM);
    let draw = |ui: &mut Ui, marks: &mut Vec<Mark>| {
        match &row.kind {
            Kind::Folder { open } => {
                let chevron = if *open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                icons::declare(ui, marks, Id::new("c"), chevron, icon::SMALL, slots::FAINT);
                ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
                icons::declare(
                    ui,
                    marks,
                    Id::new("i"),
                    Icon::Folder,
                    icon::ROW,
                    slots::FAINT,
                );
            }
            Kind::File => {
                ui.spacer(Sizing::Fixed(icon::SMALL + space::S4), Sizing::Fixed(1.0));
                icons::declare(
                    ui,
                    marks,
                    Id::new("i"),
                    Icon::FileText,
                    icon::ROW,
                    slots::FAINT,
                );
            }
            Kind::Note | Kind::Retry => {
                ui.spacer(Sizing::Fixed(icon::SMALL + space::S4), Sizing::Fixed(1.0));
                icons::declare(
                    ui,
                    marks,
                    Id::new("i"),
                    Icon::CircleAlert,
                    icon::ROW,
                    slots::FAINT,
                );
            }
        }
        ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
        ui.label_marked(
            Id::new("n"),
            &row.name,
            &text,
            ranges,
            &ev_draw::text::TextStyle {
                background: Some(ev_draw::color::Paint::indexed(if preview {
                    slots::MATCH_CURRENT
                } else {
                    slots::MATCH
                })),
                ..ink(
                    &look.small,
                    if preview {
                        slots::MATCH_CURRENT_TEXT
                    } else {
                        slot::TEXT
                    },
                )
            },
        );
        if let Some((badge, paint)) = git {
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
            ui.label(Id::new("g"), badge, &ink(&look.note, paint), false);
        }
    };
    if matches!(row.kind, Kind::Note) {
        ui.group(id, Role::None, &row.name, &style, |ui| draw(ui, marks));
        false
    } else {
        ui.clickable(id, Role::Button, &row.name, &style, |ui, _| draw(ui, marks))
            .clicked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(entries: &[(&str, bool, &str)], truncated: bool) -> Arc<DirectoryListing> {
        Arc::new(DirectoryListing {
            path: String::new(),
            entries: entries
                .iter()
                .map(|(name, directory, git)| FileEntry {
                    name: (*name).into(),
                    directory: *directory,
                    git_status: (*git).into(),
                })
                .collect(),
            truncated,
            git_deferred: false,
        })
    }

    fn names(tree: &Tree) -> Vec<String> {
        tree.rows
            .iter()
            .map(|r| format!("{}{}", " ".repeat(r.depth as usize), r.name))
            .collect()
    }

    #[test]
    fn folders_load_when_opened_and_nest_their_rows() {
        let mut tree = Tree::default();
        tree.set_listing(
            "",
            Ok(listing(&[("src", true, ""), ("a.md", false, "M")], false)),
        );
        tree.build();
        assert_eq!(names(&tree), ["src", "a.md"]);
        assert_eq!(tree.rows[1].git, "M");
        // opening asks for the listing once and shows "Loading..."
        let mut out = Out::default();
        tree.activate(0, &mut out);
        assert_eq!(out.load, ["src"]);
        tree.build();
        assert_eq!(names(&tree), ["src", " Loading...", "a.md"]);
        tree.set_listing("src", Ok(listing(&[("main.rs", false, "?")], false)));
        tree.build();
        assert_eq!(names(&tree), ["src", " main.rs", "a.md"]);
        assert_eq!(tree.rows[1].path, "src/main.rs");
        // closing and opening again does not ask again
        let mut out = Out::default();
        tree.activate(0, &mut out);
        tree.build();
        assert_eq!(names(&tree), ["src", "a.md"]);
        tree.activate(0, &mut out);
        assert_eq!(out.load.len(), 0);
    }

    #[test]
    fn a_failed_folder_says_why_and_a_click_retries() {
        let mut tree = Tree::default();
        tree.set_listing("", Err("denied".into()));
        tree.build();
        assert_eq!(names(&tree), ["denied - click to retry"]);
        let mut out = Out::default();
        tree.activate(0, &mut out);
        assert_eq!(out.load, [""]);
        tree.set_listing("", Ok(listing(&[], false)));
        tree.build();
        assert_eq!(names(&tree), ["Empty folder"]);
    }

    #[test]
    fn a_cut_listing_says_so_and_a_file_is_reported() {
        let mut tree = Tree::default();
        tree.set_listing("", Ok(listing(&[("a", false, "")], true)));
        tree.build();
        assert_eq!(tree.rows.len(), 2);
        assert!(tree.rows[1].name.starts_with("Listing incomplete"));
        let mut out = Out::default();
        tree.activate(0, &mut out);
        assert_eq!(out.file.as_deref(), Some("a"));
    }

    #[test]
    fn refresh_selects_only_reachable_expanded_folders() {
        let mut tree = Tree::default();
        tree.set_listing(
            "",
            Ok(listing(
                &[("vendor", true, ""), ("visible", true, "")],
                false,
            )),
        );
        let children: Vec<_> = (0..80).map(|i| format!("child{i:02}")).collect();
        let entries: Vec<_> = children
            .iter()
            .map(|name| (name.as_str(), true, ""))
            .collect();
        tree.set_listing("vendor", Ok(listing(&entries, false)));
        for name in children {
            let path = join("vendor", &name);
            tree.set_listing(&path, Ok(listing(&[], false)));
            tree.open.insert(path);
        }
        tree.set_listing("visible", Ok(listing(&[], false)));
        tree.open.insert("visible".into());
        assert_eq!(tree.visible(), ["", "visible"]);

        // Truncation can hide an expanded directory without retiring its cache.
        tree.open.insert("vendor".into());
        tree.set_listing("", Ok(listing(&[("visible", true, "")], true)));
        assert!(tree.dirs.contains_key("vendor"));
        assert_eq!(tree.visible(), ["", "visible"]);
    }

    #[test]
    fn refresh_skips_an_expanded_sibling_beyond_the_row_limit() {
        let mut tree = Tree::default();
        tree.set_listing(
            "",
            Ok(listing(&[("large", true, ""), ("later", true, "")], false)),
        );
        let names: Vec<_> = (0..ROW_LIMIT).map(|i| format!("file{i}")).collect();
        let entries: Vec<_> = names
            .iter()
            .map(|name| (name.as_str(), false, ""))
            .collect();
        tree.set_listing("large", Ok(listing(&entries, false)));
        tree.set_listing("later", Ok(listing(&[], false)));
        tree.open.extend(["large".into(), "later".into()]);
        assert_eq!(tree.visible(), ["", "large"]);
    }

    #[test]
    fn picker_candidates_skip_four_deferred_cached_folders_ahead_of_new_work() {
        let mut tree = Tree::default();
        let cached = ["a", "b", "c", "d"];
        let entries: Vec<_> = cached
            .into_iter()
            .chain(["new"])
            .map(|path| (path, true, ""))
            .collect();
        tree.set_listing("", Ok(listing(&entries, false)));
        for path in cached {
            tree.set_listing(path, Ok(listing(&[("cached.txt", false, "")], false)));
            tree.ask(path, true).unwrap();
            tree.defer_retry(path);
        }

        let (files, candidates, partial) = tree.picker_paths(true);
        assert_eq!(
            files,
            [
                "a/cached.txt",
                "b/cached.txt",
                "c/cached.txt",
                "d/cached.txt"
            ]
        );
        assert_eq!(candidates, ["new"]);
        assert!(!partial);
    }

    #[test]
    fn a_truncated_parent_hides_but_does_not_retire_omitted_children() {
        let mut tree = Tree::default();
        let root = listing(&[("old", true, ""), ("older", true, "")], false);
        let cut = listing(&[("older", true, "")], true);
        tree.set_listing("", Ok(Arc::clone(&root)));
        let (first, _) = tree.ask("old", false).unwrap();
        tree.set_listing("", Ok(Arc::clone(&cut)));
        assert_eq!(
            tree.picker_paths(true),
            (vec![], vec!["older".into()], true)
        );
        assert_eq!(
            tree.listed(
                "old",
                first,
                None,
                Ok(listing(&[("gone.rs", false, "")], false))
            ),
            Listed::Applied
        );
        tree.set_listing("", Ok(Arc::clone(&root)));
        assert_eq!(tree.picker_paths(true).0, ["old/gone.rs"]);

        let (late, _) = tree.ask("old", true).unwrap();
        let (sibling, _) = tree.ask("older", false).unwrap();
        tree.set_listing("", Ok(cut));
        tree.set_listing("", Ok(listing(&[("older", true, "")], false)));
        tree.set_listing("", Ok(root));
        assert_eq!(
            tree.listed("old", late, None, Ok(listing(&[], false))),
            Listed::Stale
        );
        assert_eq!(
            tree.listed("older", sibling, None, Ok(listing(&[], false))),
            Listed::Applied
        );
        assert_eq!(tree.picker_paths(true), (vec![], vec!["old".into()], false));

        let (replaced, _) = tree.ask("old", false).unwrap();
        tree.set_listing("", Ok(listing(&[("old", false, "")], true)));
        assert_eq!(
            tree.listed("old", replaced, None, Ok(listing(&[], false))),
            Listed::Stale
        );
    }

    #[test]
    fn a_deferred_status_decorates_the_names() {
        let mut tree = Tree::default();
        let mut l = (*listing(&[("a", false, "")], false)).clone();
        l.git_deferred = true;
        tree.set_listing("", Ok(Arc::new(l)));
        assert!(tree.wants_status(""));
        let status = ev_live::DirectoryStatus {
            path: String::new(),
            entries: [("a".to_owned(), "D".to_owned())].into_iter().collect(),
        };
        tree.set_status("", &status);
        tree.build();
        assert_eq!(tree.rows[0].git, "D");
    }

    #[test]
    fn refreshes_coalesce_and_a_failed_old_read_keeps_the_last_listing() {
        let mut tree = Tree::default();
        let (old, _) = tree.ask("", false).unwrap();
        assert_eq!(
            tree.listed("", old, None, Ok(listing(&[("old", false, "")], false))),
            Listed::Applied
        );
        let (in_flight, _) = tree.ask("", true).unwrap();
        for _ in 0..10 {
            assert!(tree.ask("", true).is_none());
        }
        assert!(tree.ask("", false).is_none());
        let (other, _) = tree.ask("src", false).unwrap();
        assert_eq!(
            tree.listed("src", other, None, Ok(listing(&[], false))),
            Listed::Applied
        );
        assert_eq!(
            tree.listed("", in_flight, None, Err("timed out".into())),
            Listed::Refresh
        );
        tree.build();
        assert_eq!(names(&tree), ["old"]);
        let (latest, _) = tree.ask("", false).unwrap();
        assert_eq!(
            tree.listed(
                "",
                in_flight,
                None,
                Ok(listing(&[("stale", false, "")], false))
            ),
            Listed::Stale
        );
        assert_eq!(
            tree.listed("", latest, None, Ok(listing(&[("new", false, "")], false))),
            Listed::Applied
        );
        tree.build();
        assert_eq!(names(&tree), ["new"]);
    }

    #[test]
    fn a_joined_refresh_only_reruns_if_it_missed_dispatch() {
        let mut tree = Tree::default();
        let (ticket, generation) = tree.ask("", false).unwrap();
        assert!(tree.ask("", true).is_none());
        let dispatched = generation.load(Ordering::Relaxed);
        let answer = listing(&[("first", false, "")], false);
        assert_eq!(
            tree.listed("", ticket, Some(dispatched), Ok(answer)),
            Listed::Applied
        );

        let (ticket, generation) = tree.ask("", true).unwrap();
        let dispatched = generation.load(Ordering::Relaxed);
        let queued_answer = listing(&[("superseded", false, "")], false);
        assert!(tree.ask("", true).is_none());
        assert_eq!(
            tree.listed("", ticket, Some(dispatched), Ok(queued_answer)),
            Listed::Refresh
        );
        tree.build();
        assert_eq!(names(&tree), ["first"]);
    }

    #[test]
    fn plain_asks_do_not_schedule_a_follow_up() {
        let mut tree = Tree::default();
        let (ticket, _) = tree.ask("", false).unwrap();
        assert!(tree.ask("", false).is_none());
        assert_eq!(
            tree.listed("", ticket, None, Ok(listing(&[], false))),
            Listed::Applied
        );
    }

    #[test]
    fn a_superseded_route_retires_its_ticket_once_without_painting() {
        let mut tree = Tree::default();
        let (shown, _) = tree.ask("", false).unwrap();
        assert_eq!(
            tree.listed("", shown, None, Ok(listing(&[("shown", false, "")], false))),
            Listed::Applied
        );
        let (old, _) = tree.ask("", false).unwrap();
        assert!(tree.ask("", false).is_none()); // ordinary join
        assert!(tree.ask("", true).is_none()); // latest refresh folds in
        assert!(tree.discard_request("", old));
        assert!(!tree.discard_request("", old));
        tree.build();
        assert_eq!(names(&tree), ["shown"]);
        let (replacement, _) = tree.ask("", false).unwrap();
        assert!(!tree.discard_request("", old));
        assert_eq!(
            tree.listed(
                "",
                replacement,
                None,
                Ok(listing(&[("replacement", false, "")], false))
            ),
            Listed::Applied
        );
        tree.build();
        assert_eq!(names(&tree), ["replacement"]);
    }

    #[test]
    fn a_discarded_tree_cannot_complete_or_schedule_a_read_for_its_replacement() {
        let stale = {
            let mut tree = Tree::default();
            let (old, _) = tree.ask("", false).unwrap();
            assert!(tree.ask("", true).is_none());
            old
        };
        let mut tree = Tree::default();
        let (latest, _) = tree.ask("", false).unwrap();
        assert!(tree.ask("", true).is_none());
        assert_eq!(
            tree.listed("", stale, None, Err("old tree".into())),
            Listed::Stale
        );
        assert!(tree.ask("", false).is_none());
        assert_eq!(
            tree.listed("", latest, None, Ok(listing(&[], false))),
            Listed::Refresh
        );
    }

    #[test]
    fn a_status_is_kept_only_for_the_listing_it_followed() {
        let mut tree = Tree::default();
        let mut l = (*listing(&[("a", false, "")], false)).clone();
        l.git_deferred = true;
        let l = Arc::new(l);
        let (first, _) = tree.ask("", false).unwrap();
        assert_eq!(
            tree.listed("", first, None, Ok(Arc::clone(&l))),
            Listed::Applied
        );
        let (second, _) = tree.ask("", true).unwrap();
        let status = |letter: &str| ev_live::DirectoryStatus {
            path: String::new(),
            entries: [("a".to_owned(), letter.to_owned())].into_iter().collect(),
        };
        // A new names request does not retire metadata for what's displayed.
        assert!(tree.ask("", true).is_none());
        tree.statused("", first, &status("D"));
        tree.build();
        assert_eq!(tree.rows[0].git, "D");
        assert_eq!(
            tree.listed("", second, None, Err("old read".into())),
            Listed::Refresh
        );
        assert_eq!(tree.rows[0].git, "D");
        let (second, _) = tree.ask("", false).unwrap();
        assert_eq!(tree.listed("", second, None, Ok(l)), Listed::Applied);
        // After replacement, the old listing's status no longer applies.
        tree.statused("", first, &status("U"));
        tree.build();
        assert_eq!(tree.rows[0].git, "");
        tree.statused("", second, &status("M"));
        tree.build();
        assert_eq!(tree.rows[0].git, "M");
    }

    #[test]
    fn badges_follow_the_old_colors() {
        assert_eq!(badge("M").map(|b| b.0), Some("M"));
        assert_eq!(badge("U").map(|b| b.1), Some(slots::FAILED));
        assert_eq!(badge("x"), None);
    }
}
