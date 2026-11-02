//! The rows of the transcript list: which rows the entries show, given
//! what the reader opened or folded, and the shape of each, which changes
//! when its row needs measuring again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};

use ev_protocol::{Entry, Item, Streamed, Transcript, Turn};

use super::Key;
use crate::diff;
use crate::markdown::{self, Block, Growing};
use crate::subagent::Child;
use crate::tools;
/// A row inside one turn: an item, a run of calls, or a call inside an
/// open run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Step {
    Item(usize, usize),
    Activity(usize, usize),
    Run(usize, usize),
    /// An activity item inside an open group or tool run.
    Nested(usize, usize),
    /// The turn's plan, where its first plan call is.
    Plan(usize, usize),
    /// What a child does while it has no steps to show.
    Empty,
}

/// One row of the transcript list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Row {
    Setup(usize),
    SetupDetails(usize),
    Turn(usize),
    Item(usize, usize),
    /// An outer thinking/tool section keyed by its first source item.
    Activity(usize, usize),
    /// A run of tool calls that starts at an item, shown as one line.
    Run(usize, usize),
    /// An activity item inside an open group or tool run.
    Nested(usize, usize),
    /// The turn's plan, at its first plan call.
    Plan(usize, usize),
    /// How a finished turn went.
    TurnEnd(usize),
    Note(usize),
    /// A step of the child of a subagent call, under that call.
    Child((usize, usize), Step),
    /// A file of the tests a shell call ran, or one of its cases, under
    /// that call.
    Test(TestRow),
    /// A line of the diff of a file change, under its call.
    Diff(DiffRow),
    /// A block of the text the model streams, at the end of the running
    /// turn, until its message replaces it: one row per final block and
    /// one for the blocks that may still change, so that a frame lays out
    /// only the blocks in view.
    Stream(usize, usize),
    /// The live compaction phase, after the running turn's content.
    Compacting(usize),
    /// A line being spoken in the voice, by its place in the lines, after
    /// every entry, until its final words land in the log.
    Voice(usize, usize),
}

/// A file of a test run, or a case of it when `case` is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TestRow {
    pub(super) entry: usize,
    pub(super) item: usize,
    pub(super) file: usize,
    pub(super) case: Option<usize>,
    /// The call shows inside an open run.
    pub(super) nested: bool,
}

impl TestRow {
    pub(super) fn key(self) -> Key {
        Key::top(self.entry, self.item)
    }
}

/// A line of the diff a call shows, or the row that shows the lines a
/// long diff hides; `edge` says where it sits in the diff's box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DiffRow {
    pub(super) entry: usize,
    pub(super) item: usize,
    pub(super) line: DiffLine,
    pub(super) edge: diff::Edge,
    /// The call shows inside an open run.
    pub(super) nested: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum DiffLine {
    Line(usize),
    /// "Show all", and how many lines it shows.
    ShowAll(usize),
}

/// What a reader opened or folded.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Folds {
    /// activity sections explicitly collapsed by the reader.
    #[serde(default)]
    pub(super) activities: FxHashSet<Key>,
    pub(super) setup: rustc_hash::FxHashSet<usize>,
    /// Tool calls whose output, or child, shows.
    pub(super) calls: rustc_hash::FxHashSet<Key>,
    /// Runs of calls shown one per line, by their first item.
    pub(super) runs: rustc_hash::FxHashSet<Key>,
    /// Turns shown open, by entry; the others show as one line.
    pub(super) open: rustc_hash::FxHashSet<usize>,
    /// Prompts and open calls that show all of their text, not only its
    /// start.
    pub(super) full: rustc_hash::FxHashSet<Key>,
    /// explicit previews survive replay; automatically opened answers do not become saved choices.
    #[serde(default)]
    pub(super) preview: rustc_hash::FxHashSet<Key>,
    #[serde(skip)]
    pub(super) auto_full: rustc_hash::FxHashSet<Key>,
    /// the newest answer is never a collapsible preview.
    #[serde(skip)]
    pub(super) latest: Option<Key>,
    /// Structured results shown as raw output, or programs shown as source,
    /// independently of the text cap.
    pub(super) raw: rustc_hash::FxHashSet<Key>,
    /// Process origins explicitly opened as their original tool observations.
    #[serde(default)]
    pub(super) shells: rustc_hash::FxHashSet<Key>,
    #[serde(default)]
    pub(super) mcp_sections: rustc_hash::FxHashSet<(Key, u8)>,
    /// Plans the reader opened or folded, by their first call: a plan is
    /// open while its turn runs, and folds once the turn ends.
    pub(super) plans: rustc_hash::FxHashSet<Key>,
    /// Files and cases of test runs the reader opened or folded, by call,
    /// file, and case: those that failed open, the others fold.
    pub(super) tests: rustc_hash::FxHashSet<(Key, usize, Option<usize>)>,
    /// Diagrams shown as their source, by message and source hash.
    pub(super) sources: rustc_hash::FxHashSet<(Key, u64)>,
}

impl Folds {
    pub(super) fn text_full(&self, key: Key) -> bool {
        self.latest == Some(key)
            || self.full.contains(&key)
            || (self.auto_full.contains(&key) && !self.preview.contains(&key))
    }

    pub(super) fn plan_open(&self, turn: &Turn, key: Key) -> bool {
        turn.end.is_none() != self.plans.contains(&key)
    }

    /// Whether a call's tests show their files: those of a run that
    /// failed do until the reader folds them, the others once opened.
    pub(super) fn tests_open(&self, key: Key, failed: bool) -> bool {
        failed != self.calls.contains(&key)
    }

    pub(super) fn test_open(&self, row: TestRow, failed: bool) -> bool {
        failed != self.tests.contains(&(row.key(), row.file, row.case))
    }

    /// Whether a file-edit diff is within the session directory.
    pub(super) fn diff_inside(cwd: &str, path: &str) -> bool {
        // rows are rebuilt on every update: plain paths compare as bytes.
        if !cwd.starts_with('/') || path.is_empty() {
            return false;
        }
        // one pass over the bytes: three substring searches per path cost
        // more than the rest of a replay's row building.
        let plain = |p: &str| {
            !p.as_bytes().windows(2).enumerate().any(|(i, w)| {
                w == b".." || w == b"//" || (w == b"/." && p.as_bytes().get(i + 2) == Some(&b'/'))
            })
        };
        if plain(cwd) && plain(path) && !path.starts_with("./") {
            let Some(rest) = path.strip_prefix('/') else {
                return true;
            };
            let root = cwd.trim_end_matches('/').trim_start_matches('/');
            return rest == root
                || root.is_empty()
                || rest
                    .strip_prefix(root)
                    .is_some_and(|tail| tail.starts_with('/'));
        }
        let cwd = Path::new(cwd);
        let path = Path::new(path);
        if !cwd.is_absolute() || path.as_os_str().is_empty() {
            return false;
        }
        // ordinary paths need no owned buffers; only parent steps need resolution.
        if !cwd
            .components()
            .chain(path.components())
            .any(|part| part == Component::ParentDir)
        {
            return !path.is_absolute() || path.starts_with(cwd);
        }
        let Some(root) = normalized_absolute(cwd, Path::new("/")) else {
            return false;
        };
        let (Some(path), Some(path_without_escape)) = (
            normalized_absolute(path, cwd),
            normalized_beneath(path, cwd, &root),
        ) else {
            return false;
        };
        path.starts_with(root) && path_without_escape
    }

    /// Whether a file-edit diff shows unless the reader chose otherwise.
    pub(super) fn diff_open(&self, key: Key, cwd: &str, tool: &ev_protocol::ToolCallItem) -> bool {
        Self::diff_default(cwd, tool) != self.calls.contains(&key)
    }

    /// Whether a file-edit diff shows before the reader chooses: when it
    /// edits a file within the session directory.
    pub(super) fn diff_default(cwd: &str, tool: &ev_protocol::ToolCallItem) -> bool {
        let path = tool
            .result
            .as_ref()
            .and_then(|result| result.facts.as_ref())
            .and_then(|facts| facts.edit.as_ref())
            .map(|edit| edit.path.as_str())
            .filter(|path| !path.is_empty())
            .or_else(|| {
                tool.call
                    .arguments
                    .get("path")
                    .and_then(|path| path.as_str())
            });
        path.is_some_and(|path| Self::diff_inside(cwd, path))
    }
}

/// Resolves a path only when its components never escape `base`.
fn normalized_beneath(path: &Path, base: &Path, root: &Path) -> Option<bool> {
    let mut resolved = if path.is_absolute() {
        PathBuf::from("/")
    } else {
        base.to_path_buf()
    };
    let mut escaped = false;
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
                escaped |= !resolved.starts_with(root);
            }
            Component::Normal(part) => resolved.push(part),
            Component::Prefix(_) => return None,
        }
    }
    Some(!escaped)
}

/// Resolves components lexically without probing the filesystem.
fn normalized_absolute(path: &Path, base: &Path) -> Option<PathBuf> {
    let mut resolved = if path.is_absolute() {
        PathBuf::from("/")
    } else {
        base.to_path_buf()
    };
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
            }
            Component::Normal(part) => resolved.push(part),
            Component::Prefix(_) => return None,
        }
    }
    Some(resolved)
}

/// Tool cards built once per result, and the line counts of diffs not
/// built yet, which every layout of open turns needs again.
#[derive(Default)]
pub(super) struct ToolCache {
    // looked up for every call on each relayout of open turns: our own
    // keys need no SipHash.
    views: RefCell<FxHashMap<(Key, bool, bool), Rc<ToolView>>>,
    diff_lens: RefCell<FxHashMap<(Key, bool), usize>>,
    failures: RefCell<FxHashMap<Key, bool>>,
    /// Whether each call's diff is within the session directory, worked
    /// out once: every layout of open turns asks again.
    diff_inside: RefCell<FxHashMap<(Key, bool), bool>>,
    raw_focus: RefCell<FxHashMap<Key, gpui::FocusHandle>>,
    grouping: RefCell<FxHashMap<Key, Vec<(usize, usize)>>>,
    #[cfg(test)]
    pub(super) protection_passes: std::cell::Cell<usize>,
}

impl ToolCache {
    /// classify only inspected scopes; the first inspection conservatively
    /// protects old rows rather than priming every historical turn on reset.
    pub(super) fn grouping_changed(
        &self,
        transcript: &Transcript,
        children: &HashMap<(usize, usize), Child>,
        folds: &Folds,
        visible: Option<Key>,
        from: usize,
        originals: bool,
    ) -> bool {
        let scopes: FxHashSet<_> = folds
            .calls
            .iter()
            .chain(&folds.runs)
            .copied()
            .chain(visible)
            .filter(|key| key.row_entry() >= from)
            .map(|key| Key { item: 0, ..key })
            .collect();
        let mut grouping = self.grouping.borrow_mut();
        grouping.retain(|key, _| scopes.contains(key));
        let mut changed = false;
        for &key in &scopes {
            let source = key.call.map_or(Some(transcript), |call| {
                children.get(&call).map(|child| &child.transcript)
            });
            let Some(Entry::Turn(turn)) = source.and_then(|source| source.entries.get(key.entry))
            else {
                grouping.remove(&key);
                continue;
            };
            let mut runs = Vec::new();
            each_run_with(
                turn,
                source.map(|transcript| RunContext {
                    transcript,
                    folds,
                    key,
                    originals,
                }),
                |item, tool| self.failed(Key { item, ..key }, tool),
                |run| {
                    runs.push(run);
                    ControlFlow::Continue(())
                },
            );
            if grouping.get(&key) != Some(&runs) {
                changed = true;
                grouping.insert(key, runs);
            }
        }
        changed
    }

    #[cfg(test)]
    pub(super) fn grouping_cache_sizes(&self) -> (usize, usize) {
        (self.grouping.borrow().len(), self.failures.borrow().len())
    }

    pub(super) fn raw_focus(&self, key: Key, cx: &mut gpui::App) -> gpui::FocusHandle {
        self.raw_focus
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Completed calls never change; pending calls must not hide a later failure.
    pub(super) fn failed(&self, key: Key, tool: &ev_protocol::ToolCallItem) -> bool {
        if tool.result.is_none() {
            return false;
        }
        *self
            .failures
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| tools::failed(&tool.call, tool.result.as_ref()))
    }

    /// Keeps only the entries of calls `keep` accepts.
    pub(super) fn retain(&self, mut keep: impl FnMut(&Key) -> bool) {
        self.grouping.borrow_mut().retain(|key, _| keep(key));
        self.failures.borrow_mut().retain(|key, _| keep(key));
        self.raw_focus.borrow_mut().retain(|key, _| keep(key));
        self.views.borrow_mut().retain(|(key, _, _), _| keep(key));
        self.diff_lens.borrow_mut().retain(|(key, _), _| keep(key));
        self.diff_inside
            .borrow_mut()
            .retain(|(key, _), _| keep(key));
    }

    pub(super) fn clear(&self) {
        self.grouping.borrow_mut().clear();
        self.failures.borrow_mut().clear();
        self.raw_focus.borrow_mut().clear();
        self.views.borrow_mut().clear();
        self.diff_lens.borrow_mut().clear();
        self.diff_inside.borrow_mut().clear();
    }
}

/// What a tool card shows, built once per result.
pub(super) struct ToolView {
    pub(super) status: tools::Status,
    pub(super) body: tools::Body,
    pub(super) tests: Option<tools::Tests>,
    pub machines: Option<Vec<tools::Machine>>,
    pub browser: Option<tools::BrowserSnapshot>,
    pub sessions: Option<tools::SessionResult>,
    /// The readable coordination summary, parsed once rather than per frame.
    pub coordination: Option<String>,
    pub mcp: Option<tools::mcp::Preview>,
}

/// The tool that asks the reader questions.
const ASK: &str = "ask";

/// The most children the open timeline follows beyond those shown in
/// place, so a session with many subagents stays cheap.
const TIMELINE_CHILDREN: usize = 32;

/// Whether an item joins runs: a subagent call with a child stands on
/// its own line, so that it can open in place, an ask call shows as its
/// questions, and a test run that failed shows its failures.
fn joins_runs(
    item: &Item,
    shell_safe: bool,
    _failed: impl FnOnce(&ev_protocol::ToolCallItem) -> bool,
) -> bool {
    matches!(item, Item::Tool(tool) if tool.child.is_none() && tool.call.name != ASK
        && tool.call.name != "codemode"
        && !tools::is_mcp(&tool.call)
        && (!matches!(tool.call.name.as_str(), "shell" | "experiment") || shell_safe)
        && tool.result.as_ref().is_none_or(|r| r.attachments.is_none()
            && !r.interrupted && (!r.failed || r.skipped)))
        && test_facts(Some(item)).is_none_or(|t| t.totals.failed == 0)
}

/// only completed foreground origins with structured success may disappear in a run.
fn foreground_shell(t: &Transcript, entry: usize, index: usize, item: &Item) -> bool {
    let Item::Tool(tool) = item else { return false };
    let action = tool.call.arguments.get("action");
    if !matches!(tool.call.name.as_str(), "shell" | "experiment")
        || action.is_some_and(|action| action.as_str() != Some("run"))
    {
        return false;
    }
    let Some(result) = &tool.result else {
        return false;
    };
    if result.failed
        || result.interrupted
        || result.skipped
        || result.attachments.is_some()
        || result
            .facts
            .as_ref()
            .and_then(|f| f.tests.as_ref())
            .is_some_and(|tests| tests.totals.failed > 0)
        || !result
            .facts
            .as_ref()
            .and_then(|f| f.shell.as_ref())
            .is_some_and(|shell| !shell.background && shell.exit_code == Some(0))
    {
        return false;
    }
    let at = (entry, index);
    t.shells.process(at).is_some_and(|process| {
        process.origin == at
            && !process
                .observations
                .iter()
                .any(|observation| observation.running == Some(true))
    })
}

/// Whether an item is an ask call whose questions the turn shows.
fn shown_as_question(turn: &Turn, item: &Item) -> bool {
    let Item::Tool(tool) = item else { return false };
    tool.call.name == ASK
        && turn.items.iter().any(
            |i| matches!(i, Item::Question { question, .. } if question.call_id == tool.call.id),
        )
}

fn is_plan(item: &Item) -> bool {
    matches!(item, Item::Tool(tool) if tool.is_plan())
}

/// The turn's first plan call, where its plan shows; later plan calls
/// update that plan in place.
fn first_plan(turn: &Turn) -> Option<usize> {
    turn.items.iter().position(is_plan)
}

/// The runs of a turn, as [`each_run`] finds them.
#[cfg(test)]
pub(super) fn runs(turn: &Turn) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    runs_into(turn, &mut runs);
    runs
}

/// The runs of a turn into `runs`, which it clears first.
#[cfg(test)]
fn runs_into(turn: &Turn, runs: &mut Vec<(usize, usize)>) {
    runs.clear();
    each_run(turn, |run| {
        runs.push(run);
        ControlFlow::Continue(())
    });
}

/// Calls `f` with each run of four or more tool calls in a row, as an
/// item range, in order, until it breaks. The first plan call stands
/// apart, and later ones neither join nor end a run.
#[cfg(test)]
fn each_run(turn: &Turn, mut f: impl FnMut((usize, usize)) -> ControlFlow<()>) {
    each_run_with(
        turn,
        None,
        |_, tool| tools::failed(&tool.call, tool.result.as_ref()),
        &mut f,
    );
}

/// all consumers use the same visible item sequence, including child turns.
#[derive(Clone, Copy)]
pub(super) struct RunContext<'a> {
    pub(super) transcript: &'a Transcript,
    pub(super) folds: &'a Folds,
    pub(super) key: Key,
    pub(super) originals: bool,
}

