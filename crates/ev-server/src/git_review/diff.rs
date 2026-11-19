use std::collections::BTreeMap;
use std::path::{Component, Path};

use ev_protocol::git_review::{File, FileStatus, Trees};
use ev_protocol::{DiffFacts, Hunk};

use super::{Git, ServerError, invalid_output, require_commit};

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
            let commit = self
                .commits(&[&trees.head])?
                .pop()
                .ok_or_else(invalid_output)?;
            if !commit.parents.is_empty() {
                return Err(ServerError::invalid("only a root commit can omit its base"));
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
            statuses.insert(path, status);
        }
        for field in fields {
            let mut pieces = field.splitn(3, '\t');
            let added = pieces.next().ok_or_else(invalid_output)?;
            let removed = pieces.next().ok_or_else(invalid_output)?;
            let path = pieces.next().ok_or_else(invalid_output)?;
            let status = statuses.remove(path).ok_or_else(invalid_output)?;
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
            });
        }
        if !statuses.is_empty() {
            return Err(invalid_output());
        }
        Ok(files)
    }

    pub(super) fn patch(&self, trees: &Trees, path: &str) -> Result<DiffFacts, ServerError> {
        let diff = self.diff(
            trees,
            &[
                "--patch",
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
    let mut files = 0;
    for line in text.split_terminator('\n') {
        if line.starts_with("diff --git ") {
            files += 1;
            if files > 1 {
                return Err(ServerError::invalid(
                    "select one changed file to read its patch",
                ));
            }
        } else if let Some(rest) = line.strip_prefix("@@ -") {
            let (range, section) = rest.split_once(" @@").ok_or_else(invalid_output)?;
            let (before, after) = range.split_once(" +").ok_or_else(invalid_output)?;
            let (old_start, old_lines) = coordinates(before)?;
            let (new_start, new_lines) = coordinates(after)?;
            facts.hunks.push(Hunk {
                old_start,
                old_lines,
                new_start,
                new_lines,
                section: section.trim_start().to_owned(),
                lines: Vec::new(),
            });
        } else if let Some(hunk) = facts.hunks.last_mut()
            && matches!(line.as_bytes().first(), Some(b' ' | b'+' | b'-' | b'\\'))
        {
            hunk.lines.push(line.to_owned());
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
