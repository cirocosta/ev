//! Changes: every file a session and its subagents changed, grouped by
//! machine and directory, with how much each changed and who changed it;
//! the net diff of a file, which the server of the session that changed
//! it computes; and its steps, each edit in order. Ported from the old
//! viewer's `changes.rs` (`144c5067:crates/ev-view/src/changes.rs`).
//!
//! Contract, where each part comes from:
//!
//! - **Edits** ([`Edits`]): a follow keeps the edits of its session while
//!   someone watches them, from its transcript, on its own task: each
//!   successful call whose result names an edit (`facts.edit`) and each
//!   person's save (`file.edit`), in order, with the subagent calls the
//!   session made. It is kept as the fold goes: what the fold touched is
//!   walked again, nothing before it, so a publish costs the events it
//!   folded. Unwatched, a follow keeps nothing and pays nothing.
//! - **The list** ([`ChangesSnap`]): a [`ChangesWatch`] follows the
//!   session and its direct subagent sessions, as the old viewer did while
//!   Changes showed, watches their edits, and builds the grouped and
//!   sorted list on the runtime when one of them changed, never on the UI
//!   thread. It is published in a slot like any snapshot.
//! - **Net** ([`NetFile`]): asked for one file, the watch reads the
//!   session's changes from its server (`GET /v1/sessions/{id}/changes`,
//!   one answer for all the session's files) under the bound of the file
//!   requests, keeps that answer for the session's edit revision, and
//!   makes the file's diff rows on the runtime. An answer for an older
//!   revision is never served as the current one.
//! - **Steps** ([`StepsFile`]): the rows of each edit, as the feed has
//!   them (the call's line and its diff), read from the follow of the
//!   session that made it.

use std::ops::Range;
use std::sync::Arc;

use ev_protocol::{Entry, FileChange, Item, Note, Transcript};
use rustc_hash::FxHashMap;

use crate::directory::SessionKey;
use crate::row::{EntryIndex, Row, RowBody, RowId, tool_id, tools, turn_key};
use crate::tree::Tree;

mod watch;

pub use watch::{ChangesWatch, NetAnswer, StepsAnswer};

/// One file edit of a session that took effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub path: Arc<str>,
    pub added: u64,
    pub removed: u64,
    /// A person's save, not a call of the agent.
    pub human: bool,
    /// Where it is in the transcript: the entry, and the item of a turn.
    /// A save between turns is an entry of its own (`item` none).
    pub entry: u32,
    pub item: Option<u32>,
    /// The row that shows it in the feed, where a jump goes: the call's,
    /// or the note's when the feed has derived it.
    pub row: Option<RowId>,
}

/// A subagent call of a session, whose child's edits Changes lists too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildCall {
    /// The child's machine as the call names it: empty for the session's.
    pub machine: Arc<str>,
    pub id: Arc<str>,
    /// The call's row in the parent's feed, where a jump goes.
    pub row: RowId,
    /// The call's task, cut for a label.
    pub task: Arc<str>,
}

/// The edits of one session as its follow keeps them while watched.
/// Consecutive snapshots share it while it does not change.
#[derive(Clone, Debug, Default)]
pub struct Edits {
    /// Someone watches the edits: an unwatched follow keeps none, which
    /// is "not known", not "no edits".
    pub watched: bool,
    /// Rises whenever `list` or `children` changes; with the follow, it
    /// names the edits a net diff was computed for.
    pub revision: u64,
    pub list: Tree<Edit>,
    pub children: Arc<[ChildCall]>,
}

/// What every unwatched snapshot holds, made once for the process.
static UNWATCHED: std::sync::LazyLock<Arc<Edits>> =
    std::sync::LazyLock::new(|| Arc::new(Edits::default()));

/// The shared unwatched edits.
pub(crate) fn unwatched() -> Arc<Edits> {
    Arc::clone(&UNWATCHED)
}