impl RunContext<'_> {
    pub(super) fn hidden(self, item: usize) -> bool {
        super::terminal::consumed(
            self.transcript,
            self.folds,
            Key { item, ..self.key },
            self.originals,
        )
    }

    fn command(self, item: usize, value: &Item) -> bool {
        foreground_shell(self.transcript, self.key.entry, item, value)
    }
}

fn each_run_with(
    turn: &Turn,
    source: Option<RunContext<'_>>,
    failed: impl Fn(usize, &ev_protocol::ToolCallItem) -> bool,
    mut f: impl FnMut((usize, usize)) -> ControlFlow<()>,
) {
    let plan = first_plan(turn);
    let hidden = |index| source.is_some_and(|source| source.hidden(index));
    let command = |index, item: &Item| source.is_some_and(|source| source.command(index, item));
    // preserve mixed runs of four; shorter segments may contain command pairs.
    let mut emit = |first, end, calls| {
        if calls >= 4 {
            return f((first, end));
        }
        let mut commands = None;
        for index in first..=end {
            if index < end
                && (hidden(index) || (is_plan(&turn.items[index]) && Some(index) != plan))
            {
                continue;
            }
            if index < end && command(index, &turn.items[index]) {
                let (start, count) = commands.unwrap_or((index, 0));
                commands = Some((start, count + 1));
            } else if let Some((start, count)) = commands.take()
                && count >= 2
                && f((start, index)).is_break()
            {
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    };
    let mut open = None;
    for (index, item) in turn.items.iter().enumerate() {
        if hidden(index) || (is_plan(item) && Some(index) != plan) {
            continue;
        }
        if joins_runs(item, command(index, item), |tool| failed(index, tool)) && !is_plan(item) {
            let (first, calls) = open.unwrap_or((index, 0));
            open = Some((first, calls + 1));
        } else if let Some((first, calls)) = open.take()
            && emit(first, index, calls).is_break()
        {
            return;
        }
    }
    if let Some((first, calls)) = open {
        let _ = emit(first, turn.items.len(), calls);
    }
}

/// Cache-aware lookup for rendering and reveal paths; `key` scopes the turn.
pub(super) fn find_run_with(
    context: RunContext<'_>,
    turn: &Turn,
    views: &ToolCache,
    pick: impl Fn((usize, usize)) -> bool,
) -> Option<(usize, usize)> {
    let mut found = None;
    each_run_with(
        turn,
        Some(context),
        |item, tool| {
            views.failed(
                Key {
                    item,
                    ..context.key
                },
                tool,
            )
        },
        |run| {
            if pick(run) {
                found = Some(run);
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        },
    );
    found
}

pub(super) fn run_end_with(context: RunContext<'_>, turn: &Turn, views: &ToolCache) -> usize {
    find_run_with(context, turn, views, |r| r.0 == context.key.item)
        .map_or(context.key.item, |r| r.1)
}

/// Buffers that the steps of one turn after another reuse.
#[derive(Default)]
struct Scratch {
    steps: Vec<Step>,
    runs: Vec<(usize, usize)>,
}

// the index is in emitted rows or steps, after child filtering.
struct RunEnd {
    index: usize,
    end: usize,
}

/// The steps of one turn into `scratch.steps`: its items, with runs of
/// calls as one step and, when `open` says a run is open, its calls
/// under it.
#[cfg(test)]
fn steps(turn: &Turn, entry: usize, open: impl Fn(usize) -> bool, scratch: &mut Scratch) {
    steps_with(turn, entry, open, scratch, None, None, false);
}

fn steps_with(
    turn: &Turn,
    entry: usize,
    open: impl Fn(usize) -> bool,
    scratch: &mut Scratch,
    cache: Option<(&ToolCache, Key)>,
    source: Option<RunContext<'_>>,
    unified: bool,
) {
    let Scratch { steps, runs } = scratch;
    runs.clear();
    if !unified {
        each_run_with(
            turn,
            source,
            |item, tool| {
                cache.map_or_else(
                    || tools::failed(&tool.call, tool.result.as_ref()),
                    |(views, key)| views.failed(Key { item, ..key }, tool),
                )
            },
            |run| {
                runs.push(run);
                ControlFlow::Continue(())
            },
        );
    }
    steps.clear();
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    let mut item = 0;
    let mut run = 0;
    while item < turn.items.len() {
        if let Some(&(start, end)) = runs.get(run).filter(|r| r.0 == item) {
            run += 1;
            steps.push(Step::Run(entry, start));
            if open(start) {
                let calls = (start..end)
                    .filter(|i| !is_plan(&turn.items[*i]) && !source.is_some_and(|s| s.hidden(*i)));
                steps.extend(calls.map(|i| Step::Nested(entry, i)));
            }
            item = end;
            continue;
        }
        if Some(item) == plan {
            steps.push(Step::Plan(entry, item));
        } else if !is_plan(&turn.items[item])
            && !matches!(
                &turn.items[item],
                Item::Note(ev_protocol::Note::ForkCreated {
                    anchor: Some(_),
                    ..
                })
            )
            && !shown_as_question(turn, &turn.items[item])
            && !matches!(&turn.items[item], Item::Thinking { text, .. } if text.trim().is_empty())
        {
            steps.push(Step::Item(entry, item));
        }
        item += 1;
    }
    // receipts keep their append-only item keys, but follow the message they name.
    for (item, value) in turn.items.iter().enumerate().rev() {
        let Item::Note(ev_protocol::Note::ForkCreated {
            anchor: Some(anchor),
            ..
        }) = value
        else {
            continue;
        };
        let containing_run = runs
            .iter()
            .find(|(start, end)| start <= anchor && anchor < end);
        let position = steps.iter().rposition(|step| match step {
            Step::Item(_, i) | Step::Nested(_, i) | Step::Plan(_, i) => i == anchor,
            Step::Run(_, i) => containing_run.is_some_and(|(start, _)| start == i),
            _ => false,
        });
        if let Some(position) = position {
            steps.insert(position + 1, Step::Item(entry, item));
        } else {
            steps.push(Step::Item(entry, item));
        }
    }
}

/// The steps a child shows under its call: what it did and said, without
/// the task it was given, which the call already shows.
#[cfg(test)]
fn child_steps(t: &Transcript, folds: &Folds, call: (usize, usize), originals: bool) -> Vec<Step> {
    child_steps_with(t, folds, call, None, originals)
}

#[cfg(test)]
fn child_steps_with(
    t: &Transcript,
    folds: &Folds,
    call: (usize, usize),
    views: Option<&ToolCache>,
    originals: bool,
) -> Vec<Step> {
    child_steps_with_ranges::<false>(t, folds, call, views, originals, false).0
}

fn child_steps_with_ranges<const RECORD: bool>(
    t: &Transcript,
    folds: &Folds,
    call: (usize, usize),
    views: Option<&ToolCache>,
    originals: bool,
    unified: bool,
) -> (Vec<Step>, Vec<RunEnd>) {
    let mut all = Vec::new();
    let mut run_ends = Vec::new();
    let mut scratch = Scratch::default();
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        let open = |start| folds.runs.contains(&Key::child(call, entry, start));
        steps_with(
            turn,
            entry,
            open,
            &mut scratch,
            views.map(|v| (v, Key::child(call, entry, 0))),
            Some(RunContext {
                transcript: t,
                folds,
                key: Key::child(call, entry, 0),
                originals,
            }),
            unified,
        );
        if RECORD {
            run_ends.reserve(scratch.runs.len());
        }
        let mut ranges = scratch.runs.iter();
        for &step in &scratch.steps {
            if matches!(step, Step::Item(_, i) if matches!(turn.items[i], Item::User { .. })
                || super::terminal::consumed(t, folds, Key::child(call, entry, i), originals))
            {
                continue;
            }
            if RECORD && let Step::Run(_, start) = step {
                let &(range_start, end) = ranges.next().expect("a range for each run step");
                debug_assert_eq!(range_start, start);
                run_ends.push(RunEnd {
                    index: all.len(),
                    end,
                });
            }
            all.push(step);
        }
    }
    if all.is_empty() {
        all.push(Step::Empty);
    }
    (all, run_ends)
}

/// What an explicitly inspected test card shows, from the cache or built once.
#[cfg(test)]
pub(super) fn tool_view(
    views: &ToolCache,
    key: Key,
    tool: &ev_protocol::ToolCallItem,
) -> Rc<ToolView> {
    tool_view_with(views, key, tool, true)
}

/// Collapsed MCP cards keep only status; inspection is built on demand.
pub(super) fn tool_view_with(
    views: &ToolCache,
    key: Key,
    tool: &ev_protocol::ToolCallItem,
    details: bool,
) -> Rc<ToolView> {
    let result = tool.result.as_ref();
    let details = details || !tools::is_mcp(&tool.call);
    views
        .views
        .borrow_mut()
        .entry((key, result.is_some(), details))
        .or_insert_with(|| {
            Rc::new(ToolView {
                status: tools::status(&tool.call, result),
                body: if details {
                    tools::body(&tool.call, result)
                } else {
                    tools::Body::Text(String::new())
                },
                tests: tools::tests(&tool.call, result),
                machines: tools::machines(&tool.call, result),
                browser: tools::browser_snapshot(&tool.call, result),
                sessions: tools::session_result(&tool.call, result),
                coordination: tools::coordination_summary(&tool.call, result),
                mcp: tools::mcp::preview(&tool.call, result),
            })
        })
        .clone()
}

/// The rows of the entries from `from` on, with the diffs of `views`.
#[cfg(test)]
pub(super) fn rows_with(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
) -> Vec<Row> {
    rows_with_originals(t, folds, children, views, from, false)
}

#[cfg(test)]
pub(super) fn rows_with_originals(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
) -> Vec<Row> {
    rows_with_ranges::<false>(t, folds, children, views, from, originals, false).0
}

fn rows_with_ranges<const RECORD: bool>(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
    unified: bool,
) -> (Vec<Row>, Vec<RunEnd>) {
    let mut rows = Vec::new();
    let mut run_ends = Vec::new();
    let mut scratch = Scratch::default();
    let cwd = &t.state.session.cwd;
    for (entry, e) in t.entries.iter().enumerate().skip(from) {
        let turn = match e {
            Entry::Turn(turn) => turn,
            Entry::Setup(_) => {
                rows.push(Row::Setup(entry));
                if folds.setup.contains(&entry) {
                    rows.push(Row::SetupDetails(entry));
                }
                continue;
            }
            Entry::Note(_) => {
                rows.push(Row::Note(entry));
                continue;
            }
        };
        rows.push(Row::Turn(entry));
        if !folds.open.contains(&entry) {
            if turn
                .end
                .as_ref()
                .is_some_and(|(_, end)| end.reason == ev_protocol::EndReason::Compaction)
            {
                rows.push(Row::TurnEnd(entry));
            }
            continue;
        }
        let open = |start| folds.runs.contains(&Key::top(entry, start));
        steps_with(
            turn,
            entry,
            open,
            &mut scratch,
            Some((views, Key::top(entry, 0))),
            Some(RunContext {
                transcript: t,
                folds,
                key: Key::top(entry, 0),
                originals,
            }),
            unified,
        );
        if RECORD {
            run_ends.reserve(scratch.runs.len());
        }
        let mut ranges = scratch.runs.iter();
        for &step in &scratch.steps {
            match step {
                Step::Activity(e, i) => rows.push(Row::Activity(e, i)),
                Step::Run(e, i) => {
                    if RECORD {
                        let &(start, end) = ranges.next().expect("a range for each run step");
                        debug_assert_eq!(start, i);
                        run_ends.push(RunEnd {
                            index: rows.len(),
                            end,
                        });
                    }
                    rows.push(Row::Run(e, i));
                }
                Step::Nested(e, i) => {
                    rows.push(Row::Nested(e, i));
                    tool_detail_rows(turn, folds, views, (e, i), cwd, true, &mut rows);
                }
                Step::Plan(e, i) => rows.push(Row::Plan(e, i)),
                Step::Item(e, i) => {
                    if super::terminal::consumed(t, folds, Key::top(e, i), originals) {
                        continue;
                    }
                    rows.push(Row::Item(e, i));
                    tool_detail_rows(turn, folds, views, (e, i), cwd, false, &mut rows);
                    let child = children.get(&(e, i));
                    if let Some(child) = child.filter(|_| folds.calls.contains(&Key::top(e, i))) {
                        let (steps, child_runs) = child_steps_with_ranges::<RECORD>(
                            &child.transcript,
                            folds,
                            (e, i),
                            Some(views),
                            originals,
                            unified,
                        );
                        let offset = rows.len();
                        run_ends.extend(child_runs.into_iter().map(|run| RunEnd {
                            index: offset + run.index,
                            end: run.end,
                        }));
                        rows.extend(steps.into_iter().map(|s| Row::Child((e, i), s)));
                    }
                }
                Step::Empty => {}
            }
        }
        if turn.end.is_some() {
            rows.push(Row::TurnEnd(entry));
        }
    }
    (rows, run_ends)
}

/// The tests a finished shell call reported, when the call has them.
fn test_facts(item: Option<&Item>) -> Option<&ev_protocol::TestFacts> {
    let Some(Item::Tool(tool)) = item else {
        return None;
    };
    let result = tool
        .result
        .as_ref()
        .filter(|r| !r.failed && !r.interrupted)?;
    let tests = result.facts.as_ref()?.tests.as_ref()?;
    (tool.call.name == "shell" && tests.totals.tests > 0).then_some(tests)
}

/// The files of the tests a call ran, while they show, and the cases of
/// the files that are open.
fn test_rows(
    turn: &Turn,
    folds: &Folds,
    (entry, item): (usize, usize),
    nested: bool,
    rows: &mut Vec<Row>,
) {
    let Some(tests) = test_facts(turn.items.get(item)) else {
        return;
    };
    if !folds.tests_open(Key::top(entry, item), tests.totals.failed > 0) {
        return;
    }
    for (file, f) in tests.files.iter().enumerate() {
        let row = TestRow {
            entry,
            item,
            file,
            case: None,
            nested,
        };
        rows.push(Row::Test(row));
        if folds.test_open(row, f.failed() > 0) {
            rows.extend((0..f.cases.len()).map(|case| {
                Row::Test(TestRow {
                    case: Some(case),
                    ..row
                })
            }));
        }
    }
}

/// a call's test details followed by its visible diff lines.
fn tool_detail_rows(
    turn: &Turn,
    folds: &Folds,
    views: &ToolCache,
    (entry, item): (usize, usize),
    cwd: &str,
    nested: bool,
    rows: &mut Vec<Row>,
) {
    test_rows(turn, folds, (entry, item), nested, rows);
    let Some(Item::Tool(tool)) = turn.items.get(item) else {
        return;
    };
    let key = Key::top(entry, item);
    if !tools::has_diff(&tool.call, tool.result.as_ref()) {
        return;
    }
    let inside = *views
        .diff_inside
        .borrow_mut()
        .entry((key, tool.result.is_some()))
        .or_insert_with(|| Folds::diff_default(cwd, tool));
    if inside == folds.calls.contains(&key) {
        return;
    }
    // a diff is built when its rows draw; counting its lines is cheaper,
    // which matters when a long session opens with its turns open. the
    // count is kept: every layout of open turns needs it again.
    let cached = (key, tool.result.is_some());
    let built = views
        .views
        .borrow()
        .get(&(key, tool.result.is_some(), true))
        .map(|view| match &view.body {
            tools::Body::Diff(diff) => Some(diff.lines.len()),
            _ => None,
        });
    let lines = match built {
        Some(Some(lines)) => lines,
        Some(None) => return,
        None => *views
            .diff_lens
            .borrow_mut()
            .entry(cached)
            .or_insert_with(|| tools::diff_len(&tool.call, tool.result.as_ref())),
    };
    let (count, hidden) = diff::split_shown(lines, folds.full.contains(&key));
    let total = count + usize::from(hidden > 0);
    let lines = (0..count).map(DiffLine::Line);
    let more = (hidden > 0).then_some(DiffLine::ShowAll(hidden));
    rows.extend(lines.chain(more).enumerate().map(|(n, line)| {
        Row::Diff(DiffRow {
            entry,
            item,
            nested,
            line,
            edge: diff::Edge {
                first: n == 0,
                last: n + 1 == total,
            },
        })
    }));
}

/// The subagent calls whose children to follow: those the reader opened
/// and, once the stream is live, those that run.
pub(super) fn wanted_children(
    t: &Transcript,
    folds: &Folds,
    live: bool,
    timeline: bool,
    changes: bool,
) -> Vec<((usize, usize), ev_protocol::Child)> {
    let mut wanted = Vec::new();
    let mut extra = 0;
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        for (item, i) in turn.items.iter().enumerate() {
            let Item::Tool(tool) = i else { continue };
            let Some(child) = &tool.child else { continue };
            let durable = t.state.delegations.iter().find(|d| d.call == tool.call.id);
            if durable.is_none()
                && t.state.delegations.iter().any(|d| {
                    child.session.starts_with(&d.child) || d.child.starts_with(&child.session)
                })
            {
                continue;
            }
            let running = live
                && durable.map_or(turn.end.is_none() && tool.result.is_none(), |d| {
                    !d.terminal()
                });
            // the Changes view shows what every child changed.
            if running || changes || folds.calls.contains(&Key::top(entry, item)) {
                wanted.push(((entry, item), child.clone()));
            } else if timeline && extra < TIMELINE_CHILDREN {
                // the timeline shows what every child did.
                extra += 1;
                wanted.push(((entry, item), child.clone()));
            }
        }
    }
    wanted
}

/// Whether a step of a child sits tight against the step before it.
pub(super) fn step_quiet(t: &Transcript, step: Step) -> bool {
    match step {
        Step::Item(e, i) => matches!(
            t.entries.get(e),
            Some(Entry::Turn(turn)) if matches!(turn.items.get(i), Some(Item::Tool(_) | Item::Approval { .. }))
        ),
        Step::Activity(..) | Step::Run(..) | Step::Nested(..) | Step::Empty => true,
        Step::Plan(..) => false,
    }
}

/// What can change in a row once it is shown: a turn ends or folds, a
/// run grows or opens, a call gets its result or shows it, an approval
/// gets its decision.
#[cfg(test)]
pub(super) fn shape(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    row: Row,
) -> u64 {
    shape_with(t, folds, children, row, None)
}

#[cfg(test)]
pub(super) fn shape_with(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    row: Row,
    views: Option<&ToolCache>,
) -> u64 {
    shape_with_originals(t, folds, children, row, views, false)
}

/// display projection uses a single activity disclosure, independent of raw runs.
pub(super) fn shaped_rows_with_originals(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
) -> Vec<(Row, u64)> {
    let (rows, run_ends) =
        rows_with_ranges::<true>(t, folds, children, views, from, originals, true);
    let mut run_ends = run_ends.into_iter();
    let shaped = rows
        .into_iter()
        .enumerate()
        .map(|(index, row)| {
            let shape = match row {
                Row::Run(entry, item) | Row::Child(_, Step::Run(entry, item)) => {
                    let run = run_ends.next().expect("an end for every projected run");
                    debug_assert_eq!(run.index, index);
                    let (source, key) = match row {
                        Row::Child(call, _) => {
                            (&children[&call].transcript, Key::child(call, entry, item))
                        }
                        _ => (t, Key::top(entry, item)),
                    };
                    let Entry::Turn(turn) = &source.entries[entry] else {
                        unreachable!("projected runs belong to turns")
                    };
                    run_shape_with_end(
                        turn,
                        RunContext {
                            transcript: source,
                            folds,
                            key,
                            originals,
                        },
                        run.end,
                    )
                }
                _ => shape_with_originals(t, folds, children, row, Some(views), originals),
            };
            (row, shape)
        })
        .collect();
    activity_rows(t, folds, children, shaped, originals, from, Some(views))
}

/// source ranges, not rendered rows, define counts and stable first-item keys.
pub(super) fn activity_ranges(turn: &Turn) -> Vec<(usize, usize)> {
    let eligible = |item: &Item| activity_eligible(turn, item);
    let mut ranges = Vec::new();
    let mut start = None;
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    for (i, item) in turn.items.iter().enumerate() {
        // later plan updates have no row and are transparent to inner runs too.
        if is_plan(item) && Some(i) != plan {
            continue;
        }
        if eligible(item) {
            start.get_or_insert(i);
        } else if let Some(first) = start.take() {
            ranges.push((first, i));
        }
    }
    if let Some(first) = start {
        ranges.push((first, turn.items.len()));
    }
    ranges
}

fn activity_eligible(turn: &Turn, item: &Item) -> bool {
    match item {
        Item::Thinking { text, .. } => !text.trim().is_empty(),
        Item::Tool(_) => !is_plan(item) && !shown_as_question(turn, item),
        _ => false,
    }
}

#[cfg(test)]
fn activity_label(turn: &Turn, start: usize) -> String {
    activity_label_with(turn, start, None, None)
}

pub(super) fn activity_summary<'a>(
    turn: &'a Turn,
    start: usize,
    context: Option<RunContext<'_>>,
    views: Option<&ToolCache>,
) -> ActivitySummary<'a> {
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    let end = turn.items[start..]
        .iter()
        .enumerate()
        .position(|(n, item)| {
            !activity_eligible(turn, item) && (!is_plan(item) || Some(start + n) == plan)
        })
        .map_or(turn.items.len(), |n| start + n);
    let (mut calls, mut thinking, mut failed, mut live) = (Vec::new(), 0, 0, false);
    for (index, item) in turn.items[start..end].iter().enumerate() {
        let index = start + index;
        if context.is_some_and(|c| c.hidden(index)) {
            continue;
        }
        match item {
            Item::Thinking { ended, .. } => {
                thinking += 1;
                live |= !ended;
            }
            Item::Tool(tool) if !is_plan(item) => {
                calls.push(tool);
                let mut tool_failed = match (context, views) {
                    (Some(context), Some(views)) => views.failed(
                        Key {
                            item: index,
                            ..context.key
                        },
                        tool,
                    ),
                    _ => tools::failed(&tool.call, tool.result.as_ref()),
                };
                let process =
                    context.and_then(|c| c.transcript.shells.process((c.key.entry, index)));
                let lifetime = context.and_then(|c| {
                    process.and_then(|p| c.transcript.state.shell_processes.get(&p.id))
                });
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
        thinking,
        failed,
        live,
    }
}

pub(super) fn activity_group(
    turn: &Turn,
    context: RunContext<'_>,
    views: Option<&ToolCache>,
) -> bool {
    let summary = activity_summary(turn, context.key.item, Some(context), views);
    summary.calls.len() + summary.thinking >= 2
}

pub(super) struct ActivitySummary<'a> {
    pub calls: Vec<&'a ev_protocol::ToolCallItem>,
    pub thinking: usize,
    pub failed: usize,
    pub live: bool,
}

