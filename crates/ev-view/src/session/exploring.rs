//! Lazy, bounded workspace listings owned by this session, never by child refs.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use super::{Key, SessionView};
use crate::{
    cards,
    icons::{self, Icon},
    inspector,
    summary::ReadActivity,
    theme,
};
use ev_gui::{
    AnyElement, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, ParentElement, Styled,
    UniformListScrollHandle, div, prelude::*, px, uniform_list,
};
use ev_protocol::{DirectoryListing, DirectoryStatus};

#[cfg(feature = "perf")]
pub(crate) mod perf;
#[cfg(feature = "perf")]
pub(crate) mod preview;

const CACHE_LIMIT: usize = 128;
const LOAD_LIMIT: usize = 8;
// bound row allocation for frames and keyboard events, not just network work.
const ROW_LIMIT: usize = 16_384;

pub(super) struct Explorer {
    pub files: bool,
    pub(super) origin: Option<super::files::Target>,
    pub(super) generation: u64,
    in_flight: usize,
    expanded: HashSet<String>,
    cache: HashMap<String, Result<DirectoryListing, String>>,
    // listings from before a refresh: shown until their reload lands.
    stale: HashSet<String>,
    loading: HashSet<String>,
    // folders listed without git status, waiting for it in order.
    status_queue: VecDeque<String>,
    statuses_in_flight: usize,
    selected: Option<String>,
    pub(super) notice: Option<String>,
    pub(super) menu: Option<super::entry_actions::Menu>,
    pub(super) focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// Bumped by every change to what the rows show.
    version: u64,
    /// The rows last built, and the version they show: a scroll frame
    /// of a large tree reuses them.
    shown: RefCell<Option<(u64, Rc<Vec<Row>>)>>,
}

#[derive(Clone, PartialEq)]
struct Row {
    path: String,
    name: String,
    depth: usize,
    directory: bool,
    /// An expanded folder.
    open: bool,
    feedback: bool,
    git_status: Option<GitStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GitStatus {
    Modified,
    Added,
    Deleted,
    Conflict,
    Untracked,
}

impl GitStatus {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "M" => Some(Self::Modified),
            "A" => Some(Self::Added),
            "D" => Some(Self::Deleted),
            "U" => Some(Self::Conflict),
            "?" => Some(Self::Untracked),
            _ => None,
        }
    }

    fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Conflict => "U",
            Self::Untracked => "?",
        }
    }

    fn label(self, directory: bool) -> &'static str {
        match (self, directory) {
            (Self::Modified, false) => "modified",
            (Self::Added, false) => "added",
            (Self::Deleted, false) => "deleted",
            (Self::Conflict, false) => "conflicted",
            (Self::Untracked, false) => "untracked",
            (Self::Modified, true) => "changed files inside",
            (Self::Added, true) => "added files inside",
            (Self::Deleted, true) => "deleted files inside",
            (Self::Conflict, true) => "conflicts inside",
            (Self::Untracked, true) => "untracked files inside",
        }
    }

    fn color(self) -> ev_gui::Rgba {
        match self {
            Self::Modified => theme::accent(),
            Self::Added | Self::Untracked => theme::added(),
            Self::Deleted => theme::removed(),
            Self::Conflict => theme::danger(),
        }
    }
}

impl Row {
    fn selection(&self) -> String {
        if self.feedback {
            format!("{}/", self.path)
        } else {
            self.path.clone()
        }
    }

    fn is_selected(&self, selection: Option<&str>) -> bool {
        let selection = if self.feedback {
            selection.and_then(|s| s.strip_suffix('/'))
        } else {
            selection
        };
        selection == Some(self.path.as_str())
    }
}

pub(super) struct Hint(pub(super) String);

impl ev_gui::Render for Hint {
    fn render(&mut self, _: &mut ev_gui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(440.))
            .p_2()
            .rounded_sm()
            .bg(theme::raised())
            .text_xs()
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

struct FileHint {
    path: String,
    status: Option<GitStatus>,
    directory: bool,
    read: Option<ReadActivity>,
}

impl ev_gui::Render for FileHint {
    fn render(&mut self, _: &mut ev_gui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "explorer-file-tooltip".into())
            .max_w(px(440.))
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .text_xs()
            .text_color(theme::text())
            .child(self.path.clone())
            .children(self.read.map(|read| {
                div()
                    .mt_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .text_color(theme::file_read(read.count))
                            .child(read_count(read.count)),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_color(theme::muted())
                            .child(read_location(read)),
                    )
            }))
            .children(self.status.map(|status| {
                div()
                    .mt_1()
                    .text_color(theme::muted())
                    .child(format!("Git: {}", status.label(self.directory)))
            }))
    }
}

fn read_count(count: usize) -> String {
    if count == 1 {
        "Read once this session".into()
    } else {
        format!("Read {count} times this session")
    }
}

fn read_location(read: ReadActivity) -> String {
    let turn = format!("Last read in turn {}", read.turn);
    match read.lines {
        Some((start, end)) if start == end => format!("{turn} · line {start}"),
        Some((start, end)) => format!("{turn} · lines {start}–{end}"),
        None => turn,
    }
}

impl Explorer {
    pub fn new(cx: &mut Context<SessionView>) -> Self {
        Self {
            files: false,
            origin: None,
            generation: 0,
            in_flight: 0,
            expanded: HashSet::new(),
            cache: HashMap::new(),
            stale: HashSet::new(),
            loading: HashSet::new(),
            status_queue: VecDeque::new(),
            statuses_in_flight: 0,
            selected: None,
            notice: None,
            menu: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            version: 0,
            shown: RefCell::new(None),
        }
    }

    /// Notes a change to what the rows show.
    fn changed(&mut self) {
        self.version += 1;
    }

    /// The rows, built again only after [`Explorer::changed`].
    fn shown_rows(&self) -> Rc<Vec<Row>> {
        let mut shown = self.shown.borrow_mut();
        if let Some((version, rows)) = shown.as_ref()
            && *version == self.version
        {
            debug_assert!(**rows == self.rows(), "explorer rows changed unnoted");
            return rows.clone();
        }
        let rows = Rc::new(self.rows());
        *shown = Some((self.version, rows.clone()));
        rows
    }

