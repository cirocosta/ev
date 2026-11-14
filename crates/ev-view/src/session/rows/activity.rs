//! Activity sections: the stretches of thinking and tool calls a turn folds
//! under one header, and the rows that header owns.

use std::collections::HashMap;

use ev_protocol::{Entry, Item, ToolCallItem, Transcript, Turn};
use rustc_hash::FxHashMap;

use super::{ActivityContext, Folds, Row, Step, ToolCache, first_plan, is_plan, shown_as_question};
use crate::session::Key;
use crate::subagent::Child;
use crate::tools;

/// source ranges, not rendered rows, define counts and stable first-item keys.
/// every layout walks them, so they come one at a time.
pub(in crate::session) fn activity_ranges(turn: &Turn) -> impl Iterator<Item = (usize, usize)> {
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    let mut items = turn.items.iter().enumerate();
    std::iter::from_fn(move || {
        let mut start = None;
        for (i, item) in items.by_ref() {
            // later plan updates have no row and do not end a section.
            if is_plan(item) && Some(i) != plan {
                continue;
            }
            if activity_eligible(turn, item) {
                start.get_or_insert(i);
            } else if let Some(first) = start {
                return Some((first, i));
            }
        }
        start.map(|first| (first, turn.items.len()))
    })
}

fn activity_eligible(turn: &Turn, item: &Item) -> bool {
    match item {
        Item::Thinking { text, .. } => !text.trim().is_empty(),
        Item::Tool(tool) => {
            tool.call.name != "session_send" && !is_plan(item) && !shown_as_question(turn, item)
        }
        _ => false,
    }
}

fn activity_end(turn: &Turn, start: usize) -> usize {
    // finding the plan scans the turn: only a plan item needs it.
    let at_plan = |n| first_plan(turn) == Some(n) && turn.plan().is_some();
    turn.items[start..]
        .iter()
        .enumerate()
        .position(|(n, item)| {
            !activity_eligible(turn, item) && (!is_plan(item) || at_plan(start + n))
        })
        .map_or(turn.items.len(), |n| start + n)
}

pub(in crate::session) fn activity_summary<'a>(
    turn: &'a Turn,
    context: ActivityContext<'_>,
    views: &ToolCache,
) -> ActivitySummary<Vec<&'a ToolCallItem>> {
    summarize(turn, context, views, Vec::new(), Vec::push)
}

/// walks the items a section shows, handing each call to `add`: a header
/// collects them, a layout only hashes what the header says of them.
fn summarize<'a, Calls>(
    turn: &'a Turn,
    context: ActivityContext<'_>,
    views: &ToolCache,
    mut calls: Calls,
    add: impl Fn(&mut Calls, &'a ToolCallItem),
) -> ActivitySummary<Calls> {
    let start = context.key.item;
    let end = activity_end(turn, start);
    let (mut thinking, mut failed, mut live) = (0, 0, false);
    let mut last = None;
    for (index, item) in turn.items[start..end].iter().enumerate() {
        let index = start + index;
        if context.hidden(index) {
            continue;
        }
        match item {
            Item::Thinking { ended, .. } => {
                thinking += 1;
                live |= !ended;
            }
            Item::Tool(tool) if !is_plan(item) => {
                add(&mut calls, tool);
                last = Some(Key {
                    item: index,
                    ..context.key
                });
                let mut tool_failed = views.failed(
                    Key {
                        item: index,
                        ..context.key
                    },
                    tool,
                );
                let transcript = context.transcript;
                let process = transcript.shells.process((context.key.entry, index));
                let lifetime = process.and_then(|p| transcript.state.shell_processes.get(&p.id));
                let last = process.and_then(|p| p.observations.last());
                let running = if let Some(life) = lifetime {
                    if let Some(ev_protocol::ShellEnd::Exited { exit_code, .. }) = &life.end {
                        tool_failed |= *exit_code != 0;
                    }
                    life.end.is_none()
                } else if let Some(last) = last {
                    tool_failed |= last.exit_code.is_some_and(|code| code != 0);
                    last.running == Some(true)
                } else {
                    tool.result.is_none()
                        || matches!(
                            tools::status(&tool.call, tool.result.as_ref()),
                            tools::Status::Background(_)
                        )
                };
                failed += usize::from(tool_failed);
                live |= running;
            }
            _ => {}
        }
    }
    ActivitySummary {
        calls,
        last,
        thinking,
        failed,
        live,
    }
}

