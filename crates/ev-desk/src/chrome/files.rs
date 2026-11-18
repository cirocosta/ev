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

use std::sync::Arc;

use ev_live::DirectoryListing;
use ev_protocol::FileEntry;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Truncate, Ui, slot};
use rustc_hash::{FxHashMap, FxHashSet};

use super::details::{Look, ink};
use crate::icons::{self, Icon, Mark};
use crate::theme::{height, icon, radius, slots, space};

/// The rows the tab declares before it says the list is cut.
const ROW_LIMIT: usize = 2000;
const ROW_GAP: f32 = space::S4;

/// One folder's state.
enum Dir {
    Loading,
    Failed(String),
    Loaded {
        entries: Arc<DirectoryListing>,
        /// Git status by name, from `file_status` when the listing had
        /// none.
        status: FxHashMap<String, String>,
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
    /// The last ticket given to a request, and the last given for each
    /// folder: an answer for an older one is not the folder's.
    tickets: u64,
    asked: FxHashMap<String, u64>,
    /// The ticket of the listing each folder shows.
    listed_from: FxHashMap<String, u64>,
    /// The row the keyboard is on.
    cursor: usize,
}

/// What the reader did in the tab.
#[derive(Default)]
pub struct Out {
    /// Folders to list: the data plane is asked for each.
    pub load: Vec<String>,
    /// A file was chosen: its path from the workspace.
    pub file: Option<String>,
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
    /// Numbers a request to list `path`. Only the answer to the latest
    /// request of a folder counts: two requests can be answered out of
    /// order, and the older answer must not replace the newer.
    pub fn ask(&mut self, path: &str) -> u64 {
        self.tickets += 1;
        self.asked.insert(path.to_owned(), self.tickets);
        self.tickets
    }

    /// The answer to request `ticket` for the listing of `path`; `false`
    /// when a newer request of the folder was made, which leaves the tree
    /// as it is.
    pub fn listed(
        &mut self,
        path: &str,
        ticket: u64,
        answer: Result<Arc<DirectoryListing>, String>,
    ) -> bool {
        if self.asked.get(path).is_some_and(|latest| ticket < *latest) {
            return false;
        }
        self.listed_from.insert(path.to_owned(), ticket);
        self.set_listing(path, answer);
        true
    }

    /// The git status that followed the listing `ticket` of `path`: it is
    /// kept only while that listing is the one shown, since a newer
    /// listing asks for its own status.
    pub fn statused(&mut self, path: &str, ticket: u64, status: &ev_live::DirectoryStatus) {
        if self.listed_from.get(path) == Some(&ticket) {
            self.set_status(path, status);
        }
    }