#[cfg(test)]
fn activity_label_with(
    turn: &Turn,
    start: usize,
    context: Option<RunContext<'_>>,
    views: Option<&ToolCache>,
) -> String {
    use std::fmt::Write as _;
    let ActivitySummary {
        calls,
        thinking,
        failed,
        live,
    } = activity_summary(turn, start, context, views);
    let mut label = if calls.is_empty() {
        format!("{thinking} thinking")
    } else {
        format!("Activity · {} tools", calls.len())
    };
    if thinking > 0 && !calls.is_empty() {
        write!(label, " · {thinking} thinking").unwrap();
    }
    if failed > 0 {
        write!(label, " · {failed} failed").unwrap();
    }
    if live {
        label.push_str(" · running");
    }
    label
}

fn activity_shape(turn: &Turn, context: RunContext<'_>, views: Option<&ToolCache>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::hash::DefaultHasher::new();
    let summary = activity_summary(turn, context.key.item, Some(context), views);
    (summary.thinking, summary.failed, summary.live).hash(&mut hash);
    crate::cards::run_summary_shape(&summary.calls).hash(&mut hash);
    context
        .folds
        .activities
        .contains(&context.key)
        .hash(&mut hash);
    hash.finish()
}

pub(super) fn activity_key(row: Row) -> Option<Key> {
    match row {
        Row::Activity(e, i) | Row::Item(e, i) | Row::Nested(e, i) | Row::Run(e, i) => {
            Some(Key::top(e, i))
        }
        Row::Test(r) => Some(r.key()),
        Row::Diff(r) => Some(Key::top(r.entry, r.item)),
        Row::Child(
            call,
            Step::Activity(e, i) | Step::Item(e, i) | Step::Nested(e, i) | Step::Run(e, i),
        ) => Some(Key::child(call, e, i)),
        _ => None,
    }
}

pub(super) fn activity_header(key: Key) -> Row {
    match key.call {
        Some(call) => Row::Child(call, Step::Activity(key.entry, key.item)),
        None => Row::Activity(key.entry, key.item),
    }
}

fn activity_rows(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    rows: Vec<(Row, u64)>,
    originals: bool,
    from: usize,
    views: Option<&ToolCache>,
) -> Vec<(Row, u64)> {
    // search retains original rows; explicit reveal opens the containing section.
    let mut owners = FxHashMap::default();
    let mut shapes = FxHashMap::default();
    let projected: FxHashSet<_> = rows
        .iter()
        .filter_map(|(row, _)| activity_key(*row).map(|key| (key.call, key.entry)))
        .collect();
    let mut collect = |source: &Transcript, call: Option<(usize, usize)>| {
        if call.is_some_and(|(entry, _)| entry < from) {
            return;
        }
        for (entry, value) in
            source
                .entries
                .iter()
                .enumerate()
                .skip(if call.is_none() { from } else { 0 })
        {
            if !projected.contains(&(call, entry)) {
                continue;
            }
            let Entry::Turn(turn) = value else { continue };
            for (start, end) in activity_ranges(turn) {
                let key = Key {
                    call,
                    entry,
                    item: start,
                };
                let context = RunContext {
                    transcript: source,
                    folds,
                    key,
                    originals,
                };
                // details and attached children do not make a primary item a group.
                if !activity_group(turn, context, views) {
                    continue;
                }
                shapes.insert(key, activity_shape(turn, context, views));
                for item in start..end {
                    owners.insert(Key { item, ..key }, key);
                }
            }
        }
    };
    collect(t, None);
    for (&call, child) in children {
        collect(&child.transcript, Some(call));
    }
    let mut seen = FxHashSet::default();
    let mut out = Vec::with_capacity(rows.len());
    for (row, shape) in rows {
        let parent = match row {
            Row::Child((e, i), _) => owners.get(&Key::top(e, i)).copied(),
            _ => None,
        };
        let own = activity_key(row).and_then(|key| owners.get(&key).copied());
        let mut hidden = false;
        for key in [parent, own].into_iter().flatten() {
            if seen.insert(key) {
                out.push((activity_header(key), shapes[&key]));
            }
            if !originals && folds.activities.contains(&key) {
                hidden = true;
                break;
            }
        }
        if !hidden {
            // group containment uses the same single level as an open tool run.
            let row = if own.is_some() {
                match row {
                    Row::Item(e, i) => Row::Nested(e, i),
                    Row::Child(call, Step::Item(e, i)) => Row::Child(call, Step::Nested(e, i)),
                    Row::Diff(row) => Row::Diff(DiffRow {
                        nested: true,
                        ..row
                    }),
                    Row::Test(row) => Row::Test(TestRow {
                        nested: true,
                        ..row
                    }),
                    row => row,
                }
            } else {
                row
            };
            out.push((row, shape));
        }
    }
    out
}

pub(super) fn shape_with_originals(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    row: Row,
    views: Option<&ToolCache>,
    originals: bool,
) -> u64 {
    if let Some(Entry::Setup(setup)) = t.entries.get(row_entry(row)) {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        (
            setup.start,
            setup.end,
            setup.failed,
            &setup.commit,
            &setup.path,
            &setup.branch,
            &setup.repository,
            &setup.base_ref,
            setup.error.as_ref().map(|e| (&e.phase, &e.message)),
        )
            .hash(&mut hash);
        folds.setup.contains(&row_entry(row)).hash(&mut hash);
        return hash.finish();
    }
    let Some(Entry::Turn(turn)) = t.entries.get(row_entry(row)) else {
        return 0;
    };
    match row {
        Row::Turn(entry) => {
            u64::from(turn.end.is_some()) | u64::from(folds.open.contains(&entry)) << 1
        }
        Row::Activity(entry, item) => activity_shape(
            turn,
            RunContext {
                transcript: t,
                folds,
                key: Key::top(entry, item),
                originals,
            },
            views,
        ),
        Row::Run(entry, start) => {
            run_shape(t, turn, folds, Key::top(entry, start), views, originals)
        }
        Row::Plan(entry, item) => plan_shape(turn, folds, Key::top(entry, item)),
        Row::Item(entry, item) | Row::Nested(entry, item) => {
            item_shape(turn, folds, Key::top(entry, item))
        }
        Row::Child(call, step) => children.get(&call).map_or(0, |child| {
            step_shape(&child.transcript, folds, call, step, views, originals)
        }),
        Row::Test(row) => test_facts(turn.items.get(row.item))
            .and_then(|t| t.files.get(row.file))
            .map_or(0, |file| {
                let failed = match row.case {
                    None => file.failed() > 0,
                    Some(case) => file
                        .cases
                        .get(case)
                        .is_some_and(ev_protocol::TestCase::failed),
                };
                u64::from(folds.test_open(row, failed))
            }),
        // relayout gives the streaming rows their own shapes; a diff
        // row's place is part of the row.
        Row::Setup(_)
        | Row::SetupDetails(_)
        | Row::TurnEnd(_)
        | Row::Note(_)
        | Row::Stream(..)
        | Row::Compacting(_)
        | Row::Diff(_)
        | Row::Voice(..) => 0,
    }
}

/// The entry of the turn whose streaming text shows, while the running
/// turn is open and the model streams text.
fn stream_entry(t: &Transcript, folds: &Folds, streamed: &Streamed) -> Option<usize> {
    let entry = t.entries.len().checked_sub(1)?;
    let running = matches!(t.entries.get(entry), Some(Entry::Turn(turn)) if turn.end.is_none());
    (running && !streamed.text.trim().is_empty() && folds.open.contains(&entry)).then_some(entry)
}

/// The streaming rows with their shapes, after parsing what the text
/// added: a row per final block, which never changes, then one for the
/// blocks that may, shaped by the text's length.
pub(super) fn stream_rows(
    t: &Transcript,
    folds: &Folds,
    streamed: &Streamed,
    growing: &mut Growing,
) -> Vec<(Row, u64)> {
    let Some(entry) = stream_entry(t, folds, streamed) else {
        return Vec::new();
    };
    growing.update(&streamed.text);
    let [kept, tail] = growing.parts();
    // only source toggles can change a settled diagram's height.
    let source_key = if folds.sources.is_empty() {
        None
    } else {
        stream_key(t)
    };
    let sources = |blocks: &[Block]| {
        source_key.map_or(0, |key| {
            markdown::diagram_hashes(blocks)
                .into_iter()
                .filter(|&hash| folds.sources.contains(&(key, hash)))
                .fold(0, |shape, hash| shape ^ hash)
        })
    };
    if stream_key(t).is_some_and(|key| !folds.text_full(key)) {
        return vec![(
            Row::Stream(entry, usize::MAX),
            streamed.text.len() as u64 ^ sources(kept) ^ sources(tail),
        )];
    }
    let mut rows = Vec::with_capacity(kept.len() + 1);
    rows.extend(
        (0..kept.len()).map(|part| (Row::Stream(entry, part), sources(&kept[part..=part]))),
    );
    if !tail.is_empty() || rows.is_empty() {
        let shape = streamed.text.len() as u64 ^ sources(tail);
        rows.push((Row::Stream(entry, kept.len()), shape));
    }
    rows
}

/// The rows of the lines being spoken, after every entry, each shaped by
/// its text, which grows as it is spoken.
pub(super) fn voice_rows(t: &Transcript, lines: &[ev_client::VoiceLine]) -> Vec<(Row, u64)> {
    use std::hash::{Hash, Hasher};
    let entry = t.entries.len();
    lines
        .iter()
        .enumerate()
        .map(|(ix, line)| {
            let mut hasher = std::hash::DefaultHasher::new();
            (&line.role, &line.text).hash(&mut hasher);
            (Row::Voice(entry, ix), hasher.finish())
        })
        .collect()
}

/// The key the streaming text's message will have once it lands, so that
/// a diagram shown as source while streaming stays so.
pub(super) fn stream_key(t: &Transcript) -> Option<Key> {
    let entry = t.entries.len().checked_sub(1)?;
    match t.entries.get(entry) {
        Some(Entry::Turn(turn)) => Some(Key::top(entry, turn.items.len())),
        _ => None,
    }
}

fn step_shape(
    t: &Transcript,
    folds: &Folds,
    call: (usize, usize),
    step: Step,
    views: Option<&ToolCache>,
    originals: bool,
) -> u64 {
    let (Step::Activity(entry, item)
    | Step::Run(entry, item)
    | Step::Item(entry, item)
    | Step::Nested(entry, item)
    | Step::Plan(entry, item)) = step
    else {
        return 0;
    };
    let Some(Entry::Turn(turn)) = t.entries.get(entry) else {
        return 0;
    };
    let key = Key::child(call, entry, item);
    match step {
        Step::Activity(..) => activity_shape(
            turn,
            RunContext {
                transcript: t,
                folds,
                key,
                originals,
            },
            views,
        ),
        Step::Run(..) => run_shape(t, turn, folds, key, views, originals),
        Step::Plan(..) => plan_shape(turn, folds, key),
        _ => item_shape(turn, folds, key),
    }
}

/// A plan changes with every plan call, and when it opens or folds.
fn plan_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    turn.plan().hash(&mut hasher);
    folds.plan_open(turn, key).hash(&mut hasher);
    hasher.finish()
}

fn run_shape(
    t: &Transcript,
    turn: &Turn,
    folds: &Folds,
    key: Key,
    views: Option<&ToolCache>,
    originals: bool,
) -> u64 {
    let fallback = ToolCache::default();
    let context = RunContext {
        transcript: t,
        folds,
        key,
        originals,
    };
    let end = run_end_with(context, turn, views.unwrap_or(&fallback));
    run_shape_with_end(turn, context, end)
}

fn run_shape_with_end(turn: &Turn, context: RunContext<'_>, end: usize) -> u64 {
    let key = context.key;
    let done = turn.items[key.item..end]
        .iter()
        .enumerate()
        .filter(|(index, i)| {
            !context.hidden(key.item + index)
                && matches!(i, Item::Tool(tool) if !tool.is_plan() && tool.result.is_some())
        })
        .count();
    let open = context.folds.runs.contains(&key);
    (end as u64) << 32 | (done as u64) << 1 | u64::from(open)
}

