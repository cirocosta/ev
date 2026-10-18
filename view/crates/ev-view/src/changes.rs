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

/// The changeset, built when the transcripts change while it shows.
#[derive(Debug, Default)]
pub struct Changes {
    pub sources: Vec<Source>,
    pub groups: Vec<Group>,
    pub files: Vec<File>,
    pub rows: Vec<Row>,
}

impl Changes {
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
            let Entry::Turn(turn) = e else { continue };
            for (item, i) in turn.items.iter().enumerate() {
                let Some((path, added, removed)) = edit(i) else {
                    continue;
                };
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
    let mut order: Vec<usize> = (0..changes.files.len()).collect();
    order.sort_by(|a, b| {
        let (a, b) = (&changes.files[*a], &changes.files[*b]);
        (a.group, &a.short).cmp(&(b.group, &b.short))
    });
    let files: Vec<File> = order
        .iter()
        .map(|old| changes.files[*old].clone())
        .collect();
    changes.files = files;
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

/// The path and line counts of a file change that took effect.
fn edit(item: &Item) -> Option<(&str, u64, u64)> {
    let Item::Tool(tool) = item else { return None };
    let result = tool
        .result
        .as_ref()
        .filter(|r| !r.failed && !r.interrupted)?;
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
        assert_eq!(changes.groups.len(), 1);
        assert_eq!(changes.files.len(), 3);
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