/// A follow's keeper of its session's edits.
#[derive(Default)]
pub(crate) struct EditLog {
    watching: bool,
    list: Tree<Edit>,
    /// The subagent calls, with where each is.
    children: Vec<((usize, usize), ChildCall)>,
    /// The first place not walked yet: an entry, and an item of it.
    walked: (usize, usize),
    /// The lowest place the fold touched since the last walk.
    touch: Option<(usize, usize)>,
    revision: u64,
    shown: Option<Arc<Edits>>,
}

impl EditLog {
    /// Starts or stops keeping the edits. Starting walks the transcript
    /// once, at the next snapshot; stopping drops them.
    pub(crate) fn watch(&mut self, on: bool) {
        if self.watching == on {
            return;
        }
        let revision = self.revision + 1;
        *self = Self {
            watching: on,
            revision,
            ..Self::default()
        };
    }

    /// Whether someone watches.
    pub(crate) fn watching(&self) -> bool {
        self.watching
    }

    /// The fold changed item `item` of entry `entry` (the whole entry
    /// when none).
    pub(crate) fn touched(&mut self, entry: usize, item: Option<usize>) {
        if !self.watching {
            return;
        }
        let at = (entry, item.unwrap_or(0));
        self.touch = Some(self.touch.map_or(at, |old| old.min(at)));
    }

    /// The transcript was replaced: everything is walked again.
    pub(crate) fn reset(&mut self) {
        let on = self.watching;
        self.watching = !on;
        self.watch(on);
    }

    /// The edits as of `t`, whose rows `index` places in `rows`: the last
    /// ones while nothing they come from changed.
    pub(crate) fn current(
        &mut self,
        t: &Transcript,
        index: &EntryIndex,
        rows: &Tree<Row>,
    ) -> Arc<Edits> {
        if !self.watching {
            return unwatched();
        }
        let end = (t.entries.len(), 0);
        let from = self
            .touch
            .take()
            .map_or(self.walked, |at| at.min(self.walked));
        if from >= end
            && let Some(shown) = &self.shown
        {
            return Arc::clone(shown);
        }
        // what lies at or after `from` is walked again; what it finds is
        // compared with what it replaces, so a touch that changed no edit
        // (a streamed message, a turn's end) changes nothing
        let keep = self.list.partition_point(|e| place(e.entry, e.item) < from);
        let old_tail: Vec<Edit> = self.list.range(keep..self.list.len()).cloned().collect();
        self.list.truncate(keep);
        let keep = self.children.partition_point(|(at, _)| *at < from);
        let old_children = self.children.split_off(keep);
        let mut walk = Walk {
            index,
            rows,
            edits: Vec::new(),
            children: Vec::new(),
        };
        for (at, entry) in t.entries.iter().enumerate().skip(from.0) {
            let first = if at == from.0 { from.1 } else { 0 };
            walk.entry(entry, at, first);
        }
        self.walked = end;
        let same = walk.edits == old_tail && walk.children == old_children;
        for edit in walk.edits {
            self.list.push(edit);
        }
        self.children.extend(walk.children);
        if same && let Some(shown) = &self.shown {
            return Arc::clone(shown);
        }
        self.revision += 1;
        let shown = Arc::new(Edits {
            watched: true,
            revision: self.revision,
            list: self.list.clone(),
            children: self.children.iter().map(|(_, c)| c.clone()).collect(),
        });
        self.shown = Some(Arc::clone(&shown));
        shown
    }
}

/// The place of an edit, as the walk orders them.
fn place(entry: u32, item: Option<u32>) -> (usize, usize) {
    (entry as usize, item.map_or(0, |i| i as usize))
}

/// One walk over the entries the fold touched.
struct Walk<'a> {
    index: &'a EntryIndex,
    rows: &'a Tree<Row>,
    edits: Vec<Edit>,
    children: Vec<((usize, usize), ChildCall)>,
}

