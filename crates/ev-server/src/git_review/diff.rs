use std::collections::BTreeMap;
use std::path::{Component, Path};

use ev_protocol::git_review::{File, FileStatus, ModeChange, Patch, Trees};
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
    ) -> Result<Vec<u8>, ServerError> {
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
        self.bytes(&args)
    }

    pub(super) fn files(&self, trees: &Trees) -> Result<Vec<File>, ServerError> {
        let raw = self.diff(trees, &["--raw", "--numstat", "-z"], None)?;
        parse_files(&raw)
    }

    pub(super) fn patch(&self, trees: &Trees, path: &str) -> Result<Patch, ServerError> {
        // Literal pathspecs still include descendants when a file becomes a
        // directory. Pick the exact raw entry and keep only its status.
        let raw = self.diff(trees, &["--raw", "-z"], Some(path))?;
        let mut fields = nul_fields(&raw);
        let mut status = None;
        while let Some(header) = fields.next() {
            if fields.next().ok_or_else(invalid_output)? == path.as_bytes() {
                status = std::str::from_utf8(header)
                    .ok()
                    .and_then(|header| header.rsplit(' ').next());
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
        match std::str::from_utf8(&diff) {
            Ok(text) => parse(text, path),
            Err(_) => Ok(Patch {
                diff: DiffFacts {
                    path: path.to_owned(),
                    ..DiffFacts::default()
                },
                unreadable_text: true,
                ..Patch::default()
            }),
        }
    }
}

fn nul_fields(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .strip_suffix(&[0])
        .unwrap_or(bytes)
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
}

fn parse_files(raw: &[u8]) -> Result<Vec<File>, ServerError> {
    let mut fields = nul_fields(raw).peekable();
    let mut statuses = BTreeMap::new();
    let mut files = Vec::new();
    while let Some(raw) = fields.next_if(|line| line.starts_with(b":")) {
        let raw = std::str::from_utf8(raw).map_err(|_| invalid_output())?;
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
        let mode = (before != after && !matches!(status, FileStatus::Added | FileStatus::Deleted))
            .then(|| ModeChange {
                before: before.to_owned(),
                after: after.to_owned(),
            });
        statuses.insert(path, (status, mode));
    }
    for field in fields {
        let [added, removed, path] =
            <[&[u8]; 3]>::try_from(field.splitn(3, |byte| *byte == b'\t').collect::<Vec<_>>())
                .map_err(|_| invalid_output())?;
        let (status, mode) = statuses.remove(path).ok_or_else(invalid_output)?;
        let binary = added == b"-" && removed == b"-";
        let count = |bytes| {
            std::str::from_utf8(bytes)
                .ok()
                .and_then(|word| word.parse().ok())
                .ok_or_else(invalid_output)
        };
        let (added, removed) = if binary {
            (0, 0)
        } else {
            (count(added)?, count(removed)?)
        };
        let unreadable_path = std::str::from_utf8(path).is_err();
        let path = String::from_utf8_lossy(path).into_owned();
        files.push(File {
            path,
            status,
            added,
            removed,
            binary,
            mode,
            unreadable_path,
        });
    }
    if !statuses.is_empty() {
        return Err(invalid_output());
    }
    Ok(files)
}

fn parse(text: &str, path: &str) -> Result<Patch, ServerError> {
    // Keep each hunk complete so both layouts preserve the line numbers.
    // Newline markers are metadata and do not consume source lines.
    let mut facts = DiffFacts {
        path: path.to_owned(),
        ..DiffFacts::default()
    };
    let (mut in_hunk, mut clipped) = (false, false);
    let (mut no_newline_before, mut no_newline_after) = (false, false);
    let mut sign = 0;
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
        } else if in_hunk && line.starts_with("\\ ") {
            no_newline_before |= matches!(sign, b' ' | b'-');
            no_newline_after |= matches!(sign, b' ' | b'+');
        } else if in_hunk && matches!(line.as_bytes().first(), Some(b' ' | b'+' | b'-')) {
            sign = line.as_bytes()[0];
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
    Ok(Patch {
        diff: facts,
        no_newline_before,
        no_newline_after,
        unreadable_text: false,
    })
}

fn coordinates(range: &str) -> Result<(u64, u64), ServerError> {
    let (start, count) = range.split_once(',').unwrap_or((range, "1"));
    Ok((
        start.parse().map_err(|_| invalid_output())?,
        count.parse().map_err(|_| invalid_output())?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_non_utf8_path_preserves_the_rest_of_the_listing() {
        let raw = b":100644 100644 a b M\0x\xff\0:100644 100644 a b M\0src.rs\0\x31\t1\tx\xff\0\x32\t3\tsrc.rs\0";
        let files = parse_files(raw).unwrap();
        assert!(files[0].unreadable_path);
        assert_eq!(files[1].path, "src.rs");
        assert!(!files[1].unreadable_path);
        assert_eq!((files[1].added, files[1].removed), (2, 3));
    }

    #[test]
    fn final_newline_changes_are_metadata() {
        let text = "@@ -1 +1 @@\n-same\n\\ No newline at end of file\n+same\n";
        let patch = parse(text, "file").unwrap();
        assert_eq!(patch.diff.hunks[0].lines, ["-same", "+same"]);
        assert!(patch.no_newline_before);
        assert!(!patch.no_newline_after);
    }
}