    fn begin(&mut self, path: &str) -> Option<u64> {
        let cached = self.cache.contains_key(path);
        if (cached && !self.stale.contains(path)) || self.loading.contains(path) {
            return None;
        }
        if self.in_flight >= LOAD_LIMIT {
            self.notice = Some("Eight folders are loading. Retry when they finish.".into());
            return None;
        }
        if !cached && self.cache.len() + self.loading.len() >= CACHE_LIMIT {
            self.notice = Some("128 folders cached. Refresh to explore more folders.".into());
            return None;
        }
        self.notice = None;
        self.in_flight += 1;
        self.loading.insert(path.into());
        self.changed();
        Some(self.generation)
    }

    fn finish(
        &mut self,
        path: String,
        generation: u64,
        mut result: Result<DirectoryListing, String>,
    ) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if generation != self.generation {
            return;
        }
        self.changed();
        self.loading.remove(&path);
        self.stale.remove(&path);
        if let Ok(list) = &mut result
            && list.git_deferred
        {
            // the previous badges stay until the folder's status lands.
            if let Some(Ok(old)) = self.cache.get(&path) {
                carry_git_status(old, list);
            }
            if !self.status_queue.contains(&path) {
                self.status_queue.push_back(path.clone());
            }
        }
        self.cache.insert(path, result);
    }

    fn begin_status(&mut self) -> Option<(String, u64)> {
        if self.statuses_in_flight >= LOAD_LIMIT {
            return None;
        }
        let path = self.status_queue.pop_front()?;
        self.statuses_in_flight += 1;
        Some((path, self.generation))
    }

    // a failed status keeps the badges the folder shows.
    fn finish_status(
        &mut self,
        path: &str,
        generation: u64,
        result: Result<DirectoryStatus, String>,
    ) {
        self.statuses_in_flight = self.statuses_in_flight.saturating_sub(1);
        if generation != self.generation {
            return;
        }
        let (Ok(mut status), Some(Ok(list))) = (result, self.cache.get_mut(path)) else {
            return;
        };
        self.version += 1;
        for entry in &mut list.entries {
            entry.git_status = status.entries.remove(&entry.name).unwrap_or_default();
        }
    }

    // keeps the old rows on screen until each folder's reload lands, so a
    // refresh does not blank the tree; reloads follow `expanded`.
    fn refresh(&mut self) {
        self.menu = None;
        self.generation += 1;
        self.changed();
        self.stale = self.cache.keys().cloned().collect();
        self.loading.clear();
        self.status_queue.clear();
        self.notice = None;
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        self.append("", 0, &mut rows);
        if rows.len() > ROW_LIMIT {
            rows.truncate(ROW_LIMIT);
            rows.push(Row {
                path: String::new(),
                name: "Explorer row limit (16384). Collapse folders to see more.".into(),
                depth: 0,
                directory: false,
                open: false,
                feedback: true,
                git_status: None,
            });
        }
        rows
    }

    fn feedback(&self, path: &str) -> Option<String> {
        if self.loading.contains(path) && !self.cache.contains_key(path) {
            return Some("Loading...".into());
        }
        match self.cache.get(path) {
            Some(Err(error)) => Some(format!("{error} - click to retry")),
            Some(Ok(list)) if list.entries.is_empty() => Some(if list.truncated {
                "No ordinary files in scanned subset (listing incomplete)".into()
            } else {
                "Empty folder".into()
            }),
            None => Some("Click to load folder".into()),
            _ => None,
        }
    }

    fn append(&self, path: &str, depth: usize, rows: &mut Vec<Row>) {
        if let Some(name) = self.feedback(path) {
            rows.push(Row {
                path: path.into(),
                name,
                depth,
                directory: true,
                open: false,
                feedback: true,
                git_status: None,
            });
            return;
        }
        let Some(Ok(list)) = self.cache.get(path) else {
            return;
        };
        for entry in &list.entries {
            if rows.len() > ROW_LIMIT {
                return;
            }
            let child = if path.is_empty() {
                entry.name.clone()
            } else {
                format!("{path}/{}", entry.name)
            };
            let open = entry.directory && self.expanded.contains(&child);
            rows.push(Row {
                path: child.clone(),
                name: entry.name.clone(),
                depth,
                directory: entry.directory,
                open,
                feedback: false,
                git_status: GitStatus::parse(&entry.git_status),
            });
            if open {
                self.append(&child, depth + 1, rows);
            }
        }
        if list.truncated && rows.len() <= ROW_LIMIT {
            rows.push(Row {
                path: path.into(),
                name: "Listing incomplete (server limit). Refresh to rescan.".into(),
                depth,
                directory: true,
                open: false,
                feedback: true,
                git_status: None,
            });
        }
    }
}

fn carry_git_status(old: &DirectoryListing, list: &mut DirectoryListing) {
    let old: HashMap<&str, &str> = old
        .entries
        .iter()
        .filter(|entry| !entry.git_status.is_empty())
        .map(|entry| (entry.name.as_str(), entry.git_status.as_str()))
        .collect();
    if old.is_empty() {
        return;
    }
    for entry in &mut list.entries {
        if let Some(status) = old.get(entry.name.as_str()) {
            entry.git_status = (*status).into();
        }
    }
}

impl SessionView {
    /// Whether the explorer shows the root `target` names a file of.
    pub(super) fn explorer_matches(&self, target: &super::files::Target) -> bool {
        match &self.exploring.origin {
            Some(origin) => origin.same_root(target),
            None => {
                target.machine == self.machine
                    && target.session == self.id
                    && target.skill.is_none()
            }
        }
    }

    pub(super) fn refresh_explorer_client(
        &mut self,
        machine: &str,
        client: &ev_client::Client,
        cx: &mut Context<Self>,
    ) {
        let changed = match &mut self.exploring.origin {
            Some(origin) => origin.refresh_client(machine, client),
            None => self.machine == machine,
        };
        if changed {
            self.exploring.refresh();
            if self.exploring.files && crate::layout::Panes::inspector_width(cx) > 0. {
                self.load_expanded_directories(cx);
            }
        }
    }