impl Walk<'_> {
    /// The id of the first row of item `item` of entry `at` (of the
    /// entry when none), past a group's head.
    fn row_at(&self, at: usize, item: Option<usize>) -> Option<RowId> {
        let range = self.index.rows_of(at, item)?;
        range
            .filter_map(|i| self.rows.get(i))
            .find(|r| !matches!(*r.body, RowBody::Group(_)))
            .map(|r| r.id)
    }

    /// The edits and subagent calls of `entry` (the `at`th) from its
    /// item `first` on.
    fn entry(&mut self, entry: &Entry, at: usize, first: usize) {
        let entry_at = u32::try_from(at).unwrap_or(u32::MAX);
        match entry {
            Entry::Note(Note::FileEdit { edit, .. }) if first == 0 => {
                let row = self.row_at(at, None);
                self.edits.push(Edit {
                    path: edit.edit.path.as_str().into(),
                    added: edit.edit.added,
                    removed: edit.edit.removed,
                    human: true,
                    entry: entry_at,
                    item: None,
                    row,
                });
            }
            Entry::Turn(turn) => {
                let key = turn_key(&turn.id, at);
                for (i, item) in turn.items.iter().enumerate().skip(first) {
                    let item_at = Some(u32::try_from(i).unwrap_or(u32::MAX));
                    match item {
                        Item::Note(Note::FileEdit { edit, .. }) => {
                            let row = self.row_at(at, Some(i));
                            self.edits.push(Edit {
                                path: edit.edit.path.as_str().into(),
                                added: edit.edit.added,
                                removed: edit.edit.removed,
                                human: true,
                                entry: entry_at,
                                item: item_at,
                                row,
                            });
                        }
                        Item::Tool(tool) => {
                            let edit = tools::succeeded(tool.result.as_ref())
                                .and_then(|r| r.facts.as_ref())
                                .and_then(|f| f.edit.as_ref());
                            if let Some(edit) = edit {
                                self.edits.push(Edit {
                                    path: edit.path.as_str().into(),
                                    added: edit.added,
                                    removed: edit.removed,
                                    human: false,
                                    entry: entry_at,
                                    item: item_at,
                                    row: Some(tool_id(key, &tool.call.id)),
                                });
                            }
                            if let Some(child) = &tool.child {
                                let task =
                                    crate::row::hints::atom(tools::argument(&tool.call, "task"));
                                self.children.push((
                                    (at, i),
                                    ChildCall {
                                        machine: child.machine.as_str().into(),
                                        id: child.session.as_str().into(),
                                        row: tool_id(key, &tool.call.id),
                                        task: short(&task, 40).into(),
                                    },
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// `text` cut to `max` characters with an ellipsis.
fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

/// Who changed files: the session, or the child of one of its subagent
/// calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub key: SessionKey,
    /// "this session", or the child's title, else its call's task.
    pub label: Arc<str>,
    /// The session's directory, which groups its files.
    pub cwd: Arc<str>,
    /// For a child: its call's row in the session's feed.
    pub call: Option<RowId>,
    /// The revision of its edits this list was built from.
    pub revision: u64,
}

/// A machine and a directory whose files changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub machine: Arc<str>,
    pub dir: Arc<str>,
}

/// One edit of a file, by the source that made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub source: u32,
    pub edit: Edit,
}

/// A changed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub group: u32,
    pub path: Arc<str>,
    /// Where in `path` the part the list shows starts: after the group's
    /// directory, or 0 for a file outside it.
    pub short_at: u32,
    /// Where in `path` the file's name starts.
    pub name_at: u32,
    pub added: u64,
    pub removed: u64,
    /// Its sources in `ChangesSnap::file_sources`, in the order they
    /// first changed it.
    pub sources: Range<u32>,
    /// Its edits in `ChangesSnap::steps`, in order.
    pub steps: Range<u32>,
    /// A token of the revisions of every source that changed it: it moves
    /// when any of them changes. What its net diff
    /// and its steps were asked for.
    pub revision: u64,
    /// A person saved it at least once.
    pub human: bool,
}

impl File {
    /// The directory part the list shows, ending in `/`; empty for none.
    pub fn dir(&self) -> &str {
        &self.path[self.short_at as usize..self.name_at as usize]
    }

    /// The file's name.
    pub fn name(&self) -> &str {
        &self.path[self.name_at as usize..]
    }

    /// The path from the group's directory, or the whole path.
    pub fn short(&self) -> &str {
        &self.path[self.short_at as usize..]
    }
}

/// A row of the file list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListRow {
    /// The header of a directory: the file at this index is its first.
    Dir(u32),
    File(u32),
}

/// The changeset of a session and its direct subagents, as the Changes
/// view lists it: groups in the order of their sources, then a header
/// for each directory and its files by name.
#[derive(Clone, Debug, Default)]
pub struct ChangesSnap {
    /// The session's edits are known: an empty list then means no files
    /// changed, not that they are still on their way.
    pub ready: bool,
    pub sources: Arc<[Source]>,
    pub groups: Arc<[Group]>,
    pub files: Arc<[File]>,
    pub file_sources: Arc<[u32]>,
    pub steps: Arc<[Step]>,
    pub rows: Arc<[ListRow]>,
    pub added: u64,
    pub removed: u64,
    /// The machines whose files changed: a header names the machine only
    /// when there is more than one.
    pub machines: u32,
}

impl ChangesSnap {
    /// The sources of `file`.
    pub fn sources_of(&self, file: &File) -> &[u32] {
        &self.file_sources[file.sources.start as usize..file.sources.end as usize]
    }

    /// The steps of `file`.
    pub fn steps_of(&self, file: &File) -> &[Step] {
        &self.steps[file.steps.start as usize..file.steps.end as usize]
    }

    /// The file at `path` in group `group`: a binary search, as the files
    /// are sorted by group, directory and name.
    pub fn find(&self, group: u32, path: &str) -> Option<usize> {
        let dir = self.groups.get(group as usize).map_or("", |g| &*g.dir);
        let short = relative_at(path, dir);
        let name = path[short..].rfind('/').map_or(short, |i| short + i + 1);
        let key = (group, &path[short..name], &path[name..]);
        self.files
            .binary_search_by(|f| (f.group, f.dir(), f.name()).cmp(&key))
            .ok()
    }

    /// The row of the list that shows file `file`.
    pub fn row_of(&self, file: usize) -> Option<usize> {
        let file = u32::try_from(file).ok()?;
        self.rows.iter().position(|r| *r == ListRow::File(file))
    }
}

/// What the list is built from: one source and its edits.
pub struct SourceEdits<'a> {
    pub source: Source,
    pub edits: &'a Edits,
}

/// The changeset of `sources`, the session first. It walks every edit
/// twice and sorts the files once: it runs on the runtime.
#[allow(clippy::too_many_lines)] // two passes whose counts must agree, kept together
pub fn build(sources: Vec<SourceEdits<'_>>, ready: bool) -> ChangesSnap {
    struct Acc {
        group: u32,
        path: Arc<str>,
        added: u64,
        removed: u64,
        steps: u32,
        sources: u32,
        last_source: u32,
        human: bool,
        revision: u64,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut group_of: FxHashMap<(Arc<str>, Arc<str>), u32> = FxHashMap::default();
    let mut files: Vec<Acc> = Vec::new();
    let mut file_of: FxHashMap<(u32, Arc<str>), u32> = FxHashMap::default();
    let mut source_group = Vec::with_capacity(sources.len());
    // pass one: the groups, the files, and how many steps and sources each
    for (s, input) in sources.iter().enumerate() {
        let s = u32::try_from(s).unwrap_or(u32::MAX);
        let source = &input.source;
        let next = u32::try_from(groups.len()).unwrap_or(u32::MAX);
        let group = *group_of
            .entry((Arc::clone(&source.key.machine), Arc::clone(&source.cwd)))
            .or_insert_with(|| {
                groups.push(Group {
                    machine: Arc::clone(&source.key.machine),
                    dir: Arc::clone(&source.cwd),
                });
                next
            });
        source_group.push(group);
        for edit in &input.edits.list {
            let next = u32::try_from(files.len()).unwrap_or(u32::MAX);
            let file = *file_of
                .entry((group, Arc::clone(&edit.path)))
                .or_insert_with(|| {
                    files.push(Acc {
                        group,
                        path: Arc::clone(&edit.path),
                        added: 0,
                        removed: 0,
                        steps: 0,
                        sources: 0,
                        last_source: u32::MAX,
                        human: false,
                        revision: 0,
                    });
                    next
                });
            let f = &mut files[file as usize];
            f.added += edit.added;
            f.removed += edit.removed;
            f.steps += 1;
            f.human |= edit.human;
            if f.last_source != s {
                f.last_source = s;
                f.sources += 1;
                f.revision = token(f.revision, &source.key, source.revision);
            }
        }
    }
    // the list reads by group, then by directory, then by name, so a
    // directory's files are together under its header
    let short_at = |f: &Acc| relative_at(&f.path, &groups[f.group as usize].dir);
    let cuts: Vec<(usize, usize)> = files
        .iter()
        .map(|f| {
            let short = short_at(f);
            (
                short,
                f.path[short..].rfind('/').map_or(short, |i| short + i + 1),
            )
        })
        .collect();
    let key = |at: u32| {
        let (f, (short, name)) = (&files[at as usize], cuts[at as usize]);
        (f.group, &f.path[short..name], &f.path[name..])
    };
    let mut order: Vec<u32> = (0..u32::try_from(files.len()).unwrap_or(u32::MAX)).collect();
    order.sort_by(|&a, &b| key(a).cmp(&key(b)));
    // where each file's steps and sources start, in list order
    let mut step_at = vec![0u32; files.len()];
    let mut source_at = vec![0u32; files.len()];
    let (mut steps_total, mut sources_total) = (0u32, 0u32);
    let mut out_files = Vec::with_capacity(files.len());
    for &f in &order {
        let acc = &files[f as usize];
        step_at[f as usize] = steps_total;
        source_at[f as usize] = sources_total;
        let short = short_at(acc);
        let name = acc.path[short..]
            .rfind('/')
            .map_or(short, |i| short + i + 1);
        out_files.push(File {
            group: acc.group,
            path: Arc::clone(&acc.path),
            short_at: u32::try_from(short).unwrap_or(0),
            name_at: u32::try_from(name).unwrap_or(0),
            added: acc.added,
            removed: acc.removed,
            sources: sources_total..sources_total + acc.sources,
            steps: steps_total..steps_total + acc.steps,
            revision: acc.revision,
            human: acc.human,
        });
        steps_total += acc.steps;
        sources_total += acc.sources;
    }
    // pass two: each step and source in its file's place
    let mut steps: Vec<Option<Step>> = vec![None; steps_total as usize];
    let mut file_sources = vec![0u32; sources_total as usize];
    let mut last = vec![u32::MAX; files.len()];
    for (s, input) in sources.iter().enumerate() {
        let s = u32::try_from(s).unwrap_or(u32::MAX);
        let group = source_group[s as usize];
        for edit in &input.edits.list {
            let Some(&f) = file_of.get(&(group, Arc::clone(&edit.path))) else {
                continue;
            };
            let f = f as usize;
            steps[step_at[f] as usize] = Some(Step {
                source: s,
                edit: edit.clone(),
            });
            step_at[f] += 1;
            if last[f] != s {
                last[f] = s;
                file_sources[source_at[f] as usize] = s;
                source_at[f] += 1;
            }
        }
    }
    let mut rows = Vec::with_capacity(out_files.len() + groups.len());
    let mut dir: Option<(u32, &str)> = None;
    for (at, file) in out_files.iter().enumerate() {
        let at = u32::try_from(at).unwrap_or(u32::MAX);
        if dir != Some((file.group, file.dir())) {
            dir = Some((file.group, file.dir()));
            rows.push(ListRow::Dir(at));
        }
        rows.push(ListRow::File(at));
    }
    let mut machines: Vec<&str> = groups.iter().map(|g| &*g.machine).collect();
    machines.sort_unstable();
    machines.dedup();
    let machines = u32::try_from(machines.len()).unwrap_or(u32::MAX);
    let (added, removed) = out_files
        .iter()
        .fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
    ChangesSnap {
        ready,
        sources: sources.into_iter().map(|s| s.source).collect(),
        groups: groups.into(),
        files: out_files.into(),
        file_sources: file_sources.into(),
        steps: steps.into_iter().flatten().collect(),
        rows: rows.into(),
        added,
        removed,
        machines,
    }
}

/// `acc` with the revision `revision` of the edits of `key` mixed in: a
/// token that moves when any session mixed into it changes.
pub(crate) fn token(acc: u64, key: &SessionKey, revision: u64) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write_u64(acc);
    hasher.write(key.machine.as_bytes());
    hasher.write_u8(0);
    hasher.write(key.id.as_bytes());
    hasher.write_u64(revision);
    // never 0, which reads as "no revision"
    hasher.finish().max(1)
}

/// Where the part of `path` below `dir` starts, or 0 when it is outside.
fn relative_at(path: &str, dir: &str) -> usize {
    let dir = dir.trim_end_matches('/');
    if dir.is_empty() {
        return 0;
    }
    match path.strip_prefix(dir).and_then(|p| p.strip_prefix('/')) {
        Some(_) => dir.len() + 1,
        None => 0,
    }
}

/// The net change of one file, as its session's server answered.
#[derive(Clone, Debug, Default)]
pub struct NetFile {
    pub path: Arc<str>,
    /// The server listed the file. A file it does not list has no net.
    pub listed: bool,
    /// The diff's rows, as under a call: empty when there is no net diff.
    pub rows: Tree<Row>,
    /// The server can vouch for the net diff (it kept the first version).
    pub has_net: bool,
    /// What the reader should know beside it: the first version was not
    /// kept, the file is not text, it is gone, it changed elsewhere.
    pub note: Arc<str>,
    pub created: bool,
    pub added: u64,
    pub removed: u64,
    pub edits: u64,
    pub human_edits: u32,
}

/// The net file of `path` in a server's answer `files`, its rows made
/// with revision `rev`.
pub fn net_file(files: &[FileChange], path: &str, rev: u32) -> NetFile {
    let Some(change) = files.iter().find(|f| f.path == path) else {
        return NetFile {
            path: path.into(),
            ..NetFile::default()
        };
    };
    let rows = change.net.as_ref().map_or_else(Tree::new, |net| {
        let mut tree = Tree::new();
        let base = path_key(path);
        for row in crate::row::diff_rows(path, net, base, rev) {
            tree.push(row);
        }
        tree
    });
    NetFile {
        path: path.into(),
        listed: true,
        rows,
        has_net: change.net.is_some(),
        note: change.note.as_str().into(),
        created: change.created,
        added: change.added,
        removed: change.removed,
        edits: change.edits,
        human_edits: change.human_edits.unwrap_or(0),
    }
}

/// A key of a path, to keep the ids of two files' rows apart.
fn path_key(path: &str) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(path.as_bytes());
    hasher.finish()
}

/// The steps of one file: the rows of each edit as the feed of its
/// session has them (the call's line and its diff), one after another.
#[derive(Clone, Debug, Default)]
pub struct StepsFile {
    pub path: Arc<str>,
    /// Every step's rows, in order.
    pub rows: Tree<Row>,
    /// For each step of the file, the rows that are its own in `rows`;
    /// empty for a step whose rows were not found (the session's rows
    /// moved since, or it is being replayed).
    pub parts: Arc<[Range<u32>]>,
}
