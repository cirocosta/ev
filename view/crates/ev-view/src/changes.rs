//! The changeset of a session: every file it and its subagents changed,
//! grouped by machine and directory, with how much each changed and who
//! changed it. Each file opens to its net diff, which the server of the
//! session that changed it computes, or to its steps, each edit in order.

use std::collections::HashMap;

use ev_protocol::{Entry, FileChange, Item, Transcript};

/// Who changed a file: the session, or the child of one of its subagent
/// calls.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub machine: String,
    pub session: String,
    /// The subagent call, by entry and item, whose child this is.
    pub call: Option<(usize, usize)>,
    pub label: String,
    pub cwd: String,
}

/// One edit of a file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub source: usize,
    pub human: bool,
    pub entry: usize,
    pub item: usize,
    pub added: u64,
    pub removed: u64,
}

/// A changed file and its edits, in order.
#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub group: usize,
    pub path: String,
    /// The path from the group's directory, or the whole path when it is
    /// outside.
    pub short: String,
    pub added: u64,
    pub removed: u64,
    /// The sources that changed it, in the order of their first edit.
    pub sources: Vec<usize>,
    pub steps: Vec<Step>,
}

/// A machine and a directory whose files changed.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub machine: String,
    pub dir: String,
}

/// A row of the file list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Row {
    Group(usize),
    File(usize),
}

/// The changeset, shared by the bar totals and the Changes pane.
#[derive(Debug, Default)]
pub struct Changes {
    pub sources: Vec<Source>,
    pub groups: Vec<Group>,
    pub files: Vec<File>,
    pub rows: Vec<Row>,
}

impl Changes {
    /// The additions and removals shown across the file list.
    pub fn totals(&self) -> (u64, u64) {
        self.files.iter().fold((0, 0), |(added, removed), file| {
            (added + file.added, removed + file.removed)
        })
    }

    /// The row of a file.
    pub fn row_of(&self, file: usize) -> Option<usize> {
        self.rows.iter().position(|r| *r == Row::File(file))
    }

    /// The file after or before `file` by `delta`, staying in range.
    pub fn step(&self, file: usize, delta: isize) -> usize {
        let last = self.files.len().saturating_sub(1);
        file.saturating_add_signed(delta).min(last)
    }
}

/// The files that `transcripts` changed, one per source in order.
pub fn build(sources: Vec<Source>, transcripts: &[&Transcript]) -> Changes {
    let mut changes = Changes::default();
    let mut groups: HashMap<(String, String), usize> = HashMap::new();
    let mut files: HashMap<(usize, String), usize> = HashMap::new();
    for (source, t) in transcripts.iter().enumerate() {
        let Some(s) = sources.get(source) else { break };
        let group = *groups
            .entry((s.machine.clone(), s.cwd.clone()))
            .or_insert_with(|| {
                changes.groups.push(Group {
                    machine: s.machine.clone(),
                    dir: s.cwd.clone(),
                });
                changes.groups.len() - 1
            });
        for (entry, e) in t.entries.iter().enumerate() {
            for (item, path, added, removed, human) in entry_edits(e) {
                let file = *files.entry((group, path.to_string())).or_insert_with(|| {
                    changes.files.push(File {
                        group,
                        path: path.to_string(),
                        short: relative(path, &s.cwd),
                        added: 0,
                        removed: 0,
                        sources: Vec::new(),
                        steps: Vec::new(),
                    });
                    changes.files.len() - 1
                });
                let f = &mut changes.files[file];
                f.added += added;
                f.removed += removed;
                if !f.sources.contains(&source) {
                    f.sources.push(source);
                }
                f.steps.push(Step {
                    source,
                    human,
                    entry,
                    item,
                    added,
                    removed,
                });
            }
        }
    }
    changes.sources = sources;
    // the list reads by group, then by path.
    changes
        .files
        .sort_by(|a, b| (a.group, &a.short).cmp(&(b.group, &b.short)));
    let mut group = None;
    for (ix, f) in changes.files.iter().enumerate() {
        if group != Some(f.group) {
            group = Some(f.group);
            changes.rows.push(Row::Group(f.group));
        }
        changes.rows.push(Row::File(ix));
    }
    changes
}

/// Counts the same edits as the file list without building its rows or paths.
pub fn totals(transcript: &Transcript) -> (u64, u64) {
    transcript
        .entries
        .iter()
        .flat_map(entry_edits)
        .fold((0, 0), |(added, removed), (_, _, a, r, _)| {
            (added + a, removed + r)
        })
}