fn item_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    match turn.items.get(key.item) {
        Some(Item::Tool(tool)) => {
            // a spawn card's height follows its delegation's text.
            let text = if tool.call.name == "subagent" {
                use std::hash::{Hash, Hasher};
                let mut hash = std::hash::DefaultHasher::new();
                tool.result.as_ref().map(|r| &r.text).hash(&mut hash);
                hash.finish() & !127
            } else {
                0
            };
            text | (0..3).fold(0, |bits, section| {
                bits | (u64::from(folds.mcp_sections.contains(&(key, section))) << (4 + section))
            }) | u64::from(tool.result.is_some())
                | u64::from(folds.calls.contains(&key)) << 1
                | u64::from(folds.full.contains(&key)) << 2
                | u64::from(folds.raw.contains(&key)) << 3
        }
        Some(Item::Approval { decision, .. }) => {
            u64::from(decision.is_some()) | u64::from(folds.full.contains(&key)) << 1
        }
        Some(Item::Question { answer, .. }) => {
            u64::from(answer.is_some()) | u64::from(folds.calls.contains(&key)) << 1
        }
        Some(Item::User { .. }) => u64::from(folds.full.contains(&key)),
        Some(Item::Thinking {
            text,
            ended,
            interrupted,
            truncated,
            ..
        }) => {
            let open = folds.calls.contains(&key);
            u64::from(open)
                | (u64::from(*ended) << 1)
                | (u64::from(*interrupted) << 2)
                | (u64::from(*truncated) << 3)
                | if open { (text.len() as u64) << 4 } else { 0 }
        }
        Some(Item::Memory { .. }) => u64::from(folds.calls.contains(&key)),
        // a diagram shown as source is as tall as its source.
        Some(Item::Assistant { .. }) => folds.sources.iter().filter(|(k, _)| *k == key).fold(
            u64::from(folds.text_full(key)) | (u64::from(folds.latest == Some(key)) << 1),
            |shape, &(_, hash)| shape ^ hash,
        ),
        _ => 0,
    }
}

