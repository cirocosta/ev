use std::collections::BTreeMap;
use std::path::{Component, Path};

use ev_protocol::git_review::{File, FileStatus, ModeChange, Trees};
use ev_protocol::{DiffFacts, Hunk};

use super::{Git, ServerError, invalid_output, require_commit};

const PATCH_LINES: usize = 8_192;
const PATCH_BYTES: usize = 384 * 1024;
const LINE_BYTES: usize = 8 * 1024;

impl Git<'_> {
    fn diff(
        &self,
        trees: &Trees,
        flags: &[&str],
        path: Option<&str>,
    ) -> Result<String, ServerError> {
        require_commit(&trees.head)?;
        let mut args = vec![
            "--literal-pathspecs",
            "diff-tree",
            "-r",
            "--no-commit-id",
            "--no-relative",
            "--no-renames",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--submodule=short",
            "--diff-algorithm=myers",
        ];
        args.extend_from_slice(flags);
        if let Some(base) = &trees.base {
            require_commit(base)?;
            args.push(base);
        } else {
            let commit = self.read(&["cat-file", "commit", &trees.head])?;
            let (headers, _) = commit.split_once("\n\n").ok_or_else(invalid_output)?;
            if headers.lines().any(|line| line.starts_with("parent ")) {
                return Err(ServerError::invalid(
                    "the parent commit is needed for this patch; fetch more history if the worktree is shallow",
                ));
            }
            args.push("--root");
        }
        args.extend([trees.head.as_str(), "--"]);
        if let Some(path) = path {
            if path.is_empty()
                || path.as_bytes().contains(&0)
                || !Path::new(path)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err(ServerError::invalid("choose a file in the worktree"));
            }
            args.push(path);
        }
        self.read(&args)
    }

    pub(super) fn files(&self, trees: &Trees) -> Result<Vec<File>, ServerError> {
        let text = self.diff(trees, &["--raw", "--numstat", "-z"], None)?;
        let mut fields = text.split_terminator('\0').peekable();
        let mut statuses = BTreeMap::new();
        let mut files = Vec::new();
        while let Some(raw) = fields.next_if(|line| line.starts_with(':')) {
            let path = fields.next().ok_or_else(invalid_output)?;
            let status = match raw.rsplit(' ').next() {
                Some("A") => FileStatus::Added,
                Some("D") => FileStatus::Deleted,
                Some("M") => FileStatus::Modified,
                Some("T") => FileStatus::TypeChanged,
                _ => return Err(invalid_output()),
            };
            let mut modes = raw.strip_prefix(':').ok_or_else(invalid_output)?.split(' ');
            let before = modes.next().ok_or_else(invalid_output)?;
            let after = modes.next().ok_or_else(invalid_output)?;
            let mode = (before != after
                && !matches!(status, FileStatus::Added | FileStatus::Deleted))
            .then(|| ModeChange {
                before: before.to_owned(),
                after: after.to_owned(),
            });
            statuses.insert(path, (status, mode));
        }
        for field in fields {
            let mut pieces = field.splitn(3, '\t');
            let added = pieces.next().ok_or_else(invalid_output)?;
            let removed = pieces.next().ok_or_else(invalid_output)?;
            let path = pieces.next().ok_or_else(invalid_output)?;
            let (status, mode) = statuses.remove(path).ok_or_else(invalid_output)?;
            let binary = added == "-" && removed == "-";
            let (added, removed) = if binary {
                (0, 0)
            } else {
                (
                    added.parse().map_err(|_| invalid_output())?,
                    removed.parse().map_err(|_| invalid_output())?,
                )
            };
            files.push(File {
                path: path.to_owned(),
                status,
                added,
                removed,
                binary,
                mode,
            });
        }
        if !statuses.is_empty() {
            return Err(invalid_output());
        }
        Ok(files)
    }

    pub(super) fn patch(&self, trees: &Trees, path: &str) -> Result<DiffFacts, ServerError> {
        // Literal pathspecs still include descendants when a file becomes a
        // directory. Pick the exact raw entry and keep only its status.
        let raw = self.diff(trees, &["--raw", "-z"], Some(path))?;
        let mut fields = raw.split_terminator('\0');
        let mut status = None;
        while let Some(header) = fields.next() {
            if fields.next().ok_or_else(invalid_output)? == path {
                status = header.rsplit(' ').next();
                break;
            }
        }
        let exact = match status {
            Some("A") => "--diff-filter=A",
            Some("D") => "--diff-filter=D",
            Some("M") => "--diff-filter=M",
            Some("T") => "--diff-filter=T",
            _ => {
                return Err(ServerError::not_found(
                    "the file did not change in this comparison",
                ));
            }
        };
        let diff = self.diff(
            trees,
            &[
                "--patch",
                exact,
                "--unified=3",
                "--inter-hunk-context=0",
                "--output-indicator-new=+",
                "--output-indicator-old=-",
                "--output-indicator-context= ",
            ],
            Some(path),
        )?;
        parse(&diff, path)
    }
}

fn parse(text: &str, path: &str) -> Result<DiffFacts, ServerError> {
    // Keep each hunk complete so both layouts preserve the line numbers.
    // Newline markers are metadata and do not consume source lines.
    let mut facts = DiffFacts {
        path: path.to_owned(),
        ..DiffFacts::default()
    };
    let (mut in_hunk, mut clipped) = (false, false);
    let (mut rows, mut bytes) = (0, 0);
    for line in text.split_terminator('\n') {
        if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if let Some(rest) = line.strip_prefix("@@ -") {
            in_hunk = true;
            if clipped {
                continue;
            }
            let (range, section) = rest.split_once(" @@").ok_or_else(invalid_output)?;
            let (before, after) = range.split_once(" +").ok_or_else(invalid_output)?;
            let (old_start, old_lines) = coordinates(before)?;
            let (new_start, new_lines) = coordinates(after)?;
            facts.hunks.push(Hunk {
                old_start,
                old_lines,
                new_start,
                new_lines,
                section: section.trim_start().chars().take(200).collect(),
                lines: Vec::new(),
            });
        } else if in_hunk && matches!(line.as_bytes().first(), Some(b' ' | b'+' | b'-')) {
            if clipped
                || rows == PATCH_LINES
                || line.len() > LINE_BYTES
                || bytes + line.len() > PATCH_BYTES
            {
                clipped = true;
                facts.more += 1;
            } else if let Some(hunk) = facts.hunks.last_mut() {
                hunk.lines.push(line.to_owned());
                rows += 1;
                bytes += line.len();
            }
        }
    }
    Ok(facts)
}

fn coordinates(range: &str) -> Result<(u64, u64), ServerError> {
    let (start, count) = range.split_once(',').unwrap_or((range, "1"));
    Ok((
        start.parse().map_err(|_| invalid_output())?,
        count.parse().map_err(|_| invalid_output())?,
    ))
}