/// counts shown items without reading tool results: a section holds only
/// thinking, calls and later plan updates.
pub(in crate::session) fn activity_group(turn: &Turn, context: ActivityContext<'_>) -> bool {
    let start = context.key.item;
    (start..activity_end(turn, start))
        .filter(|&item| !context.hidden(item) && !is_plan(&turn.items[item]))
        .count()
        >= 2
}

/// What a section's header shows; `Calls` is what its calls were gathered into.
pub(in crate::session) struct ActivitySummary<Calls> {
    pub calls: Calls,
    /// The key of the call whose preview the group header repeats.
    pub last: Option<Key>,
    pub thinking: usize,
    pub failed: usize,
    pub live: bool,
}

/// What a section's header shows, folded or not: the shape of its row.
pub(super) fn activity_shape(turn: &Turn, context: ActivityContext<'_>, views: &ToolCache) -> u64 {
    header(turn, context, views).0 ^ u64::from(context.folds.activities.contains(&context.key))
}

/// What a section's header says, hashed, and whether it is live.
fn header(turn: &Turn, context: ActivityContext<'_>, views: &ToolCache) -> (u64, bool) {
    use std::hash::{Hash, Hasher};
    let mut hash = std::hash::DefaultHasher::new();
    let calls = crate::cards::GroupShape::default();
    let summary = summarize(turn, context, views, calls, crate::cards::GroupShape::add);
    (summary.thinking, summary.failed, summary.live).hash(&mut hash);
    summary.calls.hash(&mut hash);
    (hash.finish(), summary.live)
}

/// A section that groups items: its first item, its end, and the hash of
/// what its header says.
type Group = (usize, usize, u64);

/// A turn by the call of the child it is in, if any, and its entry.
type TurnAt = (Option<(usize, usize)>, usize);

/// The sections of one turn that group two items or more, kept across
/// layouts while what they read stays as it was: building every section
/// of every open turn on each layout cost model.update.open 26M of its
/// 38M instructions an event.
#[derive(Default)]
pub(super) struct Sections {
    /// In item order.
    groups: Vec<Group>,
    /// What the groups were built from; none while the turn can change in
    /// ways it does not see, so that each layout builds them again.
    stamp: Option<Stamp>,
}

/// Search's originals change only what polls and stops hide, and a turn
/// that has them is never stamped.
#[derive(Clone, Copy)]
struct Stamp {
    items: usize,
    /// Whether the turn's calls read shell processes, and what of them.
    shells: Option<Shelled>,
}

/// The transcript's shell revision and lifetime count when a turn's
/// processes were last checked, and how many of its calls had lifetimes.
#[derive(Clone, Copy)]
struct Shelled {
    revision: u64,
    lifetimes: usize,
    lived: usize,
}

/// The processes a finished turn's calls read, which can change after it
/// ends: whether there are any, the latest revision among them, and how
/// many calls' processes have lifetimes. None when the turn holds a call
/// whose section a stamp cannot follow: a spawn, whose result follows its
/// delegation in place, or a poll or stop, which `folds.shells` can hide.
fn processes(t: &Transcript, turn: &Turn, entry: usize) -> Option<(bool, u64, usize)> {
    let (mut any, mut revision, mut lived) = (false, 0, 0);
    for (item, value) in turn.items.iter().enumerate() {
        let Item::Tool(tool) = value else { continue };
        if tool.call.name == ev_protocol::SUBAGENT_TOOL {
            return None;
        }
        let Some(process) = t.shells.process((entry, item)) else {
            continue;
        };
        if process.origin != (entry, item) {
            return None;
        }
        any = true;
        revision = revision.max(process.revision);
        lived += usize::from(t.state.shell_processes.contains_key(&process.id));
    }
    Some((any, revision, lived))
}