pub(super) fn row_entry(row: Row) -> usize {
    match row {
        Row::Setup(e)
        | Row::SetupDetails(e)
        | Row::Turn(e)
        | Row::Item(e, _)
        | Row::Activity(e, _)
        | Row::Run(e, _)
        | Row::Nested(e, _)
        | Row::Plan(e, _)
        | Row::TurnEnd(e)
        | Row::Note(e)
        | Row::Stream(e, _)
        | Row::Compacting(e)
        | Row::Voice(e, _)
        | Row::Child((e, _), _)
        | Row::Test(TestRow { entry: e, .. })
        | Row::Diff(DiffRow { entry: e, .. }) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixture;
    use super::*;
    use ev_protocol::Event;

    #[test]
    fn singleton_primary_items_are_direct_despite_activity_fold() {
        for name in ["skill", "read_file", "edit_file", "shell", "subagent"] {
            let mut t = foreground_shells(1);
            let Entry::Turn(turn) = &mut t.entries[0] else {
                panic!("turn")
            };
            let Item::Tool(tool) = &mut turn.items[0] else {
                panic!("tool")
            };
            tool.call.name = name.into();
            let mut folds = Folds::default();
            folds.open.insert(0);
            folds.activities.insert(Key::top(0, 0));
            let rows = shaped_rows_with_originals(
                &t,
                &folds,
                &HashMap::new(),
                &ToolCache::default(),
                0,
                false,
            );
            assert!(
                rows.iter().any(|r| r.0 == Row::Item(0, 0)),
                "{name}: {rows:?}"
            );
            assert!(
                !rows
                    .iter()
                    .any(|r| matches!(r.0, Row::Activity(..) | Row::Nested(..))),
                "{name}: {rows:?}"
            );
        }
    }

    #[test]
    fn thinking_singleton_promotes_and_demotes_without_changing_source_key() {
        let mut t = foreground_shells(1);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let tool = turn.items[0].clone();
        turn.items = vec![Item::Thinking {
            segment: "reason".into(),
            text: "considering".into(),
            duration_ms: None,
            ended: true,
            truncated: false,
            interrupted: false,
        }];
        let mut folds = Folds::default();
        folds.open.insert(0);
        let project = |t: &Transcript, folds: &Folds| {
            shaped_rows_with_originals(t, folds, &HashMap::new(), &ToolCache::default(), 0, false)
                .into_iter()
                .map(|r| r.0)
                .collect::<Vec<_>>()
        };
        assert!(project(&t, &folds).contains(&Row::Item(0, 0)));
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        turn.items.push(tool);
        assert!(project(&t, &folds).contains(&Row::Activity(0, 0)));
        assert!(project(&t, &folds).contains(&Row::Nested(0, 0)));
        folds.activities.insert(Key::top(0, 0));
        assert!(!project(&t, &folds).contains(&Row::Nested(0, 0)));
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        turn.items.pop();
        assert_eq!(activity_ranges(turn), [(0, 1)]);
        assert!(project(&t, &folds).contains(&Row::Item(0, 0)));
        assert!(folds.activities.contains(&Key::top(0, 0)));
    }

    #[test]
    fn merged_shell_poll_singleton_uses_visible_count_and_search_originals() {
        let events: Vec<Event> =
            include_str!("../../../ev-protocol/tests/fixtures/continuous-shell.jsonl")
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        let t = Transcript::from_events(&events);
        let mut folds = Folds::default();
        folds.open.insert(0);
        let project = |originals| {
            shaped_rows_with_originals(
                &t,
                &folds,
                &HashMap::new(),
                &ToolCache::default(),
                0,
                originals,
            )
            .into_iter()
            .map(|r| r.0)
            .collect::<Vec<_>>()
        };
        assert!(!project(false).contains(&Row::Activity(0, 2)));
        assert!(project(false).contains(&Row::Item(0, 2)));
        assert!(project(true).contains(&Row::Activity(0, 2)));
    }

    #[test]
    fn fork_receipts_follow_their_message_or_containing_run() {
        let mut t = separated_tool_groups(1);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let original = turn.items.len();
        for anchor in [1, 1, 4] {
            turn.items.push(Item::Note(ev_protocol::Note::ForkCreated {
                time: ev_protocol::Time::default(),
                fork: ev_protocol::ForkCreated::default(),
                anchor: Some(anchor),
            }));
        }
        let mut scratch = Scratch::default();
        steps(turn, 0, |_| false, &mut scratch);
        assert_eq!(
            scratch.steps,
            vec![
                Step::Run(0, 0),
                Step::Item(0, original),
                Step::Item(0, original + 1),
                Step::Item(0, 4),
                Step::Item(0, original + 2),
            ]
        );
        steps(turn, 0, |_| true, &mut scratch);
        let anchor = scratch
            .steps
            .iter()
            .position(|step| *step == Step::Nested(0, 1))
            .unwrap();
        assert_eq!(
            &scratch.steps[anchor + 1..anchor + 4],
            &[
                Step::Item(0, original),
                Step::Item(0, original + 1),
                Step::Nested(0, 2),
            ]
        );
        assert_eq!(turn.items.len(), original + 3);
    }

    #[test]
    fn thinking_only_activity_tracks_liveness_and_metadata_shape() {
        let mut t = foreground_shells(1);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        turn.items = vec![Item::Thinking {
            segment: "reason".into(),
            text: "considering".into(),
            duration_ms: None,
            ended: false,
            truncated: false,
            interrupted: false,
        }];
        let folds = Folds::default();
        let summary = activity_summary(turn, 0, None, None);
        assert_eq!(summary.calls, [] as [&ev_protocol::ToolCallItem; 0]);
        assert_eq!(summary.thinking, 1);
        assert!(summary.live);
        let context = RunContext {
            transcript: &t,
            folds: &folds,
            key: Key::top(0, 0),
            originals: false,
        };
        let before = activity_shape(t.turns().next().unwrap(), context, None);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        let Item::Thinking { ended, .. } = &mut turn.items[0] else {
            unreachable!()
        };
        *ended = true;
        let summary = activity_summary(turn, 0, None, None);
        assert!(!summary.live);
        let context = RunContext {
            transcript: &t,
            folds: &folds,
            key: Key::top(0, 0),
            originals: false,
        };
        assert_ne!(
            before,
            activity_shape(t.turns().next().unwrap(), context, None)
        );

        let mut t = foreground_shells(1);
        let before = shape(&t, &folds, &HashMap::new(), Row::Activity(0, 0));
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        let Item::Tool(tool) = &mut turn.items[0] else {
            unreachable!()
        };
        tool.result.as_mut().unwrap().run = Some(ev_protocol::Run {
            start: tool.time,
            duration_ms: 9999,
        });
        assert_ne!(
            before,
            shape(&t, &folds, &HashMap::new(), Row::Activity(0, 0))
        );
    }

    #[test]
    fn activity_nesting_preserves_child_scope_details_and_search_originals() {
        let t = Transcript::from_events(&crate::terminal_demo::activity::headers(false, true));
        let Entry::Turn(turn) = &t.entries[0] else {
            panic!("turn")
        };
        let call = (
            0,
            turn.items
                .iter()
                .position(|item| matches!(item, Item::Tool(tool) if tool.call.name == "subagent"))
                .unwrap(),
        );
        let mut child = Child::new("offline-study".into(), "synthetic-child".into());
        child.transcript =
            Transcript::from_events(&crate::terminal_demo::activity::headers(false, false));
        let Entry::Turn(turn) = &mut child.transcript.entries[0] else {
            panic!("child turn")
        };
        // keep this fixture's child section a real multi-item group.
        turn.items.insert(2, turn.items[1].clone());
        let children = HashMap::from([(call, child)]);
        let mut folds = Folds::default();
        folds.open.insert(0);
        folds.calls.insert(Key::top(call.0, call.1));
        let project = |folds: &Folds, originals| {
            shaped_rows_with_originals(&t, folds, &children, &ToolCache::default(), 0, originals)
                .into_iter()
                .map(|r| r.0)
                .collect::<Vec<_>>()
        };
        let opened = project(&folds, false);
        assert!(opened.contains(&Row::Nested(call.0, call.1)));
        assert!(opened.contains(&Row::Child(call, Step::Activity(0, 1))));
        assert!(opened.contains(&Row::Child(call, Step::Nested(0, 1))));
        assert!(
            opened.contains(&Row::Child(call, Step::Item(0, 0))),
            "child prose is not nested again just because its parent owns an activity group"
        );
        assert!(
            opened
                .iter()
                .any(|row| matches!(row, Row::Child(c, Step::Plan(..)) if *c == call))
        );
        assert!(
            !opened
                .iter()
                .any(|row| matches!(row, Row::Run(..) | Row::Child(_, Step::Run(..))))
        );
        assert!(
            opened
                .iter()
                .any(|row| matches!(row, Row::Diff(DiffRow { nested: true, .. })))
        );
        assert!(
            opened
                .iter()
                .any(|row| matches!(row, Row::Test(TestRow { nested: true, .. })))
        );
        let child_key = Key::child(call, 0, 1);
        folds.activities.insert(child_key);
        let closed_child = project(&folds, false);
        assert!(closed_child.contains(&Row::Child(call, Step::Activity(0, 1))));
        assert!(!closed_child.contains(&Row::Child(call, Step::Nested(0, 1))));
        assert!(closed_child.contains(&Row::Nested(call.0, call.1)));
        assert_eq!(
            project(&folds, true),
            opened,
            "search originals reveal folds without changing containment or source identity"
        );
        folds.activities.remove(&child_key);
        assert_eq!(project(&folds, false), opened);
        folds.activities.insert(Key::top(0, 0));
        assert!(
            !project(&folds, false)
                .iter()
                .any(|row| matches!(row, Row::Child(..)))
        );
        assert_eq!(project(&folds, true), opened);
        assert!(folds.runs.is_empty());
    }

    #[test]
    fn unified_activity_has_nested_calls_without_inner_run() {
        let mut t = foreground_shells(4);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        for item in &mut turn.items {
            if let Item::Tool(tool) = item {
                tool.call.name = "read_file".into();
            }
        }
        let mut folds = Folds::default();
        folds.open.insert(0);
        let rows = shaped_rows_with_originals(
            &t,
            &folds,
            &HashMap::new(),
            &ToolCache::default(),
            0,
            false,
        );
        assert!(!rows.iter().any(|(row, _)| matches!(row, Row::Run(..))));
        assert_eq!(
            rows.iter()
                .filter(|(row, _)| matches!(row, Row::Nested(..)))
                .count(),
            4
        );
        assert!(folds.runs.is_empty());
    }

    #[test]
    fn activity_plan_updates_stay_transparent_to_nested_runs() {
        let plans = transcript("plan");
        let plan = plans.turns().next().unwrap().items[1].clone();
        let mut t = foreground_shells(1);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let mut call = turn.items[0].clone();
        let Item::Tool(tool) = &mut call else {
            panic!("tool")
        };
        tool.call.name = "read_file".into();
        turn.items = vec![
            plan.clone(),
            call.clone(),
            call.clone(),
            plan,
            call.clone(),
            call,
        ];
        let mut folds = Folds::default();
        folds.open.insert(0);
        assert_eq!(activity_ranges(turn), [(1, 6)]);
        assert_eq!(activity_label(turn, 1), "Activity · 4 tools");
        let project = |folds: &Folds| {
            shaped_rows_with_originals(&t, folds, &HashMap::new(), &ToolCache::default(), 0, false)
                .into_iter()
                .map(|r| r.0)
                .collect::<Vec<_>>()
        };
        let direct = [
            Row::Turn(0),
            Row::Plan(0, 0),
            Row::Activity(0, 1),
            Row::Nested(0, 1),
            Row::Nested(0, 2),
            Row::Nested(0, 4),
            Row::Nested(0, 5),
        ];
        assert_eq!(project(&folds), direct);
        folds.runs.insert(Key::top(0, 1));
        assert_eq!(project(&folds), direct);
        folds.activities.insert(Key::top(0, 1));
        assert_eq!(
            project(&folds),
            [Row::Turn(0), Row::Plan(0, 0), Row::Activity(0, 1)]
        );
    }

    #[test]
    fn activity_summary_tracks_merged_shells_and_pending_children() {
        let events: Vec<Event> =
            include_str!("../../../ev-protocol/tests/fixtures/continuous-shell.jsonl")
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        for (count, running) in [(6, true), (8, true), (events.len(), false)] {
            let t = Transcript::from_events(&events[..count]);
            let Entry::Turn(turn) = &t.entries[0] else {
                panic!("turn")
            };
            let folds = Folds::default();
            let label = activity_label_with(
                turn,
                2,
                Some(RunContext {
                    transcript: &t,
                    folds: &folds,
                    key: Key::top(0, 2),
                    originals: false,
                }),
                Some(&ToolCache::default()),
            );
            assert!(label.starts_with("Activity · 1 tools"), "{label}");
            assert_eq!(label.ends_with("running"), running, "{label}");
        }
        let mut t = foreground_shells(1);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let Item::Tool(tool) = &mut turn.items[0] else {
            panic!("tool")
        };
        tool.call.name = "subagent".into();
        tool.result.as_mut().unwrap().text = "running".into();
        assert!(activity_label(turn, 0).ends_with("running"));
        let Item::Tool(tool) = &mut turn.items[0] else {
            unreachable!()
        };
        tool.result.as_mut().unwrap().text = "done".into();
        assert!(!activity_label(turn, 0).ends_with("running"));
    }

    #[test]
    fn activity_chronology_boundaries_counts_and_sticky_folds() {
        let mut t = foreground_shells(2);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let tool = turn
            .items
            .iter()
            .find(|i| matches!(i, Item::Tool(_)))
            .unwrap()
            .clone();
        let thinking = Item::Thinking {
            segment: "a".into(),
            text: "reason".into(),
            duration_ms: Some(35),
            ended: true,
            truncated: false,
            interrupted: false,
        };
        let prose = Item::Assistant {
            seq: 0,
            time: turn.start,
            text: "answer".into(),
            interrupted: false,
            marks: vec![],
        };
        turn.items = vec![
            thinking.clone(),
            tool.clone(),
            prose.clone(),
            thinking.clone(),
            tool.clone(),
        ];
        let mut folds = Folds::default();
        folds.open.insert(0);
        let project = |t: &Transcript, folds: &Folds| {
            shaped_rows_with_originals(t, folds, &HashMap::new(), &ToolCache::default(), 0, false)
                .into_iter()
                .map(|r| r.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            project(&t, &folds),
            vec![
                Row::Turn(0),
                Row::Activity(0, 0),
                Row::Nested(0, 0),
                Row::Nested(0, 1),
                Row::Item(0, 2),
                Row::Activity(0, 3),
                Row::Nested(0, 3),
                Row::Nested(0, 4)
            ]
        );
        folds.activities.insert(Key::top(0, 0));
        let collapsed = project(&t, &folds);
        assert!(!collapsed.contains(&Row::Nested(0, 1)));
        assert!(collapsed.contains(&Row::Item(0, 2)));
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        assert_eq!(activity_label(turn, 0), "Activity · 1 tools · 1 thinking");
        if let Item::Tool(tool) = &mut turn.items[1] {
            tool.result.as_mut().unwrap().failed = true;
        }
        assert!(activity_label(turn, 0).ends_with("1 failed"));
        if let Item::Tool(tool) = &mut turn.items[1] {
            tool.result = None;
        }
        assert!(activity_label(turn, 0).ends_with("running"));
        turn.items.push(tool);
        assert_eq!(
            project(&t, &folds),
            collapsed
                .iter()
                .copied()
                .chain([Row::Nested(0, 5)])
                .collect::<Vec<_>>()
        );
        let mut legacy = serde_json::to_value(&folds).unwrap();
        legacy.as_object_mut().unwrap().remove("activities");
        assert!(
            serde_json::from_value::<Folds>(legacy)
                .unwrap()
                .activities
                .is_empty()
        );
        let json = serde_json::to_value(&folds).unwrap();
        assert_eq!(serde_json::from_value::<Folds>(json).unwrap(), folds);
    }

    fn foreground_events(count: usize) -> Vec<Event> {
        let base = include_str!("../../../ev-protocol/tests/fixtures/continuous-shell.jsonl");
        let mut events: Vec<Event> = base
            .lines()
            .take(2)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        for i in 0..count {
            let id = format!("call{i}");
            for message in [
                serde_json::json!({"role":"assistant", "tool_calls":[{"id":id,"name":"shell","arguments":{"command":"echo exact"}}]}),
                serde_json::json!({"role":"tool","tool_call_id":id,"text":format!(r#"{{"id":"sh{i}","running":false,"exit_code":0,"output":"exact\n"}}"#),"facts":{"shell":{"id":format!("sh{i}"),"exit_code":0,"background":false}}}),
            ] {
                events.push(serde_json::from_value(serde_json::json!({"type":"message", "message":message,"seq":events.len()+1,"time":"2026-10-20T12:00:00Z"})).unwrap());
            }
        }
        events
    }

    fn foreground_shells(count: usize) -> Transcript {
        Transcript::from_events(&foreground_events(count))
    }

    fn separated_tool_groups(groups: usize) -> Transcript {
        let mut transcript = Transcript::from_events(&fixture::diff_session(1, 1));
        let turn = transcript
            .entries
            .iter_mut()
            .find_map(|entry| match entry {
                Entry::Turn(turn) => Some(turn),
                _ => None,
            })
            .unwrap();
        let mut tool = turn
            .items
            .iter()
            .find(|item| matches!(item, Item::Tool(_)))
            .unwrap()
            .clone();
        if let Item::Tool(tool) = &mut tool {
            tool.call.name = "read_file".into();
            tool.result = None;
        }
        turn.items = (0..groups)
            .flat_map(|_| {
                [
                    tool.clone(),
                    tool.clone(),
                    tool.clone(),
                    tool.clone(),
                    Item::Assistant {
                        seq: 0,
                        time: turn.start,
                        text: "next group".into(),
                        interrupted: false,
                        marks: Vec::new(),
                    },
                ]
            })
            .collect();
        transcript
    }

    fn assert_projection_shapes(
        t: &Transcript,
        folds: &Folds,
        children: &HashMap<(usize, usize), Child>,
        originals: bool,
    ) {
        let expected_views = ToolCache::default();
        let expected: Vec<_> =
            rows_with_ranges::<false>(t, folds, children, &expected_views, 0, originals, true)
                .0
                .into_iter()
                .map(|row| {
                    (
                        row,
                        shape_with_originals(
                            t,
                            folds,
                            children,
                            row,
                            Some(&expected_views),
                            originals,
                        ),
                    )
                })
                .collect();
        let views = ToolCache::default();
        let actual = shaped_rows_with_originals(t, folds, children, &views, 0, originals);
        let expected = activity_rows(
            t,
            folds,
            children,
            expected,
            originals,
            0,
            Some(&expected_views),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn projection_shapes_match_standalone_shapes() {
        for name in [
            "shell",
            "multiturn",
            "tests",
            "facts",
            "plan",
            "approval",
            "subagent",
        ] {
            let t = transcript(name);
            for opened in [false, true] {
                let mut folds = Folds::default();
                if opened {
                    open_all(&t, &mut folds);
                }
                for originals in [false, true] {
                    let children = no_children();
                    assert_projection_shapes(&t, &folds, &children, originals);
                }
            }
        }
    }

    #[test]
    fn projection_shapes_start_at_requested_entry() {
        let t = transcript("multiturn");
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let children = no_children();
        for from in 0..=t.entries.len() {
            let views = ToolCache::default();
            let expected: Vec<_> =
                rows_with_ranges::<false>(&t, &folds, &children, &views, from, false, true)
                    .0
                    .into_iter()
                    .map(|row| {
                        (
                            row,
                            shape_with_originals(&t, &folds, &children, row, Some(&views), false),
                        )
                    })
                    .collect();
            let actual = shaped_rows_with_originals(
                &t,
                &folds,
                &children,
                &ToolCache::default(),
                from,
                false,
            );
            let expected =
                activity_rows(&t, &folds, &children, expected, false, from, Some(&views));
            assert_eq!(actual, expected, "from entry {from}");
        }
    }

    #[test]
    fn projection_run_ranges_keep_parent_and_child_scopes_separate() {
        let mut t = transcript("subagent");
        let first = subagent_call(&t);
        let Entry::Turn(turn) = &mut t.entries[first.0] else {
            panic!("turn")
        };
        let second = (first.0, turn.items.len());
        turn.items.push(turn.items[first.1].clone());
        let grouped = separated_tool_groups(3);
        let Entry::Turn(grouped_turn) = &grouped.entries[0] else {
            panic!("turn")
        };
        turn.items.extend(grouped_turn.items.iter().cloned());
        let mut children = no_children();
        let mut child = Child::new("xps".into(), "first".into());
        child.transcript = foreground_shells(2);
        children.insert(first, child);
        let mut child = Child::new("xps".into(), "second".into());
        child.transcript = separated_tool_groups(2);
        let Entry::Turn(turn) = &mut child.transcript.entries[0] else {
            panic!("turn")
        };
        let user = Item::User {
            seq: 0,
            time: turn.start,
            text: "child task".into(),
            input: String::new(),
            attachments: Vec::new(),
        };
        turn.items.insert(0, user.clone());
        turn.items.insert(6, user);
        children.insert(second, child);
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        folds
            .calls
            .extend([Key::top(first.0, first.1), Key::top(second.0, second.1)]);
        folds.runs.insert(Key::child(second, 0, 1));
        for originals in [false, true] {
            let views = ToolCache::default();
            let shown = rows_with_originals(&t, &folds, &children, &views, 0, originals);
            assert!(shown.iter().any(|row| matches!(row, Row::Run(..))));
            assert!(shown.contains(&Row::Child(first, Step::Run(0, 0))));
            assert!(shown.contains(&Row::Child(second, Step::Run(0, 1))));
            assert!(shown.contains(&Row::Child(second, Step::Run(0, 7))));
            assert!(!shown.contains(&Row::Child(second, Step::Item(0, 0))));
            assert!(!shown.contains(&Row::Child(second, Step::Item(0, 6))));
            assert_projection_shapes(&t, &folds, &children, originals);
        }
        children.get_mut(&second).unwrap().transcript = Transcript::default();
        let views = ToolCache::default();
        let shown = rows_with_originals(&t, &folds, &children, &views, 0, false);
        assert!(shown.contains(&Row::Child(second, Step::Empty)));
        assert_projection_shapes(&t, &folds, &children, false);
    }

    #[test]
    fn projection_run_ranges_follow_consumption_and_fold_inputs() {
        let t = foreground_with_consumed_poll(7, 3);
        let children = no_children();
        let mut folds = Folds::default();
        folds.open.insert(0);
        for originals in [false, true] {
            for opened in [false, true] {
                if opened {
                    folds.runs.insert(Key::top(0, 0));
                    folds.shells.insert(Key::top(0, 0));
                }
                assert_projection_shapes(&t, &folds, &children, originals);
            }
            folds.runs.clear();
            folds.shells.clear();
        }
    }

    #[test]
    fn projection_run_ranges_expire_between_changed_turns() {
        let mut t = separated_tool_groups(3);
        let children = no_children();
        let mut folds = Folds::default();
        folds.open.insert(0);
        for phase in 0..3 {
            let Entry::Turn(turn) = &mut t.entries[0] else {
                panic!("turn")
            };
            if let Item::Tool(tool) = &mut turn.items[6] {
                if phase == 1 {
                    let mut result = failure_tool().result.unwrap();
                    result.failed = true;
                    tool.result = Some(result);
                } else {
                    tool.result = None;
                }
            }
            let views = ToolCache::default();
            let shown = rows_with_originals(&t, &folds, &children, &views, 0, false);
            assert_eq!(
                shown
                    .iter()
                    .filter(|row| matches!(row, Row::Run(..)))
                    .count(),
                if phase == 1 { 2 } else { 3 }
            );
            assert_projection_shapes(&t, &folds, &children, false);
        }
    }

    #[test]
    fn completed_foreground_shells_join_runs() {
        let t = foreground_shells(4);
        let mut folds = Folds::default();
        folds.open.insert(0);
        assert!(rows(&t, &folds, &no_children(), 0).contains(&Row::Run(0, 0)));
        assert!(child_steps(&t, &folds, (2, 3), false).contains(&Step::Run(0, 0)));
        let folded_shape = shape(&t, &folds, &no_children(), Row::Run(0, 0));
        folds.runs.insert(Key::top(0, 0));
        folds.runs.insert(Key::child((2, 3), 0, 0));
        let expanded = rows(&t, &folds, &no_children(), 0);
        let child = child_steps(&t, &folds, (2, 3), false);
        for i in 0..4 {
            assert!(expanded.contains(&Row::Nested(0, i)));
            assert!(child.contains(&Step::Nested(0, i)));
            let process = t.shells.process((0, i)).unwrap();
            assert_eq!(process.observations[0].output.as_deref(), Some("exact\n"));
        }
        assert_ne!(
            folded_shape,
            shape(&t, &folds, &no_children(), Row::Run(0, 0))
        );
    }

    #[test]
    fn two_completed_commands_form_a_run() {
        let t = foreground_shells(2);
        let mut folds = Folds::default();
        folds.open.insert(0);
        assert!(rows(&t, &folds, &no_children(), 0).contains(&Row::Run(0, 0)));
    }

    #[test]
    fn short_mixed_segments_only_group_the_command_pair() {
        let mut t = foreground_shells(3);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        let Item::Tool(tool) = &mut turn.items[0] else {
            unreachable!()
        };
        tool.call.name = "read_file".into();
        let mut folds = Folds::default();
        folds.open.insert(0);
        let shown = rows(&t, &folds, &no_children(), 0);
        assert!(shown.contains(&Row::Item(0, 0)));
        assert!(shown.contains(&Row::Run(0, 1)));
        assert!(!shown.contains(&Row::Run(0, 0)));
    }

    #[test]
    fn mixed_foreground_shell_experiment_and_file_calls_share_runs() {
        let mut events = foreground_events(4);
        let mut experiment = serde_json::to_value(&events[4]).unwrap();
        experiment["message"]["tool_calls"][0]["name"] = "experiment".into();
        events[4] = serde_json::from_value(experiment).unwrap();
        let mut file = serde_json::to_value(&events[6]).unwrap();
        file["message"]["tool_calls"][0]["name"] = "read_file".into();
        events[6] = serde_json::from_value(file).unwrap();
        let t = Transcript::from_events(&events);
        let mut folds = Folds::default();
        folds.open.insert(0);
        assert!(rows(&t, &folds, &no_children(), 0).contains(&Row::Run(0, 0)));
        assert!(child_steps(&t, &folds, (2, 3), false).contains(&Step::Run(0, 0)));
    }

    #[test]
    fn shell_grouping_requires_structured_success_and_origin_evidence() {
        for scenario in [
            "pending",
            "failed",
            "interrupted",
            "skipped",
            "attachment",
            "missing",
            "nonzero",
            "background",
            "failed-tests",
            "poll",
            "stop",
            "list",
            "unknown",
            "invalid-action",
            "not-origin",
        ] {
            let mut t = foreground_shells(4);
            if scenario == "not-origin" {
                t.shells = Transcript::default().shells;
            }
            let Entry::Turn(turn) = &mut t.entries[0] else {
                unreachable!()
            };
            let Item::Tool(tool) = &mut turn.items[1] else {
                unreachable!()
            };
            match scenario {
                "pending" => tool.result = None,
                "poll" | "stop" | "list" | "unknown" => {
                    tool.call.arguments["action"] = scenario.into();
                }
                "invalid-action" => tool.call.arguments["action"] = serde_json::Value::Null,
                "not-origin" => {}
                _ => {
                    let r = tool.result.as_mut().unwrap();
                    match scenario {
                        "failed" => r.failed = true,
                        "interrupted" => r.interrupted = true,
                        "skipped" => r.skipped = true,
                        "attachment" => r.attachments = Some(Box::default()),
                        "missing" => r.facts = None,
                        "nonzero" => {
                            r.facts.as_mut().unwrap().shell.as_mut().unwrap().exit_code = Some(1);
                        }
                        "background" => {
                            r.facts.as_mut().unwrap().shell.as_mut().unwrap().background = true;
                        }
                        "failed-tests" => {
                            r.facts.as_mut().unwrap().tests = Some(
                                serde_json::from_value(serde_json::json!({"totals":{"failed":1}}))
                                    .unwrap(),
                            );
                        }
                        _ => unreachable!(),
                    }
                }
            }
            let mut folds = Folds::default();
            folds.open.insert(0);
            assert!(
                rows(&t, &folds, &no_children(), 0).contains(&Row::Item(0, 1)),
                "{scenario}"
            );
            assert!(
                child_steps(&t, &folds, (2, 3), false).contains(&Step::Item(0, 1)),
                "child {scenario}"
            );
        }
    }

    #[test]
    fn observed_running_shells_never_group_even_with_completed_success_facts() {
        let mut events = foreground_events(4);
        let mut value = serde_json::to_value(&events[5]).unwrap();
        value["message"]["text"] =
            serde_json::json!(r#"{"id":"sh1","running":true,"exit_code":0,"output":"exact\n"}"#);
        value["message"].as_object_mut().unwrap().remove("facts");
        events[5] = serde_json::from_value(value).unwrap();
        let mut t = Transcript::from_events(&events);
        let original = foreground_shells(4);
        let Entry::Turn(original_turn) = &original.entries[0] else {
            unreachable!()
        };
        let Item::Tool(original_tool) = &original_turn.items[1] else {
            unreachable!()
        };
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        let Item::Tool(tool) = &mut turn.items[1] else {
            unreachable!()
        };
        tool.result.as_mut().unwrap().facts = original_tool.result.as_ref().unwrap().facts.clone();
        let mut folds = Folds::default();
        folds.open.insert(0);
        assert!(rows(&t, &folds, &no_children(), 0).contains(&Row::Item(0, 1)));
    }

    fn foreground_with_consumed_poll(count: usize, poll: usize) -> Transcript {
        let mut events = foreground_events(count);
        let at = 2 + poll * 2;
        let mut call = serde_json::to_value(&events[at]).unwrap();
        call["message"]["tool_calls"][0]["arguments"] =
            serde_json::json!({"action":"poll", "id":"sh0"});
        events[at] = serde_json::from_value(call).unwrap();
        let mut result = serde_json::to_value(&events[at + 1]).unwrap();
        result["message"]["text"] =
            serde_json::json!(r#"{"id":"sh0","running":false,"exit_code":0,"output":""}"#);
        result["message"]["facts"]["shell"]["id"] = "sh0".into();
        events[at + 1] = serde_json::from_value(result).unwrap();
        Transcript::from_events(&events)
    }

    #[test]
    fn edit_and_read_groups_merge_across_a_consumed_poll() {
        let mut t = foreground_with_consumed_poll(16, 8);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        for (index, item) in turn.items.iter_mut().enumerate() {
            let Item::Tool(tool) = item else { continue };
            match index {
                0 => tool.result.as_mut().unwrap().failed = true,
                1..=7 => tool.call.name = "edit_file".into(),
                9..=15 => tool.call.name = "read_file".into(),
                _ => {}
            }
        }
        let mut folds = Folds::default();
        folds.open.insert(0);
        folds.runs.insert(Key::top(0, 1));
        let shown = rows(&t, &folds, &no_children(), 0);
        assert!(shown.contains(&Row::Item(0, 0)));
        assert!(shown.contains(&Row::Run(0, 1)));
        assert!(!shown.contains(&Row::Run(0, 9)));
        assert_eq!(
            shown
                .iter()
                .filter(|r| matches!(r, Row::Nested(..)))
                .count(),
            14
        );
        assert!(!shown.contains(&Row::Nested(0, 8)));
    }

    #[test]
    fn consumed_polls_are_transparent_to_groups() {
        let t = foreground_with_consumed_poll(7, 3);
        let mut folds = Folds::default();
        folds.open.insert(0);
        assert!(super::super::terminal::consumed(
            &t,
            &folds,
            Key::top(0, 3),
            false
        ));
        assert!(rows(&t, &folds, &no_children(), 0).contains(&Row::Run(0, 0)));
        folds.runs.insert(Key::top(0, 0));
        folds.runs.insert(Key::child((2, 3), 0, 0));
        assert!(!rows(&t, &folds, &no_children(), 0).contains(&Row::Nested(0, 3)));
        let child = child_steps(&t, &folds, (2, 3), false);
        assert!(child.contains(&Step::Run(0, 0)));
        assert!(!child.contains(&Step::Nested(0, 3)));
        let turn = t.turns().next().unwrap();
        let cache = ToolCache::default();
        let key = Key::top(0, 0);
        let context = RunContext {
            transcript: &t,
            folds: &folds,
            key,
            originals: false,
        };
        assert_eq!(find_run_with(context, turn, &cache, |_| true), Some((0, 7)));
        assert_eq!(run_end_with(context, turn, &cache), 7);
        assert_eq!(
            run_shape(&t, turn, &folds, key, Some(&cache), false),
            (7 << 32) | (6 << 1) | 1
        );
        assert!(cache.grouping_changed(&t, &no_children(), &folds, Some(key), 0, false));
        assert!(!cache.grouping_changed(&t, &no_children(), &folds, Some(key), 0, false));
        assert!(cache.grouping_changed(&t, &no_children(), &folds, Some(key), 0, true));
        assert_eq!(
            find_run_with(
                RunContext {
                    originals: true,
                    ..context
                },
                turn,
                &cache,
                |_| true
            ),
            Some((0, 3))
        );
        let originals =
            rows_with_originals(&t, &folds, &no_children(), &ToolCache::default(), 0, true);
        assert!(originals.contains(&Row::Item(0, 3)));
        folds.shells.insert(Key::top(0, 0));
        assert!(rows(&t, &folds, &no_children(), 0).contains(&Row::Item(0, 3)));
    }

    fn failure_tool() -> ev_protocol::ToolCallItem {
        let t = Transcript::from_events(&fixture::diff_session(1, 1));
        let Item::Tool(mut tool) = t.turns().next().unwrap().items[1].clone() else {
            panic!("edit call")
        };
        tool.call.name = "shell".into();
        let result = tool.result.as_mut().unwrap();
        result.facts = None;
        result.text =
            serde_json::json!({"id": "shell", "exit_code": 7, "output": "large output".repeat(1000)}).to_string();
        tool
    }

    #[test]
    fn failure_cache_waits_for_results_without_building_views_or_diffs() {
        let mut tool = failure_tool();
        let result = tool.result.take();
        let cache = ToolCache::default();
        let key = Key::top(0, 1);
        assert!(!cache.failed(key, &tool));
        assert!(cache.failures.borrow().is_empty());
        tool.result = result;
        assert!(cache.failed(key, &tool));
        assert_eq!(cache.failures.borrow().get(&key), Some(&true));
        // changing this test input proves a repeat lookup does not parse it again.
        tool.result.as_mut().unwrap().text = "{}".into();
        assert!(cache.failed(key, &tool));
        assert_eq!(cache.failures.borrow().len(), 1);
        assert!(cache.views.borrow().is_empty());
        assert!(cache.diff_lens.borrow().is_empty());
        assert!(cache.diff_inside.borrow().is_empty());
        cache.retain(|_| false);
        assert!(cache.failures.borrow().is_empty());
        assert!(!cache.failed(key, &tool));
        cache.clear();
        assert!(cache.failures.borrow().is_empty());
    }

    #[test]
    fn shell_and_experiment_without_facts_never_group_or_parse_output() {
        for name in ["shell", "experiment"] {
            let mut t = Transcript::from_events(&fixture::diff_session(1, 1));
            let Entry::Turn(turn) = &mut t.entries[0] else {
                panic!("turn")
            };
            let mut tool = failure_tool();
            tool.call.name = name.into();
            tool.result.as_mut().unwrap().text = serde_json::json!({
                "id":"shell", "exit_code":0, "output":"large output\n".repeat(100_000)
            })
            .to_string();
            turn.items = vec![Item::Tool(tool); 8];
            let Entry::Turn(turn) = &t.entries[0] else {
                unreachable!()
            };
            let views = ToolCache::default();
            let key = Key::top(0, 0);
            assert_eq!(
                find_run_with(
                    RunContext {
                        transcript: &t,
                        folds: &Folds::default(),
                        key,
                        originals: false
                    },
                    turn,
                    &views,
                    |_| true
                ),
                None
            );
            assert_eq!(
                run_end_with(
                    RunContext {
                        transcript: &t,
                        folds: &Folds::default(),
                        key,
                        originals: false
                    },
                    turn,
                    &views
                ),
                0
            );
            assert!(views.failures.borrow().is_empty());
            let mut folds = Folds::default();
            folds.open.insert(0);
            assert!(
                !rows_with(&t, &folds, &no_children(), &views, 0)
                    .iter()
                    .any(|r| matches!(r, Row::Run(..)))
            );
            assert!(
                child_steps_with(&t, &folds, (2, 3), Some(&views), false)
                    .iter()
                    .all(|s| !matches!(s, Step::Run(..)))
            );
            assert!(views.views.borrow().is_empty());
        }
    }

    #[test]
    fn failure_cache_preserves_skipped_interrupted_and_exit_status() {
        for (skipped, interrupted, failed, code, expected) in [
            (false, false, false, 0, false),
            (false, false, false, 7, true),
            (true, false, true, 7, false),
            (true, true, false, 0, true),
            (false, false, true, 0, true),
        ] {
            let mut tool = failure_tool();
            let result = tool.result.as_mut().unwrap();
            result.skipped = skipped;
            result.interrupted = interrupted;
            result.failed = failed;
            result.text =
                serde_json::json!({"id":"shell","exit_code":code,"output":"out"}).to_string();
            assert_eq!(ToolCache::default().failed(Key::top(0, 1), &tool), expected);
        }
    }

    #[test]
    fn program_results_replace_pending_cache_and_keep_individual_rows() {
        let events: Vec<Event> = include_str!("../terminal_demo/programs.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let mut transcript = Transcript::from_events(&events[..5]);
        let Item::Tool(pending) = transcript.turns().next().unwrap().items[2].clone() else {
            panic!("program");
        };
        let cache = ToolCache::default();
        let key = Key::top(0, 2);
        let before = tool_view_with(&cache, key, &pending, false);
        assert_eq!(before.status, tools::Status::Running);
        transcript.push(&events[5]);
        let Item::Tool(done) = &transcript.turns().next().unwrap().items[2] else {
            panic!("program")
        };
        let after = tool_view_with(&cache, key, done, false);
        assert!(!Rc::ptr_eq(&before, &after));
        assert_eq!(after.status, tools::Status::Done);
        assert!(matches!(&after.body, tools::Body::Program(p) if !p.inline.is_empty()));
        assert!(Rc::ptr_eq(
            &after,
            &tool_view_with(&cache, key, done, false)
        ));
        let mut turn = transcript.turns().next().unwrap().clone();
        turn.items = vec![Item::Tool(done.clone()); 8];
        assert!(
            runs(&turn).is_empty(),
            "program returns remain visible individually"
        );
    }

    #[test]
    fn mcp_inspection_is_lazy_cached_and_changes_on_result() {
        let events = fixture::mcp_session(64 * 1024, false);
        let call_at = events
            .iter()
            .position(|event| {
                event.message.as_ref().is_some_and(|message| {
                    message.tool_calls.iter().any(|call| call.id == "ticket")
                })
            })
            .expect("MCP call");
        let mut transcript = Transcript::from_events(&events[..=call_at]);
        let Item::Tool(pending) = transcript.turns().next().unwrap().items[3].clone() else {
            panic!("MCP call after prompt, discovery and selection");
        };
        let cache = ToolCache::default();
        let key = Key::top(0, 3);
        let collapsed = tool_view_with(&cache, key, &pending, false);
        assert!(matches!(&collapsed.body, tools::Body::Text(text) if text.is_empty()));
        let expanded = tool_view_with(&cache, key, &pending, true);
        assert!(matches!(&expanded.body, tools::Body::Mcp { output, .. } if output.is_empty()));
        assert!(Rc::ptr_eq(
            &expanded,
            &tool_view_with(&cache, key, &pending, true)
        ));
        transcript.push(&events[call_at + 1]);
        let Item::Tool(done) = &transcript.turns().next().unwrap().items[3] else {
            panic!("MCP call");
        };
        let result = tool_view_with(&cache, key, done, true);
        assert!(!Rc::ptr_eq(&expanded, &result));
        assert!(matches!(&result.body, tools::Body::Mcp { output, .. }
            if !output.is_empty() && output.len() <= 32 * 1024));
        assert!(Rc::ptr_eq(
            &result,
            &tool_view_with(&cache, key, done, true)
        ));
        assert!(Rc::ptr_eq(
            &collapsed,
            &tool_view_with(&cache, key, &pending, false)
        ));
    }

    #[test]
    fn mcp_sections_have_independent_row_shapes_and_do_not_group() {
        let t = Transcript::from_events(&fixture::mcp_session(0, false));
        let turn = t.turns().next().unwrap();
        assert_eq!(runs(turn).len(), 0);
        let mut folds = Folds::default();
        let key = Key::top(0, 3);
        let original = item_shape(turn, &folds, key);
        for section in 0..3 {
            folds.mcp_sections.insert((key, section));
            assert_ne!(item_shape(turn, &folds, key), original);
            assert!(!folds.calls.contains(&key));
            folds.mcp_sections.remove(&(key, section));
            assert_eq!(item_shape(turn, &folds, key), original);
        }
    }

    fn rows(
        t: &Transcript,
        folds: &Folds,
        children: &HashMap<(usize, usize), Child>,
        from: usize,
    ) -> Vec<Row> {
        rows_with(t, folds, children, &ToolCache::default(), from)
    }

    fn events(name: &str) -> Vec<Event> {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Showing all of an approval's effect changes its row's shape, so
    /// the list measures it again rather than drawing it over the next.
    #[test]
    fn an_unfolded_effect_measures_its_row_again() {
        let t = transcript("approval");
        let (entry, item) = t
            .entries
            .iter()
            .enumerate()
            .find_map(|(e, entry)| match entry {
                Entry::Turn(turn) => turn
                    .items
                    .iter()
                    .position(|i| matches!(i, Item::Approval { .. }))
                    .map(|i| (e, i)),
                Entry::Note(_) | Entry::Setup(_) => None,
            })
            .expect("an approval");
        let row = Row::Item(entry, item);
        let mut folds = Folds::default();
        let folded = shape(&t, &folds, &HashMap::new(), row);
        folds.full.insert(Key::top(entry, item));
        assert_ne!(shape(&t, &folds, &HashMap::new(), row), folded);
    }

    #[test]
    fn assistant_full_disclosures_use_independent_parent_and_child_shapes() {
        let transcript = transcript("plan");
        let (entry, turn) = transcript
            .entries
            .iter()
            .enumerate()
            .find_map(|(e, entry)| match entry {
                Entry::Turn(turn) => Some((e, turn)),
                _ => None,
            })
            .unwrap();
        let item = turn
            .items
            .iter()
            .position(|item| matches!(item, Item::Assistant { .. }))
            .unwrap();
        let parent = Key::top(entry, item);
        let child = Key::child((0, 2), entry, item);
        let mut folds = Folds::default();
        let parent_shape = item_shape(turn, &folds, parent);
        let child_shape = item_shape(turn, &folds, child);
        folds.full.insert(parent);
        assert_ne!(item_shape(turn, &folds, parent), parent_shape);
        assert_eq!(item_shape(turn, &folds, child), child_shape);
        folds.full.insert(child);
        assert_ne!(item_shape(turn, &folds, child), child_shape);
    }

    fn transcript(name: &str) -> Transcript {
        Transcript::from_events(&events(name))
    }

    fn streaming_transcript() -> (Transcript, Folds, usize) {
        let mut events = events("plan");
        events.pop();
        let transcript = Transcript::from_events(&events);
        let entry = transcript.entries.len() - 1;
        let mut folds = Folds::default();
        folds.open.insert(entry);
        (transcript, folds, entry)
    }

    fn stream_text(blocks: usize, nested: bool, diagram_at: Option<usize>) -> String {
        use std::fmt::Write as _;

        let mut text = String::with_capacity(blocks * 80 + 32);
        for block in 0..blocks {
            if nested {
                let _ = writeln!(text, "> - section {block}");
                let _ = writeln!(text, ">   - nested {block}");
                if diagram_at == Some(block) {
                    text.push_str(">     ```mermaid\n>     graph TD\n>       A --> B\n>     ```\n");
                }
                text.push_str(">\n\n");
            } else {
                let _ = writeln!(text, "plain paragraph {block}\n");
            }
        }
        text.push_str("streaming tail");
        text
    }

    #[test]
    fn stream_rows_preserve_shapes_for_nested_diagram_toggles() {
        let (transcript, mut folds, entry) = streaming_transcript();
        folds.full.insert(stream_key(&transcript).unwrap());
        let text = stream_text(12, true, Some(6));
        let streamed = Streamed { text, gap: false };
        let blocks = markdown::parse(&streamed.text);
        let hashes = markdown::diagram_hashes(&blocks);
        assert_eq!(hashes.len(), 1, "nested fixture has one valid diagram");
        let hash = hashes[0];
        let mut unrelated = Growing::default();
        folds.sources.insert((Key::top(entry, usize::MAX), hash));
        let unrelated_rows = super::stream_rows(&transcript, &folds, &streamed, &mut unrelated);

        folds.sources.clear();
        let mut ordinary = Growing::default();
        let ordinary_rows = super::stream_rows(&transcript, &folds, &streamed, &mut ordinary);
        assert_eq!(
            unrelated_rows, ordinary_rows,
            "unrelated toggles have no effect"
        );
        let diagram_part = blocks
            .iter()
            .position(|block| markdown::diagram_hashes(std::slice::from_ref(block)).contains(&hash))
            .expect("diagram belongs to a top-level block");
        assert_ne!(
            ordinary_rows[diagram_part].1, hash,
            "ordinary text shape differs"
        );

        folds
            .sources
            .insert((super::stream_key(&transcript).unwrap(), hash));
        let mut shown = Growing::default();
        let shown_rows = super::stream_rows(&transcript, &folds, &streamed, &mut shown);
        assert_eq!(shown_rows[diagram_part].1, hash);
    }

    #[cfg(feature = "perf")]
    #[test]
    #[ignore = "manual headless performance comparison"]
    fn bench_swarm_stream_rows() {
        use crate::bench::{Timer, headless};
        use std::hint::black_box;

        const CHUNKS: u32 = 16;

        fn measure(name: &str, transcript: &Transcript, folds: &Folds, frames: &[Streamed]) {
            headless::measure(name, frames[0].text.len(), || {
                let mut growing = Growing::default();
                growing.update(&frames[0].text);
                let timer = Timer::start();
                for streamed in &frames[1..] {
                    black_box(super::stream_rows(
                        transcript,
                        folds,
                        streamed,
                        &mut growing,
                    ));
                }
                (timer.stop(), CHUNKS)
            });
        }

        for count in [10, 1000] {
            for nested in [true, false] {
                let modes: &[&str] = if nested {
                    &["none", "unrelated", "current"]
                } else {
                    &["none"]
                };
                for &mode in modes {
                    let diagram_at = (mode == "current").then_some(count / 2);
                    let (transcript, mut folds, entry) = streaming_transcript();
                    let base = stream_text(count, nested, diagram_at);
                    if mode == "unrelated" {
                        folds.sources.insert((Key::top(entry, usize::MAX), 123));
                    }
                    if mode == "current" {
                        let blocks = markdown::parse(&base);
                        for hash in markdown::diagram_hashes(&blocks) {
                            folds
                                .sources
                                .insert((super::stream_key(&transcript).unwrap(), hash));
                        }
                    }
                    let mut texts = Vec::with_capacity(CHUNKS as usize + 1);
                    texts.push(base.clone());
                    for chunk in 1..=CHUNKS {
                        texts.push(format!("{base} {}", "x".repeat(chunk as usize * 3)));
                    }
                    let frames: Vec<Streamed> = texts
                        .into_iter()
                        .map(|text| Streamed { text, gap: false })
                        .collect();
                    let style = if nested { "nested" } else { "plain" };
                    let label = format!("stream_rows.{style}{count}.{mode}");
                    measure(&label, &transcript, &folds, &frames);
                }
            }
        }
    }

    fn open_all(t: &Transcript, folds: &mut Folds) {
        folds.open.extend(
            t.entries
                .iter()
                .enumerate()
                .filter(|(_, e)| matches!(e, Entry::Turn(_)))
                .map(|(i, _)| i),
        );
    }

    /// The subagent call of the parent fixture, by entry and item.
    fn subagent_call(t: &Transcript) -> (usize, usize) {
        t.entries
            .iter()
            .enumerate()
            .find_map(|(entry, e)| match e {
                Entry::Turn(turn) => turn
                    .items
                    .iter()
                    .position(|i| matches!(i, Item::Tool(tool) if tool.child.is_some()))
                    .map(|item| (entry, item)),
                Entry::Note(_) | Entry::Setup(_) => None,
            })
            .expect("the fixture has a subagent call")
    }

    #[test]
    fn adaptive_density_and_live_growth_keep_parent_child_parity() {
        let mut t = Transcript::from_events(&fixture::diff_session(1, 1));
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let call = turn.items[1].clone();
        for count in [1, 3, 4, 20] {
            turn.items = vec![call.clone(); count];
            assert_eq!(
                runs(turn),
                if count >= 4 { vec![(0, count)] } else { vec![] }
            );
            let mut scratch = Scratch::default();
            steps(turn, 0, |_| false, &mut scratch);
            assert_eq!(
                scratch.steps,
                if count >= 4 {
                    vec![Step::Run(0, 0)]
                } else {
                    (0..count).map(|i| Step::Item(0, i)).collect()
                }
            );
        }
        let mut folds = Folds::default();
        folds.open.insert(0);
        folds.runs.insert(Key::top(0, 0));
        folds.runs.insert(Key::child((2, 3), 0, 0));
        let mut previous = None;
        for count in 1..=6 {
            let Entry::Turn(turn) = &mut t.entries[0] else {
                panic!("turn")
            };
            turn.items = vec![call.clone(); count];
            let shown = rows(&t, &folds, &no_children(), 0);
            let child = child_steps(&t, &folds, (2, 3), false);
            assert_eq!(shown.contains(&Row::Run(0, 0)), count >= 4);
            assert_eq!(child.contains(&Step::Run(0, 0)), count >= 4);
            if count >= 4 {
                assert_eq!(
                    child
                        .iter()
                        .filter(|s| matches!(s, Step::Nested(..)))
                        .count(),
                    count
                );
                let next = shape(&t, &folds, &no_children(), Row::Run(0, 0));
                if let Some(before) = previous {
                    assert_ne!(before, next);
                }
                previous = Some(next);
            }
        }
    }

    #[test]
    fn memory_batches_group_but_failures_and_narrative_split_them() {
        let t = Transcript::from_events(&fixture::diff_session(1, 1));
        let mut turn = t.turns().next().unwrap().clone();
        let Item::Tool(mut memory) = turn.items[1].clone() else {
            panic!("tool")
        };
        memory.call.name = "memory".into();
        memory.call.arguments = serde_json::json!({"action":"forget", "id":"m1"});
        for action in ["add", "update", "forget"] {
            memory.call.arguments["action"] = action.into();
            turn.items = vec![Item::Tool(memory.clone()); 20];
            assert_eq!(runs(&turn), [(0, 20)]);
        }
        let prose = t.turns().next().unwrap().items[0].clone();
        let mut failed = memory.clone();
        failed.result.as_mut().unwrap().failed = true;
        let mut interrupted = memory.clone();
        interrupted.result.as_mut().unwrap().interrupted = true;
        let tests = transcript("tests");
        let failed_tests = tests
            .turns()
            .flat_map(|t| &t.items)
            .find(|i| test_facts(Some(i)).is_some_and(|t| t.totals.failed > 0))
            .unwrap()
            .clone();
        for boundary in [
            prose,
            Item::Tool(failed),
            Item::Tool(interrupted),
            failed_tests,
        ] {
            turn.items = vec![Item::Tool(memory.clone()); 4];
            turn.items.push(boundary);
            turn.items.extend(vec![Item::Tool(memory.clone()); 4]);
            assert_eq!(runs(&turn), [(0, 4), (5, 9)]);
            let mut scratch = Scratch::default();
            steps(&turn, 0, |_| false, &mut scratch);
            assert_eq!(
                scratch.steps,
                [Step::Run(0, 0), Step::Item(0, 4), Step::Run(0, 5)]
            );
        }
    }

    #[test]
    fn first_plan_splits_memory_batches_and_later_plans_do_not_count() {
        let plans = transcript("plan");
        let plan = plans.turns().next().unwrap().items[1].clone();
        let t = Transcript::from_events(&fixture::diff_session(1, 1));
        let mut turn = t.turns().next().unwrap().clone();
        let Item::Tool(mut memory) = turn.items[1].clone() else {
            panic!("tool")
        };
        memory.call.name = "memory".into();
        memory.call.arguments = serde_json::json!({"action":"forget", "id":"m1"});
        let call = Item::Tool(memory);
        turn.items = vec![call.clone(); 4];
        turn.items.push(plan.clone());
        turn.items.extend([
            call.clone(),
            plan.clone(),
            call.clone(),
            plan.clone(),
            call.clone(),
        ]);
        assert_eq!(runs(&turn), [(0, 4)], "plan updates are not eligible calls");
        turn.items.push(call);
        assert_eq!(runs(&turn), [(0, 4), (5, 11)]);
        let mut scratch = Scratch::default();
        steps(&turn, 0, |_| true, &mut scratch);
        assert_eq!(
            scratch
                .steps
                .iter()
                .filter(|s| matches!(s, Step::Plan(..)))
                .count(),
            1
        );
        assert_eq!(
            scratch
                .steps
                .iter()
                .filter(|s| matches!(s, Step::Nested(..)))
                .count(),
            8
        );
    }

    fn busy_child() -> Transcript {
        let mut t = Transcript::from_events(&generic_child_events());
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        for _ in 0..2 {
            turn.items.insert(1, turn.items[1].clone());
        }
        t
    }

    // exercise ordinary grouped tools; shell commands now have dedicated terminals.
    fn generic_child_events() -> Vec<ev_protocol::Event> {
        let mut events = events("child");
        for event in &mut events {
            if let Some(message) = &mut event.message {
                for call in &mut message.tool_calls {
                    if call.name == "shell" {
                        call.name = "read_file".into();
                    }
                }
            }
        }
        events
    }

    fn no_children() -> HashMap<(usize, usize), Child> {
        HashMap::new()
    }

    #[test]
    fn a_diff_shows_its_lines_under_its_call_until_folded() {
        let t = Transcript::from_events(&fixture::diff_session(4, 3));
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let views = ToolCache::default();
        let shown = rows_with(&t, &folds, &no_children(), &views, 0);
        assert!(shown.contains(&Row::Run(0, 1)));
        assert!(!shown.iter().any(|r| matches!(r, Row::Diff(_))));
        assert!(views.diff_lens.borrow().is_empty());
        assert!(views.views.borrow().is_empty());
        assert!(views.diff_inside.borrow().is_empty());
        folds.runs.insert(Key::top(0, 1));
        let shown = rows_with(&t, &folds, &no_children(), &views, 0);
        let lines = |rows: &[Row], item: usize| -> Vec<DiffRow> {
            rows.iter()
                .filter_map(|r| match r {
                    Row::Diff(d) if d.item == item => Some(*d),
                    _ => None,
                })
                .collect()
        };
        let Some(Row::Nested(entry, item)) = shown
            .iter()
            .find(|r| matches!(r, Row::Nested(_, i) if !lines(&shown, *i).is_empty()))
            .copied()
        else {
            panic!("no diff rows: {shown:?}");
        };
        let first = lines(&shown, item);
        assert_eq!(first.len(), 11);
        assert!(first.iter().all(|row| row.nested));
        assert!(first[0].edge.first && first.last().unwrap().edge.last);
        assert_eq!(first[9].line, DiffLine::Line(9));
        assert_eq!(first[10].line, DiffLine::ShowAll(3 * 24 - 10));
        // laying out keeps the line counts and builds no diff.
        let counted = views.diff_lens.borrow().len();
        assert!(counted > 0);
        rows_with(&t, &folds, &no_children(), &views, 0);
        assert_eq!(views.diff_lens.borrow().len(), counted);
        assert!(views.views.borrow().is_empty());
        folds.full.insert(Key::top(entry, item));
        assert_eq!(
            lines(&rows_with(&t, &folds, &no_children(), &views, 0), item).len(),
            3 * 24
        );
        folds.calls.insert(Key::top(entry, item));
        assert_eq!(
            lines(&rows_with(&t, &folds, &no_children(), &views, 0), item),
            []
        );
    }

    #[test]
    fn mixed_edits_keep_sequence_results_and_boundaries() {
        let mut t = Transcript::from_events(&fixture::diff_session(4, 1));
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let Item::Tool(mut command) = turn.items[2].clone() else {
            panic!("tool")
        };
        command.call.name = "shell".into();
        command.call.arguments = serde_json::json!({"command":"pwd"});
        command.result = None;
        turn.items[2] = Item::Tool(command);
        assert_eq!(runs(turn), []);
        let mut scratch = Scratch::default();
        steps(turn, 0, |_| true, &mut scratch);
        assert_eq!(
            &scratch.steps[1..4],
            &[Step::Item(0, 1), Step::Item(0, 2), Step::Item(0, 3)]
        );
        let Item::Tool(edit) = &mut turn.items[3] else {
            panic!("edit")
        };
        let result = edit.result.take();
        assert_eq!(runs(turn), []);
        let Item::Tool(edit) = &mut turn.items[3] else {
            panic!("edit")
        };
        edit.result = result;
        assert_eq!(runs(turn), []);
        let Item::Tool(edit) = &mut turn.items[3] else {
            panic!("edit")
        };
        edit.call.name = ASK.into();
        assert_eq!(runs(turn), []);
    }

    #[test]
    fn edits_preserve_message_attachment_and_child_boundaries() {
        let t = Transcript::from_events(&fixture::diff_session(4, 1));
        let turn = t.turns().next().unwrap();
        let edit = turn.items[1].clone();
        let Item::Tool(tool) = &edit else {
            panic!("edit")
        };
        let mut attachment = tool.clone();
        attachment.result.as_mut().unwrap().attachments = Some(Box::default());
        let mut child = tool.clone();
        child.child = Some(ev_protocol::Child {
            session: "child".into(),
            machine: "local".into(),
        });
        for boundary in [
            turn.items[0].clone(),
            Item::Tool(attachment),
            Item::Tool(child),
        ] {
            let mut turn = turn.clone();
            turn.items = vec![
                edit.clone(),
                edit.clone(),
                edit.clone(),
                edit.clone(),
                boundary,
                edit.clone(),
                edit.clone(),
                edit.clone(),
                edit.clone(),
            ];
            assert_eq!(runs(&turn), [(0, 4), (5, 9)]);
        }
    }

    #[test]
    fn child_edits_group_without_eager_inline_diffs() {
        let t = Transcript::from_events(&fixture::diff_session(4, 1));
        let call = (2, 3);
        let mut folds = Folds::default();
        let collapsed = child_steps(&t, &folds, call, false);
        assert!(collapsed.contains(&Step::Run(0, 1)));
        assert!(!collapsed.iter().any(|s| matches!(s, Step::Nested(..))));
        folds.runs.insert(Key::child(call, 0, 1));
        let expanded = child_steps(&t, &folds, call, false);
        assert_eq!(
            expanded
                .iter()
                .filter(|s| matches!(s, Step::Nested(..)))
                .count(),
            4
        );
        assert!(folds.calls.is_empty(), "child output remains opt-in");
    }

    fn edited_transcript(cwd: &str, path: &str) -> Transcript {
        let mut transcript = Transcript::from_events(&fixture::diff_session(1, 1));
        transcript.state.session.cwd = cwd.into();
        let Entry::Turn(turn) = &mut transcript.entries[0] else {
            panic!("fixture starts with a turn")
        };
        let Item::Tool(tool) = &mut turn.items[1] else {
            panic!("fixture has a file edit after the prompt")
        };
        tool.call.arguments["path"] = path.into();
        let facts = tool.result.as_mut().unwrap().facts.as_mut().unwrap();
        facts.edit.as_mut().unwrap().path = path.into();
        facts.diff.as_mut().unwrap().path = path.into();
        transcript
    }

    #[test]
    fn file_edit_diff_rows_follow_workspace_containment_and_overrides() {
        for (cwd, path, open) in [
            ("/work/app", "/work/app/src/file.rs", true),
            ("/work/app", "src/file.rs", true),
            ("/work/app", "/work/app/nested/", true),
            ("/work/app/", "/work/app", true),
            ("/work/app", "/work/app/src/../file.rs", true),
            ("/work/app", "src/../file.rs", true),
            ("/work/app", "/work/app/./src/file.rs", true),
            ("/work/app", "/work/app//src/file.rs", true),
            ("/work/app", "/work/app/.hidden/file.rs", true),
            ("/work/app", "/work/./other/file.rs", false),
            ("/work/app", "/tmp/file.rs", false),
            ("/work/app", "/work/app-other/file.rs", false),
            ("/work/app", "../app/file.rs", false),
            ("/work/app", "/work/app/../app/file.rs", false),
            ("/work/app", "", false),
            ("relative", "src/file.rs", false),
        ] {
            let transcript = edited_transcript(cwd, path);
            let mut folds = Folds::default();
            open_all(&transcript, &mut folds);
            let shown = rows(&transcript, &folds, &no_children(), 0);
            assert!(shown.contains(&Row::Item(0, 1)), "header for {path:?}");
            assert_eq!(
                shown.iter().any(|row| matches!(row, Row::Diff(_))),
                open,
                "diff rows for {path:?} from {cwd:?}"
            );
        }

        let transcript = edited_transcript("/work/app", "/tmp/file.rs");
        let mut folds = Folds::default();
        open_all(&transcript, &mut folds);
        let key = Key::top(0, 1);
        assert!(
            !rows(&transcript, &folds, &no_children(), 0)
                .iter()
                .any(|row| matches!(row, Row::Diff(_)))
        );
        folds.calls.insert(key);
        assert!(
            rows(&transcript, &folds, &no_children(), 0)
                .iter()
                .any(|row| matches!(row, Row::Diff(_)))
        );
        folds.calls.remove(&key);
        assert!(
            !rows(&transcript, &folds, &no_children(), 0)
                .iter()
                .any(|row| matches!(row, Row::Diff(_)))
        );

        let transcript = edited_transcript("/work/app", "/work/app/src/file.rs");
        let mut folds = Folds::default();
        open_all(&transcript, &mut folds);
        assert!(
            rows(&transcript, &folds, &no_children(), 0)
                .iter()
                .any(|row| matches!(row, Row::Diff(_)))
        );
        folds.calls.insert(key);
        assert!(
            !rows(&transcript, &folds, &no_children(), 0)
                .iter()
                .any(|row| matches!(row, Row::Diff(_)))
        );
        folds.calls.remove(&key);
        assert!(
            rows(&transcript, &folds, &no_children(), 0)
                .iter()
                .any(|row| matches!(row, Row::Diff(_)))
        );
    }

    #[test]
    fn a_long_diff_shows_all_on_request() {
        let t = Transcript::from_events(&fixture::diff_session(1, 8));
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let views = ToolCache::default();
        let diff_rows = |folds: &Folds| -> Vec<DiffRow> {
            rows_with(&t, folds, &no_children(), &views, 0)
                .into_iter()
                .filter_map(|r| match r {
                    Row::Diff(d) => Some(d),
                    _ => None,
                })
                .collect()
        };
        let folded = diff_rows(&folds);
        assert_eq!(folded.len(), diff::SHOWN + 1);
        assert!(folded.iter().all(|row| !row.nested));
        assert_eq!(
            folded.last().unwrap().line,
            DiffLine::ShowAll(8 * 24 - diff::SHOWN)
        );
        let key = Key::top(folded[0].entry, folded[0].item);
        folds.full.insert(key);
        assert_eq!(diff_rows(&folds).len(), 8 * 24);
    }

    #[test]
    fn failed_test_runs_open_to_their_failures() {
        let t = transcript("tests");
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let kids = no_children();
        let shown = rows(&t, &folds, &kids, 0);
        let tests: Vec<TestRow> = shown
            .iter()
            .filter_map(|r| match r {
                Row::Test(row) => Some(*row),
                _ => None,
            })
            .collect();
        // the failed run stands apart from the call before it, its file
        // opens to its three cases, and the failed case to its message.
        let (entry, item) = (tests[0].entry, tests[0].item);
        assert!(shown.contains(&Row::Item(entry, item)));
        assert!(!shown.iter().any(|r| matches!(r, Row::Run(..))));
        let cases: Vec<_> = tests.iter().map(|r| (r.file, r.case)).collect();
        assert_eq!(cases, [(0, None), (0, Some(0)), (0, Some(1)), (0, Some(2))]);
        let failed = tests[3];
        let shape = |folds: &Folds, row| shape(&t, folds, &kids, Row::Test(row));
        assert_eq!(shape(&folds, failed), 1);
        assert_eq!(shape(&folds, tests[1]), 0);

        // folding the file hides its cases; folding the call, its files.
        folds.tests.insert((failed.key(), 0, None));
        assert_eq!(
            rows(&t, &folds, &kids, 0)
                .iter()
                .filter(|r| matches!(r, Row::Test(_)))
                .count(),
            1
        );
        folds.calls.insert(failed.key());
        assert!(
            !rows(&t, &folds, &kids, 0)
                .iter()
                .any(|r| matches!(r, Row::Test(_)))
        );
    }

    #[test]
    fn an_ask_call_shows_as_its_questions() {
        let t = transcript("question");
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let shown: Vec<&Item> = rows(&t, &folds, &no_children(), 0)
            .into_iter()
            .filter_map(|row| match row {
                Row::Item(e, i) => match &t.entries[e] {
                    Entry::Turn(turn) => turn.items.get(i),
                    Entry::Note(_) | Entry::Setup(_) => None,
                },
                _ => None,
            })
            .collect();
        assert!(
            !shown
                .iter()
                .any(|i| matches!(i, Item::Tool(tool) if tool.call.name == ASK)),
            "an ask call with questions is hidden"
        );
        assert_eq!(
            shown
                .iter()
                .filter(|i| matches!(i, Item::Question { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn folds_hide_turns_and_runs() {
        let t = busy_child();
        let kids = no_children();
        let mut folds = Folds::default();
        assert!(
            rows(&t, &folds, &kids, 0)
                .iter()
                .all(|r| matches!(r, Row::Turn(_))),
            "turns start folded"
        );
        open_all(&t, &mut folds);
        let open = rows(&t, &folds, &kids, 0);
        let entry = match open[0] {
            Row::Turn(entry) => entry,
            other => panic!("first row: {other:?}"),
        };
        let Some(Entry::Turn(turn)) = t.entries.get(entry) else {
            panic!("not a turn")
        };
        let Some(&(start, end)) = runs(turn).first() else {
            panic!("the fixture has a run of calls")
        };
        assert!(open.contains(&Row::Run(entry, start)));
        assert!(
            !open.contains(&Row::Item(entry, start)),
            "a run hides its calls"
        );

        folds.runs.insert(Key::top(entry, start));
        let unfolded = rows(&t, &folds, &kids, 0);
        let nested = unfolded
            .iter()
            .filter(|r| matches!(r, Row::Nested(..)))
            .count();
        assert_eq!(nested, end - start);
        assert_ne!(
            shape(&t, &folds, &kids, Row::Run(entry, start)),
            shape(&t, &Folds::default(), &kids, Row::Run(entry, start)),
            "opening a run changes its shape, so the list measures it again"
        );

        folds.open.remove(&entry);
        let folded = rows(&t, &folds, &kids, 0);
        assert!(
            !folded
                .iter()
                .any(|r| row_entry(*r) == entry && *r != Row::Turn(entry)),
            "a folded turn shows only its header"
        );
    }

    #[test]
    fn subagent_calls_stand_alone() {
        let t = transcript("subagent");
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let call = subagent_call(&t);
        let rows = rows(&t, &folds, &no_children(), 0);
        assert!(
            rows.contains(&Row::Item(call.0, call.1)),
            "a subagent call has its own line, not a place in a run"
        );
        assert!(!rows.iter().any(|r| matches!(r, Row::Run(..))));
    }

    #[test]
    fn an_open_subagent_call_shows_its_child_under_it() {
        let t = transcript("subagent");
        let call = subagent_call(&t);
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let mut kids = no_children();
        let mut child = Child::new("xps".into(), "5d78c9487205".into());
        child.transcript = busy_child();
        kids.insert(call, child);

        let folded = rows(&t, &folds, &kids, 0);
        assert!(
            !folded.iter().any(|r| matches!(r, Row::Child(..))),
            "a folded call hides its child"
        );

        folds.calls.insert(Key::top(call.0, call.1));
        let open = rows(&t, &folds, &kids, 0);
        let at = open
            .iter()
            .position(|r| *r == Row::Item(call.0, call.1))
            .unwrap();
        let steps: Vec<Step> = open[at + 1..]
            .iter()
            .map_while(|r| match r {
                Row::Child(c, s) if *c == call => Some(*s),
                _ => None,
            })
            .collect();
        let child = &kids[&call].transcript;
        let Some(Entry::Turn(turn)) = child.entries.first() else {
            panic!("the child fixture starts with a turn")
        };
        let (start, end) = runs(turn)[0];
        assert_eq!(
            steps,
            vec![Step::Run(0, start), Step::Item(0, end)],
            "the child's calls fold into a run, its answer follows, its task does not show"
        );
        assert_eq!(
            open.len(),
            folded.len() + steps.len(),
            "the child's rows are the only new rows"
        );

        folds.runs.insert(Key::child(call, 0, start));
        let nested = rows(&t, &folds, &kids, 0)
            .into_iter()
            .filter(|r| matches!(r, Row::Child(_, Step::Nested(..))))
            .count();
        assert_eq!(
            nested,
            end - start,
            "an open run in a child lists its calls"
        );
        assert_ne!(
            shape(&t, &folds, &kids, Row::Child(call, Step::Run(0, start))),
            shape(
                &t,
                &Folds::default(),
                &kids,
                Row::Child(call, Step::Run(0, start))
            ),
        );
    }

    #[test]
    fn a_growing_child_changes_its_rows() {
        let t = transcript("subagent");
        let call = subagent_call(&t);
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        folds.calls.insert(Key::top(call.0, call.1));
        let mut kids = no_children();
        kids.insert(call, Child::new("xps".into(), "5d78c9487205".into()));
        let empty = rows(&t, &folds, &kids, 0);
        assert!(
            empty.contains(&Row::Child(call, Step::Empty)),
            "a child with no steps says what it does"
        );

        // the child's calls arrive one at a time; the run that holds them
        // grows, so its shape changes and the list measures it again.
        let mut child_transcript = busy_child();
        let Entry::Turn(turn) = &mut child_transcript.entries[0] else {
            panic!("turn")
        };
        turn.items.pop();
        kids.get_mut(&call).unwrap().transcript = child_transcript.clone();
        let run = Row::Child(call, Step::Run(0, 1));
        let before = shape(&t, &folds, &kids, run);
        assert!(rows(&t, &folds, &kids, 0).contains(&run));
        let Entry::Turn(turn) = &mut child_transcript.entries[0] else {
            panic!("turn")
        };
        turn.items.push(turn.items[1].clone());
        kids.get_mut(&call).unwrap().transcript = child_transcript;
        assert_ne!(before, shape(&t, &folds, &kids, run));
    }

    #[test]
    fn only_open_or_live_running_children_are_followed() {
        let all = events("subagent");
        // stop before the subagent's result: the call runs.
        let result = all
            .iter()
            .rposition(|e| e.message.as_ref().is_some_and(|m| m.role == "tool"))
            .unwrap();
        let running = Transcript::from_events(&all[..result]);
        let folds = Folds::default();
        assert!(
            wanted_children(&running, &folds, false, false, false).is_empty(),
            "a replay does not load every child it passes"
        );
        assert_eq!(
            wanted_children(&running, &folds, true, false, false).len(),
            1
        );

        let done = transcript("subagent");
        assert!(
            wanted_children(&done, &folds, true, false, false).is_empty(),
            "a finished child shows only when opened"
        );
        assert_eq!(
            wanted_children(&done, &folds, false, true, false).len(),
            1,
            "the open timeline follows every child"
        );
        let mut folds = Folds::default();
        let call = subagent_call(&done);
        folds.calls.insert(Key::top(call.0, call.1));
        let wanted = wanted_children(&done, &folds, false, false, false);
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted[0].1.machine, "xps");
    }

    #[test]
    fn a_turn_shows_its_plan_once_where_it_began() {
        let t = transcript("plan");
        let kids = no_children();
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let e = t
            .entries
            .iter()
            .position(|e| matches!(e, Entry::Turn(_)))
            .unwrap();
        // items: prompt, plan, write, failed plan, plan, shell, plan, answer.
        assert_eq!(
            rows(&t, &folds, &kids, 0),
            [
                Row::Turn(e),
                Row::Item(e, 0),
                Row::Plan(e, 1),
                Row::Item(e, 2),
                Row::Item(e, 5),
                Row::Item(e, 7),
                Row::TurnEnd(e)
            ],
            "later plan calls stay hidden; shell commands keep their own surface"
        );
        folds.runs.insert(Key::top(e, 2));
        let nested: Vec<_> = rows(&t, &folds, &kids, 0)
            .into_iter()
            .filter(|r| matches!(r, Row::Nested(..)))
            .collect();
        assert!(
            nested.is_empty(),
            "two calls stay individual despite plan updates"
        );
    }

    #[test]
    fn a_plan_is_open_while_its_turn_runs() {
        let mut events = events("plan");
        let ended = transcript("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let turn = |t: &Transcript| t.turns().next().unwrap().clone();
        let key = Key::top(0, 1);
        let mut folds = Folds::default();
        assert!(folds.plan_open(&turn(&running), key));
        assert!(!folds.plan_open(&turn(&ended), key));
        folds.plans.insert(key);
        assert!(folds.plan_open(&turn(&ended), key), "the reader opened it");
        let before = plan_shape(&turn(&ended), &folds, key);
        folds.plans.clear();
        assert_ne!(before, plan_shape(&turn(&ended), &folds, key));
    }

    #[test]
    fn streamed_text_shows_at_the_end_of_the_open_running_turn() {
        let mut events = events("plan");
        let ended = transcript("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let streamed = Streamed {
            text: "## So far".into(),
            gap: false,
        };
        let mut folds = Folds::default();
        open_all(&ended, &mut folds);
        let e = running.entries.len() - 1;
        assert_eq!(stream_entry(&running, &folds, &streamed), Some(e));
        assert_eq!(
            stream_entry(&ended, &folds, &streamed),
            None,
            "the turn ended"
        );
        assert_eq!(stream_entry(&running, &folds, &Streamed::default()), None);
        folds.open.clear();
        assert_eq!(stream_entry(&running, &folds, &streamed), None, "folded");
    }

    #[test]
    fn whitespace_stream_reserves_no_rows_and_preserves_chunks() {
        let mut events = events("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let mut folds = Folds::default();
        open_all(&running, &mut folds);
        let mut growing = Growing::default();
        let mut streamed = Streamed {
            text: " \n\t".into(),
            gap: false,
        };
        assert_eq!(stream_entry(&running, &folds, &streamed), None);
        assert_eq!(
            stream_rows(&running, &folds, &streamed, &mut growing),
            [] as [(Row, u64); 0]
        );
        streamed.text.push_str("hello ");
        assert_ne!(
            stream_rows(&running, &folds, &streamed, &mut growing),
            [] as [(Row, u64); 0]
        );
        assert_eq!(streamed.text, " \n\thello ");
    }

    #[test]
    fn expanded_streamed_text_shows_a_row_per_final_block() {
        let mut events = events("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let mut folds = Folds::default();
        open_all(&running, &mut folds);
        let e = running.entries.len() - 1;
        let mut growing = Growing::default();
        let mut streamed = Streamed {
            text: "## So far".into(),
            gap: false,
        };
        let rows = stream_rows(&running, &folds, &streamed, &mut growing);
        assert_eq!(rows, [(Row::Stream(e, usize::MAX), 9)]);
        let key = stream_key(&running).unwrap();
        streamed.text.push_str("\n\nOne.\n\nTwo.\n\nThree");
        let collapsed = stream_rows(&running, &folds, &streamed, &mut growing);
        assert_eq!(
            collapsed.len(),
            1,
            "the whole response shares one collapsed viewport"
        );
        folds.full.insert(key);
        streamed.text.push_str("\n\nOne.\n\nTwo.\n\nThree");
        let rows = stream_rows(&running, &folds, &streamed, &mut growing);
        let parts: Vec<Row> = rows.iter().map(|(row, _)| *row).collect();
        assert_eq!(parts.len(), growing.parts()[0].len() + 1);
        assert!(parts.len() > 1, "final blocks get rows of their own");
        assert_eq!(
            rows.last(),
            Some(&(Row::Stream(e, parts.len() - 1), streamed.text.len() as u64))
        );
        assert!(
            rows[..rows.len() - 1].iter().all(|(_, shape)| *shape == 0),
            "final blocks never change"
        );
    }

    /// A streamed diagram shown as source re-measures its row, keyed as
    /// the message will land, so the choice survives the message.
    #[test]
    fn a_streamed_diagram_shown_as_source_changes_its_row() {
        let mut events = events("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let mut folds = Folds::default();
        open_all(&running, &mut folds);
        let streamed = Streamed {
            text: "Look:\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\nMore.\n\nAnd more".into(),
            gap: false,
        };
        folds.full.insert(stream_key(&running).unwrap());
        let mut growing = Growing::default();
        let before = stream_rows(&running, &folds, &streamed, &mut growing);
        let hash = crate::diagram::hash("flowchart LR\n  A --> B");
        let key = stream_key(&running).expect("a running turn");
        folds.sources.insert((key, hash));
        let after = stream_rows(&running, &folds, &streamed, &mut growing);
        let changed: Vec<_> = before
            .iter()
            .zip(&after)
            .filter(|(a, b)| a != b)
            .map(|(_, b)| b.1)
            .collect();
        assert_eq!(changed, [hash], "only the diagram's row changes");
    }
}

#[cfg(test)]
mod setup_tests {
    use super::*;

    struct SetupDisclosure {
        view: gpui::Entity<super::super::SessionView>,
        setup: ev_protocol::Setup,
    }

    impl gpui::Render for SetupDisclosure {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            crate::cards::setup(
                0,
                0,
                &self.setup,
                self.view.read(cx).folds.setup.contains(&0),
                &self.view,
            )
        }
    }

    #[test]
    fn setup_is_collapsed_until_opened() {
        let event = serde_json::from_value(serde_json::json!({
            "seq":1,"time":"2026-10-18T12:00:00Z","type":"session",
            "session":{"id":"s","cwd":"/work","settings":{"model":"m","permissions":"full-access"},"workspace":{"repository":"repo","base_ref":"main","alias":"origin","endpoint":"local","endpoint_hash":"hash","request_hash":"hash","id":"s","path":"/work","branch":"ev/task/s"}}
        }))
        .unwrap();
        let t = Transcript::from_events(&[event]);
        let mut folds = Folds::default();
        let rows = |folds: &Folds| rows_with(&t, folds, &HashMap::new(), &ToolCache::default(), 0);
        assert_eq!(rows(&folds), [Row::Setup(0)]);
        folds.setup.insert(0);
        assert_eq!(rows(&folds), [Row::Setup(0), Row::SetupDetails(0)]);
    }
    #[test]
    fn setup_toggle_remeasures_the_view() {
        use gpui::AppContext as _;
        let mut cx = gpui::TestAppContext::single();
        let view = cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let client = ev_client::Client::new(
                ev_client::Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
                "ev-view-test",
            );
            let mut view = super::super::SessionView::with_feed(
                "test".into(),
                "test".into(),
                client,
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            let session = serde_json::from_value(serde_json::json!({
                "seq":1,"time":"2026-10-18T12:00:00Z","type":"session",
                "session":{"id":"test","cwd":"/work","workspace":{"repository":"repo","base_ref":"main","alias":"origin","endpoint":"local","endpoint_hash":"hash","request_hash":"hash","id":"test","path":"/work","branch":"ev/task/test"}}
            })).unwrap();
            view.transcript.push(&session);
            view.relayout(false);
            view
        });
        view.update(&mut cx, |v, cx| {
            assert_eq!(v.rows.len(), 1);
            v.toggle_setup(0, cx);
            assert_eq!(v.rows.len(), 2);
            assert_eq!(v.rows[1].0, Row::SetupDetails(0));
            v.transcript.unreadable(2, "broken event".into());
            v.transcript.unreadable(3, "another broken event".into());
            v.relayout(false);
            for (seq, kind, payload) in [
                (4, "workspace_base", serde_json::json!({"commit":"def","recipe_key":"recipe"})),
                (5, "workspace_error", serde_json::json!({"phase":"volume","message":"disk full"})),
                (6, "workspace_ready", serde_json::json!({"id":"test","path":"/work","branch":"ev/task/test","commit":"def"})),
            ] {
                let before = v.rows[1].1;
                let mut event = serde_json::json!({"seq":seq,"time":"2026-10-18T12:00:04Z","type":kind});
                event[kind] = payload;
                let event = serde_json::from_value(event).unwrap();
                v.apply(vec![crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(event)))], cx);
                assert_ne!(before, v.rows[1].1, "{kind} must refresh expanded setup past unreadable entries");
            }
            v.toggle_setup(0, cx);
            assert_eq!(v.rows.len(), 3);
        });
        let setup = view.update(&mut cx, |v, _| {
            v.transcript
                .entries
                .iter()
                .find_map(|entry| {
                    if let Entry::Setup(setup) = entry {
                        Some(setup.as_ref().clone())
                    } else {
                        None
                    }
                })
                .unwrap()
        });
        let (_, visual) = cx.add_window_view(|_, _| SetupDisclosure {
            view: view.clone(),
            setup,
        });
        visual.update(|window, cx| {
            window.draw(cx).clear();
            window.focus_next();
        });
        visual.simulate_keystrokes("enter");
        view.update(visual, |v, _| assert!(v.folds.setup.contains(&0)));
        visual.simulate_keystrokes("space");
        view.update(visual, |v, _| assert!(!v.folds.setup.contains(&0)));
    }
}

#[cfg(all(test, feature = "perf"))]
mod workload_perf {
    use super::*;
    use crate::bench::{Timer, headless};
    use std::hint::black_box;

    #[test]
    #[ignore = "manual headless performance comparison"]
    fn bench_workload_run_rows() {
        for count in [4, 100, 1000] {
            for opened in [false, true] {
                let mut transcript =
                    Transcript::from_events(&super::super::fixture::diff_session(1, 1));
                let Entry::Turn(turn) = transcript
                    .entries
                    .iter_mut()
                    .find(|e| matches!(e, Entry::Turn(_)))
                    .unwrap()
                else {
                    panic!("turn")
                };
                let mut tool = turn
                    .items
                    .iter()
                    .find(|item| matches!(item, Item::Tool(_)))
                    .unwrap()
                    .clone();
                if let Item::Tool(call) = &mut tool {
                    call.result = None;
                }
                turn.items = (0..count)
                    .flat_map(|_| {
                        [
                            tool.clone(),
                            tool.clone(),
                            Item::Assistant {
                                seq: 0,
                                time: turn.start,
                                text: "next group".into(),
                                interrupted: false,
                                marks: Vec::new(),
                            },
                        ]
                    })
                    .collect();
                let mut folds = Folds::default();
                for (entry, e) in transcript.entries.iter().enumerate() {
                    if let Entry::Turn(turn) = e {
                        folds.open.insert(entry);
                        if opened {
                            for (start, _) in runs(turn) {
                                folds.runs.insert(Key::top(entry, start));
                            }
                        }
                    }
                }
                let children = HashMap::new();
                let views = ToolCache::default();
                headless::measure(
                    &format!("viewer.run_rows.{count}.open{opened}"),
                    count,
                    || {
                        let timer = Timer::start();
                        black_box(rows_with(
                            black_box(&transcript),
                            &folds,
                            &children,
                            &views,
                            0,
                        ));
                        (timer.stop(), 1)
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn run_steps_keep_item_order_when_boundaries_advance() {
        for count in [0, 1, 2, 1000] {
            let mut transcript =
                Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            let Entry::Turn(turn) = transcript
                .entries
                .iter_mut()
                .find(|e| matches!(e, Entry::Turn(_)))
                .unwrap()
            else {
                panic!("turn")
            };
            let mut tool = turn
                .items
                .iter()
                .find(|item| matches!(item, Item::Tool(_)))
                .unwrap()
                .clone();
            if let Item::Tool(call) = &mut tool {
                call.result = None;
            }
            turn.items = (0..count)
                .flat_map(|_| {
                    [
                        tool.clone(),
                        tool.clone(),
                        tool.clone(),
                        tool.clone(),
                        Item::Assistant {
                            seq: 0,
                            time: turn.start,
                            text: "next group".into(),
                            interrupted: false,
                            marks: Vec::new(),
                        },
                    ]
                })
                .collect();
            let mut scratch = Scratch::default();
            steps(turn, 0, |start| start % 2 == 0, &mut scratch);
            let mut expected = Vec::new();
            for group in 0..count {
                let start = group * 5;
                expected.push(Step::Run(0, start));
                if start % 2 == 0 {
                    expected.extend((start..start + 4).map(|i| Step::Nested(0, i)));
                }
                expected.push(Step::Item(0, start + 4));
            }
            assert_eq!(scratch.steps, expected);
        }
    }
}