fn entry_edits(entry: &Entry) -> impl Iterator<Item = (usize, &str, u64, u64, bool)> {
    let note = match entry {
        Entry::Note(ev_protocol::Note::FileEdit { edit, .. }) => Some((
            0,
            edit.edit.path.as_str(),
            edit.edit.added,
            edit.edit.removed,
            true,
        )),
        _ => None,
    };
    let items = match entry {
        Entry::Turn(turn) => turn.items.as_slice(),
        _ => &[],
    };
    note.into_iter()
        .chain(items.iter().enumerate().filter_map(|(item, i)| {
            if let Item::Note(ev_protocol::Note::FileEdit { edit, .. }) = i {
                return Some((
                    item,
                    edit.edit.path.as_str(),
                    edit.edit.added,
                    edit.edit.removed,
                    true,
                ));
            }
            edit(i).map(|(path, added, removed)| (item, path, added, removed, false))
        }))
}

/// The path and line counts of a file change that took effect.
fn edit(item: &Item) -> Option<(&str, u64, u64)> {
    let Item::Tool(tool) = item else { return None };
    let result = crate::tools::succeeded(tool.result.as_ref())?;
    let edit = result.facts.as_ref()?.edit.as_ref()?;
    Some((edit.path.as_str(), edit.added, edit.removed))
}

/// `path` from `dir` when it is inside it.
pub fn relative(path: &str, dir: &str) -> String {
    let dir = dir.trim_end_matches('/');
    match path.strip_prefix(dir).and_then(|p| p.strip_prefix('/')) {
        Some(rest) if !dir.is_empty() => rest.to_string(),
        _ => path.to_string(),
    }
}

/// What the server said of a session's files, as it arrives.
#[derive(Debug, Clone, PartialEq)]
pub enum Net {
    Loading,
    Ready(Vec<FileChange>),
    Failed(String),
}

/// The net change of a file from the first source that changed it.
pub fn net_of<'a>(
    nets: &'a HashMap<(String, String), Net>,
    changes: &Changes,
    file: &File,
) -> Result<Option<&'a FileChange>, String> {
    let Some(source) = file.sources.first().and_then(|s| changes.sources.get(*s)) else {
        return Ok(None);
    };
    match nets.get(&(source.machine.clone(), source.session.clone())) {
        None | Some(Net::Loading) => Ok(None),
        Some(Net::Failed(why)) => Err(why.clone()),
        Some(Net::Ready(files)) => Ok(files.iter().find(|f| f.path == file.path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(session: &str, cwd: &str, call: Option<(usize, usize)>) -> Source {
        Source {
            machine: "mac".into(),
            session: session.into(),
            call,
            label: session.into(),
            cwd: cwd.into(),
        }
    }

    #[test]
    fn human_first_changes_have_their_own_steps_and_source_authority() {
        let mut events = crate::session::diff_events(0, 0);
        events.truncate(1);
        let edit = serde_json::from_value(serde_json::json!({
            "seq":2,"time":"2026-10-19T10:00:00Z","type":"file.edit",
            "file_edit":{"client":"person","edit":{"path":"/w/a.rs","added":3,"removed":2,
            "before_hash":"a".repeat(16),"after_hash":"b".repeat(16)}}
        }))
        .unwrap();
        events.push(edit);
        let transcript = Transcript::from_events(&events);
        let changes = build(vec![source("child", "/w", Some((2, 4)))], &[&transcript]);
        assert_eq!(changes.files.len(), 1);
        assert_eq!(changes.files[0].short, "a.rs");
        assert_eq!(changes.files[0].added, 3);
        assert_eq!(totals(&transcript), changes.totals());
        assert!(changes.files[0].steps[0].human);
        assert_eq!(changes.sources[0].call, Some((2, 4)));
        assert_eq!(changes.sources[0].session, "child");
    }

    #[test]
    fn files_group_by_directory_and_add_up_their_steps() {
        let root = Transcript::from_events(&crate::session::diff_events(3, 1));
        let child = Transcript::from_events(&crate::session::diff_events(2, 1));
        let changes = build(
            vec![
                source("root", "/w", None),
                source("kid", "/w", Some((1, 2))),
            ],
            &[&root, &child],
        );
        assert_eq!(Changes::default().totals(), (0, 0));
        assert_eq!(changes.groups.len(), 1);
        assert_eq!(changes.files.len(), 3);
        assert_eq!(changes.totals(), (50, 50));
        assert_eq!(totals(&root), (30, 30));
        assert_eq!(totals(&child), (20, 20));
        let shared = &changes.files[0];
        assert_eq!(shared.short, "src/file0.rs");
        assert_eq!(shared.sources, vec![0, 1]);
        assert_eq!((shared.steps.len(), shared.added), (2, 20));
        assert_eq!(changes.rows[0], Row::Group(0));
        assert_eq!(changes.row_of(2), Some(3));
        assert_eq!((changes.step(0, -1), changes.step(2, 5)), (0, 2));
        let elsewhere = build(
            vec![source("root", "/w", None), source("kid", "/x", None)],
            &[&root, &child],
        );
        assert_eq!((elsewhere.groups.len(), elsewhere.files.len()), (2, 5));
        assert_eq!(elsewhere.files[4].short, "/w/src/file1.rs");
    }
}