    /// The listing `path` came back with, or why it did not.
    pub fn set_listing(&mut self, path: &str, answer: Result<Arc<DirectoryListing>, String>) {
        let dir = match answer {
            Ok(listing) => Dir::Loaded {
                entries: listing,
                status: FxHashMap::default(),
            },
            Err(why) => Dir::Failed(why),
        };
        self.dirs.insert(path.to_owned(), dir);
        self.dirty = true;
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

    /// Every file of the folders listed so far, by path from the
    /// workspace, in order: what the palette searches. Folders that were
    /// never listed contribute nothing.
    pub fn known_files(&self) -> Vec<String> {
        let mut files = Vec::new();
        for (path, dir) in &self.dirs {
            if let Dir::Loaded { entries, .. } = dir {
                files.extend(
                    entries
                        .entries
                        .iter()
                        .filter(|e| !e.directory)
                        .map(|e| join(path, &e.name)),
                );
            }
        }
        files.sort();
        files
    }

    /// The folders that were listed and have folders in them that were
    /// never asked for: the palette lists those too.
    pub fn unasked_folders(&self) -> Vec<String> {
        let mut folders = Vec::new();
        for (path, dir) in &self.dirs {
            if let Dir::Loaded { entries, .. } = dir {
                for entry in entries.entries.iter().filter(|e| e.directory) {
                    let child = join(path, &entry.name);
                    if entry.name != ".git" && !self.asked.contains_key(&child) {
                        folders.push(child);
                    }
                }
            }
        }
        folders.sort();
        folders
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

    /// The folders to list again: the root and the open ones, when the
    /// tree has been shown; none before, since showing it asks.
    pub fn visible_if_started(&self) -> Vec<String> {
        if self.started {
            self.visible()
        } else {
            Vec::new()
        }
    }

    /// The folders that show: the root and the open ones. A Refresh asks
    /// for them again, keeping what is on screen until they answer.
    pub fn visible(&self) -> Vec<String> {
        let mut paths = vec![String::new()];
        paths.extend(
            self.open
                .iter()
                .filter(|p| self.dirs.contains_key(*p))
                .cloned(),
        );
        paths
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
            Some(Dir::Loaded { entries, status }) => {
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
            Kind::File => out.file = Some(row.path),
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
        tree.dirs.insert(String::new(), Dir::Loading);
        out.load.push(String::new());
        tree.dirty = true;
    }
    if tree.dirty {
        tree.build();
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

impl Tree {
    /// Applies the keys: the cursor moves within the rows, and a row the
    /// reader opened or closed is activated as a click would.
    fn key(&mut self, keys: &Keys, out: &mut Out) -> bool {
        let last = self.rows.len().saturating_sub(1);
        let before = self.cursor;
        if keys.home {
            self.cursor = 0;
        }
        if keys.end {
            self.cursor = last;
        }
        self.cursor = self.cursor.saturating_add_signed(keys.step).min(last);
        let Some(row) = self.rows.get(self.cursor) else {
            return false;
        };
        let wants = match row.kind {
            Kind::Folder { open: true } => keys.close,
            Kind::Folder { open: false } | Kind::File | Kind::Retry => keys.open,
            Kind::Note => false,
        };
        if wants {
            self.activate(self.cursor, out);
        }
        wants || keys.home || keys.end || self.cursor != before
    }
}

/// The rows in a scroll area as wide as the page, under the location line,
/// in the reading column. The first mark they declared and the node that
/// clips the marks go to `out`.
fn list(
    ui: &mut Ui,
    look: &Look,
    marks: &mut Vec<Mark>,
    tree: &mut Tree,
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
    let pressed = keys(ui, viewport);
    if tree.key(&pressed, out) {
        ui.request_frame();
        // the cursor row stays in view
        let top = space::S24
            + height::CONTROL
            + ROW_GAP
            + f32::from(u16::try_from(tree.cursor).unwrap_or(u16::MAX)) * (height::SMALL + ROW_GAP);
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
            for (at, row) in tree.rows.iter().enumerate() {
                if line(ui, look, marks, row, focused && at == tree.cursor) {
                    chosen = Some(at);
                }
            }
            if let Some(at) = chosen {
                clicked = true;
                tree.cursor = at;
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
pub fn view(
    ui: &mut Ui,
    styles: &crate::theme::Styles,
    marks: &mut Vec<Mark>,
    tree: &mut Tree,
    location: &str,
    running: bool,
    grab: bool,
) -> (Out, bool) {
    let look = Look::new(styles);
    let mut out = Out::default();
    begin(tree, &mut out);
    let page = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("files-page"), &page, |ui| {
        list(ui, &look, marks, tree, &mut out, location, grab);
    });
    let refresh = tree.turn_ended(running);
    (out, refresh)
}

/// One row of the list; whether it was clicked.
fn line(ui: &mut Ui, look: &Look, marks: &mut Vec<Mark>, row: &Row, cursor: bool) -> bool {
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
        ui.label_truncating(Id::new("n"), &row.name, &text, Truncate::End);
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
    fn an_older_answer_does_not_replace_a_newer_one() {
        let mut tree = Tree::default();
        let (first, second) = (tree.ask(""), tree.ask(""));
        assert!(tree.listed("", second, Ok(listing(&[("new", false, "")], false))));
        // the first request is answered late, with a failure and then
        // with an older listing
        assert!(!tree.listed("", first, Err("timed out".into())));
        assert!(!tree.listed("", first, Ok(listing(&[("old", false, "")], false))));
        tree.build();
        assert_eq!(names(&tree), ["new"]);
        // another folder's tickets are its own
        let other = tree.ask("src");
        assert!(tree.listed("src", other, Ok(listing(&[], false))));
    }

    #[test]
    fn a_status_is_kept_only_for_the_listing_it_followed() {
        let mut tree = Tree::default();
        let mut l = (*listing(&[("a", false, "")], false)).clone();
        l.git_deferred = true;
        let l = Arc::new(l);
        let first = tree.ask("");
        assert!(tree.listed("", first, Ok(Arc::clone(&l))));
        let second = tree.ask("");
        assert!(tree.listed("", second, Ok(l)));
        let status = |letter: &str| ev_live::DirectoryStatus {
            path: String::new(),
            entries: [("a".to_owned(), letter.to_owned())].into_iter().collect(),
        };
        // the older listing's status comes after the newer listing
        tree.statused("", first, &status("D"));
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