impl Sections {
    /// Whether the groups still hold for `turn`. A finished turn changes
    /// only by appended items, and spawns are never stamped; its processes
    /// change their revisions, and a lifetime that appears adds to `lived`.
    /// A live group is never stamped: lifetimes end once, and only a live
    /// group reads a running one.
    fn fresh(&mut self, t: &Transcript, turn: &Turn, entry: usize) -> bool {
        let Some(stamp) = &mut self.stamp else {
            return false;
        };
        if turn.end.is_none() || stamp.items != turn.items.len() {
            return false;
        }
        let Some(shells) = &mut stamp.shells else {
            return true;
        };
        let now = (t.shells.revision(), t.state.shell_processes.len());
        if (shells.revision, shells.lifetimes) == now {
            return true;
        }
        match processes(t, turn, entry) {
            Some((_, revision, lived)) if revision <= shells.revision && lived == shells.lived => {
                (shells.revision, shells.lifetimes) = now;
                true
            }
            _ => false,
        }
    }

    fn build(&mut self, turn: &Turn, context: ActivityContext<'_>, views: &ToolCache) {
        let Key { call, entry, .. } = context.key;
        #[cfg(test)]
        BUILDS.with(|builds| builds.borrow_mut().push((call, entry)));
        self.groups.clear();
        let mut settled = turn.end.is_some();
        for (start, end) in activity_ranges(turn) {
            let context = ActivityContext {
                key: Key {
                    call,
                    entry,
                    item: start,
                },
                ..context
            };
            // details and attached children do not make a primary item a group.
            if activity_group(turn, context) {
                let (hash, live) = header(turn, context, views);
                settled &= !live;
                self.groups.push((start, end, hash));
            }
        }
        let t = context.transcript;
        self.stamp = settled
            .then(|| processes(t, turn, entry))
            .flatten()
            .map(|(any, _, lived)| Stamp {
                items: turn.items.len(),
                shells: any.then(|| Shelled {
                    revision: t.shells.revision(),
                    lifetimes: t.state.shell_processes.len(),
                    lived,
                }),
            });
    }
}

/// Kept sections: this session's by entry, which every layout of open
/// turns visits in order, and its children's by call and entry.
#[derive(Default)]
pub(super) struct SectionMap {
    top: Vec<Sections>,
    children: FxHashMap<((usize, usize), usize), Sections>,
}

impl SectionMap {
    fn get_mut(&mut self, call: Option<(usize, usize)>, entry: usize) -> &mut Sections {
        match call {
            None => {
                if self.top.len() <= entry {
                    self.top.resize_with(entry + 1, Sections::default);
                }
                &mut self.top[entry]
            }
            Some(call) => self.children.entry((call, entry)).or_default(),
        }
    }

    /// Keeps the sections of the calls `keep` accepts, None for this
    /// session's own.
    pub(super) fn retain(&mut self, keep: impl Fn(Option<(usize, usize)>) -> bool) {
        if !keep(None) {
            self.top.clear();
        }
        self.children.retain(|&(call, _), _| keep(Some(call)));
    }

    pub(super) fn clear(&mut self) {
        self.top.clear();
        self.children.clear();
    }
}

pub(in crate::session) fn activity_key(row: Row) -> Option<Key> {
    match row {
        Row::Activity(e, i) | Row::Item(e, i) | Row::Nested(e, i) => Some(Key::top(e, i)),
        Row::Test(r) => Some(r.key()),
        Row::Diff(r) => Some(Key::top(r.entry, r.item)),
        Row::Child(call, Step::Activity(e, i) | Step::Item(e, i) | Step::Nested(e, i)) => {
            Some(Key::child(call, e, i))
        }
        _ => None,
    }
}

pub(in crate::session) fn activity_header(key: Key) -> Row {
    match key.call {
        Some(call) => Row::Child(call, Step::Activity(key.entry, key.item)),
        None => Row::Activity(key.entry, key.item),
    }
}