    pub(super) fn set_explorer_origin(
        &mut self,
        origin: Option<super::files::Target>,
        cx: &mut Context<Self>,
    ) {
        let same = match (&self.exploring.origin, &origin) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same_root(b),
            _ => false,
        };
        if same {
            return;
        }
        self.exploring.origin = origin;
        self.exploring.refresh();
        self.exploring.cache.clear();
        self.exploring.stale.clear();
        self.exploring.expanded.clear();
        self.exploring.selected = None;
        self.exploring.scroll = UniformListScrollHandle::new();
        self.request_directory(String::new(), cx);
    }

    pub(super) fn reveal_explorer_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.exploring.selected = Some(path.to_owned());
        let mut parent = path;
        while let Some((directory, _)) = parent.rsplit_once('/') {
            self.exploring.expanded.insert(directory.to_owned());
            parent = directory;
        }
        self.load_expanded_directories(cx);
    }

    fn explorer_origin(&self) -> (ev_client::Client, String, Option<String>) {
        match &self.exploring.origin {
            Some(origin) => (
                origin.client.clone(),
                origin.session.clone(),
                origin.skill.clone(),
            ),
            None => (self.client.clone(), self.id.clone(), None),
        }
    }

    fn refresh_explorer(&mut self, cx: &mut Context<Self>) {
        self.exploring.refresh();
        self.request_directory(String::new(), cx);
    }

    /// Refreshes the open editor's Git baseline, and reloads the tree only
    /// while Files is on screen, after a turn ends or a file is saved.
    pub(super) fn refresh_visible_explorer(&mut self, cx: &mut Context<Self>) {
        self.refresh_file_git_head(cx);
        if self.exploring.files && crate::layout::Panes::inspector_width(cx) > 0. {
            self.refresh_explorer(cx);
        }
    }

    fn request_directory(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(generation) = self.exploring.begin(&path) else {
            return;
        };
        let (client, session, skill) = self.explorer_origin();
        cx.spawn(async move |this, cx| {
            let request_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    match skill {
                        Some(skill) => client.skill_files(&session, &skill, &request_path),
                        None => client.files(&session, &request_path),
                    }
                    .map_err(|error| error.to_string())
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.exploring.finish(path, generation, result);
                view.load_expanded_directories(cx);
                view.request_statuses(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn request_statuses(&mut self, cx: &mut Context<Self>) {
        while let Some((path, generation)) = self.exploring.begin_status() {
            let (client, session, skill) = self.explorer_origin();
            cx.spawn(async move |this, cx| {
                let request_path = path.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        match skill {
                            Some(skill) => {
                                client.skill_file_status(&session, &skill, &request_path)
                            }
                            None => client.file_status(&session, &request_path),
                        }
                        .map_err(|error| error.to_string())
                    })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.exploring.finish_status(&path, generation, result);
                    view.request_statuses(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn load_expanded_directories(&mut self, cx: &mut Context<Self>) {
        if !self.exploring.files {
            return;
        }
        self.request_directory(String::new(), cx);
        let paths: Vec<_> = self
            .exploring
            .shown_rows()
            .iter()
            .filter(|row| row.open)
            .map(|row| row.path.clone())
            .collect();
        for path in paths {
            self.request_directory(path, cx);
        }
    }

    pub(super) fn activate_explorer_entry(&mut self, path: &str, cx: &mut Context<Self>) {
        let row = self
            .exploring
            .shown_rows()
            .iter()
            .find(|row| !row.feedback && row.path == path)
            .cloned();
        if let Some(row) = row {
            self.explorer_activate(row, cx);
        }
    }

    fn explorer_activate(&mut self, row: Row, cx: &mut Context<Self>) {
        self.exploring.selected = Some(row.selection());
        if row.feedback {
            if !row.directory || self.exploring.loading.contains(&row.path) {
                return;
            }
            self.exploring.cache.remove(&row.path);
            self.exploring.stale.remove(&row.path);
            self.exploring.changed();
            self.request_directory(row.path, cx);
        } else if row.directory {
            self.exploring.changed();
            if !self.exploring.expanded.remove(&row.path) {
                self.exploring.expanded.insert(row.path.clone());
                self.request_directory(row.path, cx);
            }
        } else if let Some(origin) = self.exploring.origin.clone() {
            self.open_explorer_file(origin, row.path, cx);
        } else {
            self.open_file(Key::top(0, 0), &row.path, 1, cx);
        }
        cx.notify();
    }

    fn explorer_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.dismiss_entry_actions(cx) {
            cx.stop_propagation();
            return;
        }
        let rows = self.exploring.shown_rows();
        if rows.is_empty() {
            return;
        }
        let index = rows
            .iter()
            .position(|r| r.is_selected(self.exploring.selected.as_deref()))
            .unwrap_or(0);
        match event.keystroke.key.as_str() {
            "up" => self.exploring.selected = Some(rows[index.saturating_sub(1)].selection()),
            "down" => {
                self.exploring.selected = Some(rows[(index + 1).min(rows.len() - 1)].selection());
            }
            "enter" => self.explorer_activate(rows[index].clone(), cx),
            "right" if rows[index].directory => {
                self.exploring.changed();
                self.exploring.expanded.insert(rows[index].path.clone());
                self.request_directory(rows[index].path.clone(), cx);
            }
            "left" if rows[index].feedback => {
                self.exploring.selected = Some(rows[index].path.clone());
            }
            "left" => {
                self.exploring.changed();
                if !self.exploring.expanded.remove(&rows[index].path) {
                    self.exploring.selected = rows[index]
                        .path
                        .rsplit_once('/')
                        .map(|(parent, _)| parent.to_string());
                }
            }
            _ => return,
        }
        if let Some(index) = rows
            .iter()
            .position(|r| r.is_selected(self.exploring.selected.as_deref()))
        {
            self.exploring
                .scroll
                .scroll_to_item(index, ev_gui::ScrollStrategy::Top);
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn toggle_explorer(&mut self, window: &mut ev_gui::Window, cx: &mut Context<Self>) {
        if self.attaching.markup.is_some() {
            return;
        }
        if self.feed_search.is_some()
            && !self.file_focused()
            && !self.changing.open
            && self.draft.is_none()
        {
            self.leave_feed_search(cx);
            self.focus_box(window, cx);
            return;
        }
        if crate::layout::Panes::of(cx).inspector_open && self.exploring.files {
            crate::layout::Panes::toggle(cx);
            self.focus_box(window, cx);
        } else {
            self.show_files_tab(cx);
            self.exploring.focus.focus(window);
        }
        crate::layout::Panes::save(cx);
    }

    /// Shows the inspector's Files tab at the workspace root, as /files does.
    pub(crate) fn show_files_tab(&mut self, cx: &mut Context<Self>) {
        if !crate::layout::Panes::of(cx).inspector_open {
            crate::layout::Panes::toggle(cx);
        }
        let scoped = self.exploring.origin.is_some();
        self.exploring.files = true;
        self.set_explorer_origin(None, cx);
        if !scoped {
            self.refresh_explorer(cx);
        }
        cx.notify();
    }

    pub(super) fn inspector_shell(
        &self,
        body: AnyElement,
        view: &Entity<Self>,
        width: f32,
    ) -> AnyElement {
        // the tabs sit in the title bar row: the rest of it moves the window.
        let mut tabs = div().flex().flex_1().min_w_0().items_center().gap_3();
        for (label, files) in [("Files", true), ("Details", false)] {
            let view = view.clone();
            tabs = tabs.child(
                cards::clickable(label)
                    .debug_selector(move || format!("inspector-tab-{label}"))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_xs()
                    .text_color(if self.exploring.files == files {
                        theme::text()
                    } else {
                        theme::faint()
                    })
                    .hover(|s| s.bg(theme::hover()))
                    .on_click(move |_, window, cx| {
                        view.update(cx, |v, cx| {
                            v.exploring.files = files;
                            if files {
                                let scoped = v.exploring.origin.is_some();
                                v.set_explorer_origin(None, cx);
                                v.exploring.focus.focus(window);
                                if !scoped {
                                    v.refresh_explorer(cx);
                                }
                            }
                            cx.notify();
                        });
                    })
                    .child(label),
            );
        }
        div()
            .relative()
            .w(px(width))
            .h_full()
            .flex_none()
            .bg(theme::panel())
            .border_l_1()
            .border_color(theme::border())
            .child(
                cards::drag_region("inspector-bar")
                    .h(px(theme::BAR))
                    .flex_none()
                    .flex()
                    .items_center()
                    .pl_3()
                    .pr_6()
                    .gap_3()
                    .child(tabs)
                    .child(super::bar::inspector_toggle(true)),
            )
            // a box of definite size under the tabs: as a flex item, the
            // body's whole subtree would be measured again each frame.
            .child(
                div()
                    .absolute()
                    .top(px(theme::BAR))
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(body),
            )
            .child(cards::resize_edge(
                "inspector-handle",
                -3.,
                inspector::Resizing { from: width },
                crate::layout::Panes::reset,
            ))
            .into_any_element()
    }

    fn explorer_header(&self, view: &Entity<Self>) -> AnyElement {
        let refresh = view.clone();
        let root = view.clone();
        // a skill's folder sits deep in a skills tree, so the line names
        // the skill; the tooltip keeps the whole path.
        let (machine, root_path, root_label) = match &self.exploring.origin {
            Some(origin) => {
                let dir = origin.skill_dir().unwrap_or_default();
                let name = dir.rsplit('/').next().unwrap_or(dir);
                (
                    origin.machine.clone(),
                    dir.to_owned(),
                    Some(format!("{name} skill")),
                )
            }
            None => (
                self.machine.clone(),
                self.transcript.state.session.cwd.clone(),
                None,
            ),
        };
        let root_hint = format!("{machine}: {root_path}");
        let root_label =
            root_label.unwrap_or_else(|| inspector::workspace_path(&root_path, &root_path));
        div()
            .flex()
            .items_center()
            .px_3()
            .py_2()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(machine)
                    .child(
                        cards::clickable("explorer-root")
                            .debug_selector(|| "explorer-root".into())
                            .flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .text_color(theme::muted())
                            .tooltip(move |_, cx| cx.new(|_| Hint(root_hint.clone())).into())
                            .on_click(move |_, window, cx| {
                                root.update(cx, |v, cx| {
                                    v.exploring.focus.focus(window);
                                    v.exploring.selected = None;
                                    v.exploring
                                        .scroll
                                        .scroll_to_item(0, ev_gui::ScrollStrategy::Top);
                                    cx.notify();
                                });
                            })
                            .child(icons::icon(Icon::Folder, 12., theme::faint()))
                            .child(div().min_w_0().truncate().child(root_label)),
                    ),
            )
            .child(
                cards::clickable("explorer-refresh")
                    .text_xs()
                    .text_color(theme::muted())
                    .tooltip(|_, cx| {
                        cx.new(|_| Hint("Reload files and Git working-tree status".into()))
                            .into()
                    })
                    .child("Refresh")
                    .on_click(move |_, _, cx| {
                        refresh.update(cx, |v, cx| {
                            v.refresh_explorer(cx);
                            cx.notify();
                        });
                    }),
            )
            .into_any_element()
    }

    fn explorer_read(&self, row: &Row) -> Option<ReadActivity> {
        if self.exploring.origin.is_some() || row.directory || row.feedback {
            return None;
        }
        self.summary.reads.get(&row.path).copied()
    }

    pub(super) fn explorer_body(&self, view: &Entity<Self>) -> AnyElement {
        let rows = self.exploring.shown_rows();
        let selected = self
            .active_file_path()
            .map(str::to_owned)
            .or_else(|| self.exploring.selected.clone());
        let keyboard = self.exploring.selected.clone();
        let list_view = view.clone();
        let keys = view.clone();
        let list = uniform_list("workspace-tree", rows.len(), move |range, _, cx| {
            let session = list_view.read(cx);
            range
                .map(|index| {
                    let row = rows[index].clone();
                    let read = session.explorer_read(&row);
                    let open = row.open;
                    let selected = row.is_selected(selected.as_deref());
                    let keyboard = row.is_selected(keyboard.as_deref());
                    explorer_row(row, index, open, selected, keyboard, read, &list_view)
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(self.exploring.scroll.clone())
        .flex_1()
        .min_h_0()
        .px_2();
        div()
            .id("explorer")
            .track_focus(&self.exploring.focus)
            .on_key_down(move |e, _, cx| keys.update(cx, |v, cx| v.explorer_key(e, cx)))
            .size_full()
            .flex()
            .flex_col()
            .child(self.explorer_header(view))
            .children(self.exploring.notice.as_ref().map(|text| {
                div()
                    .px_3()
                    .pb_2()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(text.clone())
            }))
            .child(crate::cards::layer(list))
            .into_any_element()
    }
}

fn filename_color(status: Option<GitStatus>, read: Option<ReadActivity>) -> ev_gui::Rgba {
    match read {
        Some(read) => theme::file_read(read.count),
        None => status.map_or_else(theme::muted, GitStatus::color),
    }
}

fn explorer_row(
    row: Row,
    index: usize,
    open: bool,
    selected: bool,
    keyboard: bool,
    read: Option<ReadActivity>,
    view: &Entity<SessionView>,
) -> impl IntoElement + use<> {
    let click = row.clone();
    let context = row.clone();
    let menu_view = view.clone();
    let hint = if row.feedback {
        row.name.clone()
    } else {
        row.path
    };
    let (status, directory) = (row.git_status, row.directory);
    let color = filename_color(status, read);
    let view = view.clone();
    cards::row_button(ev_gui::ElementId::Name(format!("tree-{index}").into()), 26.)
        .debug_selector(move || format!("explorer-row-{index}"))
        .tooltip(move |_, cx| {
            cx.new(|_| FileHint {
                path: hint.clone(),
                status,
                directory,
                read,
            })
            .into()
        })
        .mx_0()
        .w_full()
        .pl(px(6.
            + f32::from(u16::try_from(row.depth).unwrap_or(u16::MAX))
                * 14.))
        .pr_2()
        .rounded_md()
        .text_size(px(12.))
        .border_1()
        .border_color(theme::panel())
        .when(keyboard, |s| s.border_color(theme::faint()))
        .when(selected, |s| s.bg(theme::selected()))
        .when(!row.feedback, |button| {
            button.on_mouse_down(ev_gui::MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                window.prevent_default();
                menu_view.update(cx, |v, cx| {
                    v.exploring.focus.focus(window);
                    v.show_entry_menu(
                        context.path.clone(),
                        context.directory,
                        context.open,
                        event.position,
                        cx,
                    );
                });
            })
        })
        .on_click(move |event, window, cx| {
            if !event.standard_click() {
                return;
            }
            view.update(cx, |v, cx| {
                v.exploring.focus.focus(window);
                v.explorer_activate(click.clone(), cx);
            });
        })
        // a folder's chevron, or the room it takes, in a 14 px column.
        .children(
            (row.directory && !row.feedback)
                .then(|| icons::icon(Icon::chevron(open), 11., theme::faint()).mr(px(3.))),
        )
        .child(
            icons::icon(
                if row.feedback && !row.directory {
                    Icon::CircleAlert
                } else if row.directory {
                    Icon::Folder
                } else {
                    Icon::FileText
                },
                13.,
                theme::faint(),
            )
            .when(!row.directory || row.feedback, |icon| icon.ml(px(14.))),
        )
        .child(
            div()
                .ml_1p5()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(color)
                .child(row.name),
        )
        .children(row.git_status.map(|status| {
            div()
                .debug_selector(move || format!("explorer-git-{index}"))
                .flex_none()
                .ml_2()
                .text_xs()
                .text_color(status.color())
                .child(status.badge())
        }))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ev_gui::{TestAppContext, VisualTestContext};
    use ev_protocol::FileEntry;

    fn activity(count: usize) -> ReadActivity {
        ReadActivity {
            count,
            turn: 4,
            lines: Some((80, 142)),
            seq: 0,
            completed: chrono::Utc::now().fixed_offset(),
        }
    }

    #[test]
    fn read_buckets_preserve_git_colors_and_details() {
        assert_eq!(filename_color(None, None), theme::muted());
        assert_eq!(
            filename_color(Some(GitStatus::Modified), None),
            theme::accent()
        );
        for count in [1, 2, 3, 4, 5, 8, 100] {
            assert_eq!(
                filename_color(Some(GitStatus::Modified), Some(activity(count))),
                theme::file_read(count)
            );
        }
        assert_ne!(theme::file_read(1), theme::file_read(2));
        assert_eq!(theme::file_read(2), theme::file_read(4));
        assert_ne!(theme::file_read(4), theme::file_read(5));
        assert_eq!(theme::file_read(5), theme::file_read(100));
        assert_eq!(GitStatus::Modified.color(), theme::accent());
        assert_eq!(read_count(1), "Read once this session");
        assert_eq!(read_count(8), "Read 8 times this session");
        assert_eq!(
            read_location(activity(8)),
            "Last read in turn 4 · lines 80–142"
        );
        let mut read = activity(1);
        read.lines = Some((80, 80));
        assert_eq!(read_location(read), "Last read in turn 4 · line 80");
        read.lines = None;
        assert_eq!(read_location(read), "Last read in turn 4");
    }

    #[ev_gui::test]
    fn read_tooltip_floats_without_moving_tree_rows(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, cx| {
            v.exploring.files = true;
            v.exploring.cache.insert(
                String::new(),
                Ok(listing(&[("read.md", false), ("unread.md", false)])),
            );
            v.exploring.selected = Some("read.md".into());
            v.summary.reads.insert("read.md".into(), activity(8));
            let row = v.exploring.rows()[0].clone();
            assert_eq!(v.explorer_read(&row).unwrap().count, 8);
            let mut directory = row.clone();
            directory.directory = true;
            assert!(v.explorer_read(&directory).is_none());
            directory.directory = false;
            directory.feedback = true;
            assert!(v.explorer_read(&directory).is_none());
            v.exploring.origin = Some(super::super::files::Target::for_explorer_test(v));
            assert!(
                v.explorer_read(&row).is_none(),
                "other explorer roots cannot inherit reads"
            );
            v.exploring.origin = None;
            cx.notify();
        });
        cx.run_until_parked();
        let before = [
            cx.debug_bounds("explorer-row-0").unwrap(),
            cx.debug_bounds("explorer-row-1").unwrap(),
        ];
        cx.simulate_mouse_move(before[0].center(), None, ev_gui::Modifiers::default());
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("explorer-file-tooltip").is_some(),
            "existing ev-gui tooltip should open"
        );
        assert_eq!(cx.debug_bounds("explorer-row-0").unwrap(), before[0]);
        assert_eq!(cx.debug_bounds("explorer-row-1").unwrap(), before[1]);
    }

    fn listing(entries: &[(&str, bool)]) -> DirectoryListing {
        DirectoryListing {
            path: String::new(),
            entries: entries
                .iter()
                .map(|(name, directory)| FileEntry {
                    name: (*name).into(),
                    directory: *directory,
                    git_status: String::new(),
                })
                .collect(),
            truncated: false,
            git_deferred: false,
        }
    }

    pub(crate) fn session(
        cx: &mut TestAppContext,
    ) -> (Entity<SessionView>, &mut VisualTestContext) {
        cx.add_window_view(|_, cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            SessionView::with_feed(
                "local".into(),
                "s".into(),
                ev_client::Client::new(
                    ev_client::Endpoint::Socket("/nonexistent/explorer-test.sock".into()),
                    "test",
                ),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        })
    }

    #[ev_gui::test]
    fn entry_menu_right_click_does_not_open_and_dismisses(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, cx| {
            v.exploring.files = true;
            v.exploring.cache.insert(
                String::new(),
                Ok(listing(&[("folder", true), ("note.txt", false)])),
            );
            cx.notify();
        });
        cx.run_until_parked();
        let row = cx.debug_bounds("explorer-row-0").unwrap();
        cx.simulate_mouse_down(
            row.center(),
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            row.center(),
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        assert!(cx.debug_bounds("entry-menu").is_some());
        view.read_with(cx, |v, cx| {
            assert!(!v.exploring.expanded.contains("folder"));
            assert!(v.file_tab(cx).is_none());
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("entry-menu").is_none());
        cx.simulate_mouse_down(
            row.center(),
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            row.center(),
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        let open = cx.debug_bounds("entry-open").unwrap();
        cx.simulate_click(open.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.exploring.expanded.contains("folder")));
        // open a fresh menu and dismiss it outside, without activating its row.
        cx.simulate_mouse_down(
            row.center(),
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            row.center(),
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        let header = cx.debug_bounds("inspector-tab-Details").unwrap();
        cx.simulate_click(header.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("entry-menu").is_none());
    }

    #[ev_gui::test]
    fn cmd_e_toggles_files_from_the_composer(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.update(|window, cx| {
            crate::shortcuts::init(cx);
            view.update(cx, |v, cx| {
                v.exploring.files = false;
                crate::layout::Panes::toggle(cx);
                window.focus(&ev_gui::Focusable::focus_handle(&v.editor, cx));
            });
        });
        for open in [true, false, true] {
            cx.simulate_keystrokes("cmd-e");
            cx.update(|window, cx| {
                let v = view.read(cx);
                assert_eq!(crate::layout::Panes::of(cx).inspector_open, open);
                assert!(v.exploring.files);
                if open {
                    assert!(v.exploring.focus.is_focused(window));
                } else {
                    assert!(ev_gui::Focusable::focus_handle(&v.editor, cx).is_focused(window));
                }
            });
        }
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.exploring.files = false;
                v.focus_box(window, cx);
                cx.notify();
            });
        });
        cx.simulate_keystrokes("cmd-e");
        view.read_with(cx, |v, cx| {
            assert!(crate::layout::Panes::of(cx).inspector_open);
            assert!(v.exploring.files);
        });
    }

    #[ev_gui::test]
    fn reconnect_retargets_skill_origin_and_rejects_old_listings(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, cx| {
            v.exploring.origin = Some(super::super::files::Target::for_explorer_test(v));
            v.exploring
                .cache
                .insert(String::new(), Ok(listing(&[("kept.md", false)])));
            v.exploring.selected = Some("kept.md".into());
            let old = v.exploring.generation;
            let replacement = ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/new/s".into()),
                "discovery",
            );
            v.refresh_machine_client("remote", &replacement, cx);
            let (client, session, skill) = v.explorer_origin();
            assert_eq!(client.endpoint(), replacement.endpoint());
            assert_eq!(client.id(), "test");
            assert_eq!(session, "delegated");
            assert_eq!(skill.as_deref(), Some("/skills/test/SKILL.md"));
            assert_eq!(v.exploring.selected.as_deref(), Some("kept.md"));
            v.exploring
                .finish(String::new(), old, Ok(listing(&[("stale.md", false)])));
            assert_eq!(v.exploring.rows()[0].name, "kept.md");
            let generation = v.exploring.generation;
            v.refresh_machine_client("remote", &replacement, cx);
            assert_eq!(v.exploring.generation, generation);
        });
    }

    #[ev_gui::test]
    fn scope_switch_rejects_old_listing_and_status_without_reusing_rows(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, cx| {
            let old = v.exploring.begin("").unwrap();
            v.exploring.expanded.insert("old".into());
            let target = super::super::files::Target::for_explorer_test(v);
            v.set_explorer_origin(Some(target), cx);
            assert!(v.exploring.cache.is_empty());
            assert!(v.exploring.expanded.is_empty());
            v.exploring
                .finish(String::new(), old, Ok(listing(&[("old", false)])));
            assert!(v.exploring.cache.is_empty());
            let generation = v.exploring.generation;
            v.exploring
                .cache
                .insert(String::new(), Ok(listing(&[("current", false)])));
            v.exploring.finish_status(
                "",
                old,
                Ok(DirectoryStatus {
                    path: String::new(),
                    entries: [("current".into(), "M".into())].into(),
                }),
            );
            assert_eq!(v.exploring.rows()[0].git_status, None);
            v.set_explorer_origin(None, cx);
            assert!(v.exploring.generation > generation);
            assert!(v.exploring.cache.is_empty());
        });
    }

    #[ev_gui::test]
    fn working_tree_badges_include_collapsed_directories(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, cx| {
            v.exploring.files = true;
            v.exploring.cache.insert(
                String::new(),
                Ok(serde_json::from_str(r#"{"path":"","entries":[{"name":"src","directory":true,"git_status":"M"},{"name":"new.rs","directory":false,"git_status":"?"},{"name":"clean.rs","directory":false}],"truncated":false}"#).unwrap()),
            );
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("explorer-git-0").is_some(),
            "collapsed ancestor has a Git badge"
        );
        assert!(
            cx.debug_bounds("explorer-git-1").is_some(),
            "untracked file has a Git badge"
        );
        assert!(
            cx.debug_bounds("explorer-git-2").is_none(),
            "clean file has no Git badge"
        );
        assert!(
            view.read_with(cx, |v, _| v.transcript.entries.is_empty()),
            "decorations do not create session edits"
        );
        let generation = view.read_with(cx, |v, _| v.exploring.generation);
        let bounds = cx.debug_bounds("inspector-tab-Details").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        let bounds = cx.debug_bounds("inspector-tab-Files").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |v, _| v.exploring.generation),
            generation + 1,
            "reopening Files reloads"
        );
    }

    #[ev_gui::test]
    fn live_turn_ends_reload_a_visible_explorer(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, cx| {
            let mut seq = 0;
            let mut send = |v: &mut SessionView, value: serde_json::Value| {
                let mut value = value;
                seq += 1;
                value["seq"] = seq.into();
                value["time"] = "2026-10-20T12:00:00Z".into();
                let event = Box::new(serde_json::from_value(value).unwrap());
                v.apply(
                    vec![crate::feed::Followed::Signal(ev_client::Signal::Event(
                        event,
                    ))],
                    cx,
                );
            };
            let start = serde_json::json!({"type":"turn.start","turn_start":{"id":"t"}});
            let end = serde_json::json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}});
            v.exploring.files = true;
            send(
                v,
                serde_json::json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
            );
            send(v, start.clone());
            send(v, end.clone());
            assert_eq!(v.exploring.generation, 0, "replayed turn ends are history");
            send(v, serde_json::json!({"type":"live","live":{}}));
            send(v, start.clone());
            send(v, end.clone());
            assert_eq!(v.exploring.generation, 1, "a live turn end reloads Files");
            v.exploring.files = false;
            send(v, start);
            send(v, end);
            assert_eq!(v.exploring.generation, 1, "Details shows no tree to reload");
        });
    }

    #[ev_gui::test]
    fn refreshed_git_badges_reject_old_responses(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, _| {
            let e = &mut v.exploring;
            let mut dirty = listing(&[("src", true)]);
            dirty.entries[0].git_status = "M".into();
            let old = e.begin("").unwrap();
            e.refresh();
            let current = e.begin("").unwrap();
            e.finish(String::new(), current, Ok(listing(&[("src", true)])));
            e.finish(String::new(), old, Ok(dirty.clone()));
            assert_eq!(
                e.rows()[0].git_status,
                None,
                "old status must not replace a newer listing"
            );
            e.expanded.insert("src".into());
            e.cache.insert("src".into(), Ok(dirty.clone()));
            e.refresh();
            assert!(e.expanded.contains("src"));
            assert_eq!(e.rows()[1].git_status, Some(GitStatus::Modified));
            let reload = e.begin("src").expect("a stale folder reloads");
            assert!(e.begin("src").is_none(), "one reload at a time");
            e.finish("src".into(), reload, Ok(listing(&[("src", true)])));
            assert_eq!(e.rows()[1].git_status, None, "the reload replaces it");
            assert!(e.begin("src").is_none(), "a fresh listing stays cached");
        });
    }

    #[ev_gui::test]
    fn deferred_git_badges_arrive_after_the_listing(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, _| {
            let e = &mut v.exploring;
            let deferred = |names: &[(&str, bool)]| {
                let mut list = listing(names);
                list.git_deferred = true;
                Ok(list)
            };
            let status = |pairs: &[(&str, &str)]| {
                Ok(DirectoryStatus {
                    path: String::new(),
                    entries: pairs
                        .iter()
                        .map(|(name, code)| ((*name).into(), (*code).into()))
                        .collect(),
                })
            };
            let load = e.begin("old-server").unwrap();
            e.finish("old-server".into(), load, Ok(listing(&[])));
            assert!(e.begin_status().is_none(), "inline status needs no request");
            e.cache.clear();
            let load = e.begin("").unwrap();
            e.finish(
                String::new(),
                load,
                deferred(&[("src", true), ("a", false)]),
            );
            assert_eq!(e.rows().len(), 2, "rows show before any status");
            assert_eq!(e.rows()[0].git_status, None);
            let (path, generation) = e.begin_status().expect("status follows a listing");
            assert!(e.begin_status().is_none(), "one status per listing");
            e.finish_status(&path, generation, status(&[("src", "M"), ("gone", "D")]));
            assert_eq!(e.rows()[0].git_status, Some(GitStatus::Modified));
            assert_eq!(e.rows()[1].git_status, None);

            e.refresh();
            let load = e.begin("").unwrap();
            e.finish(
                String::new(),
                load,
                deferred(&[("a", false), ("src", true)]),
            );
            assert_eq!(
                e.rows()[1].git_status,
                Some(GitStatus::Modified),
                "a reload keeps the badges until its status lands"
            );
            let (path, generation) = e.begin_status().unwrap();
            e.finish_status(&path, generation, Err("offline".into()));
            assert_eq!(e.rows()[1].git_status, Some(GitStatus::Modified));
            e.status_queue.push_back(String::new());
            let (path, old) = e.begin_status().unwrap();
            e.refresh();
            e.finish_status(&path, old, status(&[]));
            assert_eq!(
                e.rows()[1].git_status,
                Some(GitStatus::Modified),
                "an old status is ignored"
            );
            let load = e.begin("").unwrap();
            e.finish(
                String::new(),
                load,
                deferred(&[("a", false), ("src", true)]),
            );
            let (path, generation) = e.begin_status().unwrap();
            e.finish_status(&path, generation, status(&[("a", "?")]));
            assert_eq!(e.rows()[0].git_status, Some(GitStatus::Untracked));
            assert_eq!(
                e.rows()[1].git_status,
                None,
                "a clean folder loses its badge"
            );

            for i in 0..=LOAD_LIMIT {
                let path = i.to_string();
                let load = e.begin(&path).unwrap();
                e.finish(path, load, deferred(&[]));
            }
            let started: Vec<_> = std::iter::from_fn(|| e.begin_status()).collect();
            assert_eq!(started.len(), LOAD_LIMIT, "statuses are bounded");
            e.finish_status(&started[0].0, started[0].1, status(&[]));
            assert!(e.begin_status().is_some(), "a finished status frees a slot");
        });
    }

    #[ev_gui::test]
    fn lazy_cache_stale_response_and_retry(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, _| {
            let e = &mut v.exploring;
            assert!(!e.files);
            assert!(e.loading.is_empty());
            let old = e.begin("").unwrap();
            assert!(e.begin("").is_none(), "duplicate load");
            e.refresh();
            let current = e.begin("").unwrap();
            e.finish(String::new(), old, Ok(listing(&[("old", false)])));
            assert!(e.cache.is_empty());
            assert!(e.loading.contains(""));
            e.finish(String::new(), current, Err("offline".into()));
            assert!(e.rows()[0].name.contains("offline"));
            e.cache.remove("");
            let retry = e.begin("").unwrap();
            e.finish(
                String::new(),
                retry,
                Ok(listing(&[("src", true), (".env", false)])),
            );
            assert_eq!(e.rows().len(), 2);
            assert!(e.begin("").is_none(), "cached root reloaded");
            assert!(!e.cache.contains_key("src"), "child eagerly loaded");
            e.expanded.insert("src".into());
            assert_eq!(e.rows()[1].name, "Click to load folder");
            e.expanded.remove("src");
            assert_eq!(e.rows().len(), 2);
        });
    }

    #[ev_gui::test]
    fn flattened_tree_is_bounded_and_collapsing_exposes_remaining_entries(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, cx| {
            let files = DirectoryListing {
                path: String::new(),
                entries: (0..4096)
                    .map(|i| FileEntry {
                        name: format!("file-{i}"),
                        directory: false,
                        git_status: String::new(),
                    })
                    .collect(),
                truncated: false,
                git_deferred: false,
            };
            let e = &mut v.exploring;
            e.cache.insert(
                String::new(),
                Ok(listing(&[
                    ("a", true),
                    ("b", true),
                    ("c", true),
                    ("d", true),
                    ("e", true),
                    ("last", false),
                ])),
            );
            for name in ["a", "b", "c", "d", "e"] {
                e.expanded.insert(name.into());
                e.cache.insert(name.into(), Ok(files.clone()));
            }
            let rows = e.rows();
            assert!(rows.len() <= 16_385);
            let limit = rows.last().unwrap().clone();
            assert!(limit.feedback && !limit.directory);
            assert!(limit.name.contains("Collapse"));
            v.explorer_activate(limit, cx);
            assert!(v.exploring.loading.is_empty());
            v.exploring.expanded.clear();
            let collapsed = v.exploring.rows();
            assert_eq!(collapsed.len(), 6);
            assert_eq!(collapsed.last().unwrap().name, "last");
        });
    }

    #[ev_gui::test]
    fn bounds_survive_refresh(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        view.update(cx, |v, _| {
            let e = &mut v.exploring;
            for i in 0..LOAD_LIMIT {
                assert!(e.begin(&i.to_string()).is_some());
            }
            assert!(e.begin("blocked").is_none());
            assert!(e.notice.is_some());
            e.refresh();
            assert!(
                e.begin("").is_none(),
                "refresh bypassed physical request limit"
            );
            for i in 0..LOAD_LIMIT {
                e.finish(i.to_string(), 0, Ok(listing(&[])));
            }
            assert!(e.begin("").is_some());
            e.finish(String::new(), 1, Ok(listing(&[])));
            for i in 1..CACHE_LIMIT {
                e.cache.insert(i.to_string(), Ok(listing(&[])));
            }
            assert!(e.begin("over-capacity").is_none());
            assert!(e.notice.as_ref().unwrap().contains("128"));
        });
    }

    #[ev_gui::test]
    fn tabs_tree_click_and_keyboard(cx: &mut TestAppContext) {
        let (view, cx) = session(cx);
        cx.run_until_parked();
        let bounds = cx
            .debug_bounds("inspector-tab-Files")
            .expect("Files tab visible");
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.exploring.files));
        view.update(cx, |v, cx| {
            v.exploring.cache.insert(
                String::new(),
                Ok(listing(&[("src", true), ("README.md", false)])),
            );
            v.exploring
                .cache
                .insert("src".into(), Ok(listing(&[("main.rs", false)])));
            v.exploring.changed();
            cx.notify();
        });
        cx.run_until_parked();
        let bounds = cx
            .debug_bounds("explorer-row-0")
            .expect("root child visible");
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.exploring.expanded.contains("src")));
        cx.simulate_keystrokes("down");
        assert_eq!(
            view.read_with(cx, |v, _| v.exploring.selected.clone()),
            Some("src/main.rs".into())
        );
        cx.simulate_keystrokes("left");
        assert_eq!(
            view.read_with(cx, |v, _| v.exploring.selected.clone()),
            Some("src".into())
        );
        cx.simulate_keystrokes("left");
        assert!(!view.read_with(cx, |v, _| v.exploring.expanded.contains("src")));
        cx.simulate_keystrokes("right");
        assert!(view.read_with(cx, |v, _| v.exploring.expanded.contains("src")));
        cx.simulate_keystrokes("enter");
        assert!(!view.read_with(cx, |v, _| v.exploring.expanded.contains("src")));
        cx.simulate_keystrokes("enter");
        assert!(view.read_with(cx, |v, _| v.exploring.expanded.contains("src")));
        cx.simulate_keystrokes("down up");
        assert_eq!(
            view.read_with(cx, |v, _| v.exploring.selected.clone()),
            Some("src".into())
        );
        view.update(cx, |v, cx| {
            v.exploring
                .cache
                .insert("src".into(), Err("offline".into()));
            v.exploring.changed();
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        assert_eq!(
            view.read_with(cx, |v, _| v.exploring.selected.clone()),
            Some("src/".into())
        );
        cx.simulate_keystrokes("down");
        assert_eq!(
            view.read_with(cx, |v, _| v.exploring.selected.clone()),
            Some("README.md".into())
        );
        let bounds = cx.debug_bounds("inspector-tab-Details").unwrap();
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        assert!(!view.read_with(cx, |v, _| v.exploring.files));
    }
}