/// One layout's use of the kept sections, as it projects rows: the groups
/// of the turn whose rows it is in, at the top and in a child, are taken
/// out of the map until its rows end, so that each turn is checked once a
/// layout though a parent's rows resume after each child's. Rows sit
/// together by entry, and a section's rows together within its turn: a
/// header shows before the first row it owns when it is not the last
/// header shown at its level, top or child.
pub(super) struct Grouping<'a> {
    t: &'a Transcript,
    folds: &'a Folds,
    children: &'a HashMap<(usize, usize), Child>,
    originals: bool,
    views: &'a ToolCache,
    kept: std::cell::RefMut<'a, SectionMap>,
    turns: [(Option<TurnAt>, Vec<Group>); 2],
    shown: [Option<Key>; 2],
}

impl<'a> Grouping<'a> {
    pub(super) fn new(
        t: &'a Transcript,
        folds: &'a Folds,
        children: &'a HashMap<(usize, usize), Child>,
        originals: bool,
        views: &'a ToolCache,
    ) -> Self {
        Self {
            t,
            folds,
            children,
            originals,
            views,
            kept: views.sections.borrow_mut(),
            turns: Default::default(),
            shown: [None; 2],
        }
    }

    /// Starts the rows of this session's turn at `entry`, before any of
    /// them is placed.
    pub(super) fn enter(&mut self, entry: usize) {
        self.put_back(0);
        self.turns[0] = (Some((None, entry)), self.take(Key::top(entry, 0)));
    }

    /// Whether the row of `key` shows inside a section, after that
    /// section's header when it is the first row the section owns; None
    /// when the section is folded, which hides the row.
    pub(super) fn place(&mut self, key: Key, rows: &mut Vec<(Row, u64)>) -> Option<bool> {
        let Some((owner, hash)) = self.owner(key) else {
            return Some(false);
        };
        // search retains original rows; explicit reveal opens the containing section.
        let folds = &self.folds.activities;
        let folded = !folds.is_empty() && folds.contains(&owner);
        let level = &mut self.shown[usize::from(owner.call.is_some())];
        if *level != Some(owner) {
            *level = Some(owner);
            rows.push((activity_header(owner), hash ^ u64::from(folded)));
        }
        (self.originals || !folded).then_some(true)
    }

    /// The group that owns `key`, and its header hash.
    fn owner(&mut self, key: Key) -> Option<(Key, u64)> {
        let at = (key.call, key.entry);
        let level = usize::from(key.call.is_some());
        // `enter` takes this session's turns; a child's are taken here.
        if level == 1 && self.turns[1].0 != Some(at) {
            self.put_back(1);
            self.turns[1] = (Some(at), self.take(key));
        }
        debug_assert_eq!(self.turns[level].0, Some(at));
        let groups = &self.turns[level].1;
        let after = groups.partition_point(|&(start, ..)| start <= key.item);
        let &(start, end, hash) = groups.get(after.checked_sub(1)?)?;
        (key.item < end).then_some((Key { item: start, ..key }, hash))
    }

    /// The groups of the turn of `key`, checked or built again.
    fn take(&mut self, key: Key) -> Vec<Group> {
        let source = match key.call {
            None => Some(self.t),
            Some(call) => self.children.get(&call).map(|child| &child.transcript),
        };
        let Some((source, Entry::Turn(turn))) =
            source.and_then(|t| Some((t, t.entries.get(key.entry)?)))
        else {
            return Vec::new();
        };
        let sections = self.kept.get_mut(key.call, key.entry);
        if !sections.fresh(source, turn, key.entry) {
            let context = ActivityContext {
                transcript: source,
                folds: self.folds,
                key,
                originals: self.originals,
            };
            sections.build(turn, context, self.views);
        }
        std::mem::take(&mut sections.groups)
    }

    fn put_back(&mut self, level: usize) {
        if let (Some((call, entry)), groups) = std::mem::take(&mut self.turns[level]) {
            self.kept.get_mut(call, entry).groups = groups;
        }
    }
}

impl Drop for Grouping<'_> {
    fn drop(&mut self) {
        self.put_back(0);
        self.put_back(1);
    }
}

#[cfg(test)]
thread_local! {
    /// The turns whose sections were built, by call and entry, in order.
    pub(super) static BUILDS: std::cell::RefCell<Vec<TurnAt>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
