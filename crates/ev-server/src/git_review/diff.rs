use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Component, Path};

use ev_protocol::git_review::{
    ChangeGroup, File, FileStatus, ModeChange, Patch, PatchUnavailable, Trees, WorktreeFile,
};
use ev_protocol::{DiffFacts, Hunk};

use crate::files::OpenError;

use super::{Git, ServerError, invalid_output, require_commit};

const PATCH_LINES: usize = 8_192;
pub(super) const PATCH_BYTES: usize = 384 * 1024;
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
        read_patch(path, |flags| self.diff(trees, flags, Some(path)))?
            .ok_or_else(|| ServerError::not_found("the file did not change in this comparison"))
    }
}

/// The exact change for `path`, or `None` when this comparison does not
/// list it. A worktree caller answers that on the row; a pinned
/// comparison keeps its 404.
fn read_patch(
    path: &str,
    diff: impl Fn(&[&str]) -> Result<Vec<u8>, ServerError>,
) -> Result<Option<Patch>, ServerError> {
    // Literal pathspecs still include descendants when a file becomes a
    // directory. Pick the exact raw entry and keep only its status.
    let raw = diff(&["--raw", "-z"])?;
    let mut fields = nul_fields(&raw);
    let mut status = None;
    while let Some(header) = fields.next() {
        if fields.next().ok_or_else(invalid_output)? == path.as_bytes() {
            status = std::str::from_utf8(header)
                .ok()
                .and_then(|header| header.rsplit(' ').next());
            if status == Some("U") {
                return Ok(Some(refused(path, PatchUnavailable::Conflicted)));
            }
        }
    }
    let exact = match status {
        Some("A") => "--diff-filter=A",
        Some("D") => "--diff-filter=D",
        Some("M") => "--diff-filter=M",
        Some("T") => "--diff-filter=T",
        _ => return Ok(None),
    };
    let diff = diff(&[
        "--patch",
        exact,
        "--unified=3",
        "--inter-hunk-context=0",
        "--output-indicator-new=+",
        "--output-indicator-old=-",
        "--output-indicator-context= ",
    ])?;
    match std::str::from_utf8(&diff) {
        Ok(text) => parse(text, path).map(Some),
        Err(_) => Ok(Some(Patch {
            diff: DiffFacts {
                path: path.to_owned(),
                ..DiffFacts::default()
            },
            unreadable_text: true,
            ..Patch::default()
        })),
    }
}

impl Git<'_> {
    // Worktree diff converts on-disk bytes for comparison. Do not run any
    // clean/process drivers configured for the checkout's attributes.
    fn worktree_config(&self) -> Result<Vec<String>, ServerError> {
        let config = self.read(&["config", "--null", "--name-only", "--list"])?;
        let mut drivers = BTreeSet::new();
        for key in config.split_terminator('\0') {
            if let Some((name, _)) = key
                .strip_prefix("filter.")
                .and_then(|key| key.rsplit_once('.'))
            {
                drivers.insert(name);
            }
        }
        Ok(drivers
            .into_iter()
            .flat_map(|name| {
                ["clean=", "process=", "required=false"]
                    .into_iter()
                    .flat_map(move |setting| ["-c".to_owned(), format!("filter.{name}.{setting}")])
            })
            .collect())
    }

    fn tracked_diff(
        &self,
        config: &[String],
        group: ChangeGroup,
        flags: &[&str],
        path: Option<&str>,
    ) -> Result<Vec<u8>, ServerError> {
        self.bytes(&tracked_args(config, group, flags, path))
    }

    fn untracked(&self, path: Option<&str>) -> Result<Vec<u8>, ServerError> {
        self.bytes(&untracked_args(path))
    }

    fn conflicts(&self, config: &[String], path: Option<&str>) -> Result<Vec<u8>, ServerError> {
        self.bytes(&conflict_args(config, path))
    }

    pub(super) fn worktree_summary(
        &self,
    ) -> Result<ev_protocol::git_review::WorktreeSummary, ServerError> {
        let config = self.worktree_config()?;
        let tracked = |group, flags: &[&'static str]| tracked_args(&config, group, flags, None);
        let [staged_bytes, unstaged, untracked] = self.together(&[
            // Read staged statuses and unresolved paths in one Git process.
            tracked(
                ChangeGroup::Staged,
                &["--diff-filter=ADMTU", "--name-status", "-z"],
            ),
            tracked(ChangeGroup::Unstaged, &["--name-only", "-z"]),
            untracked_args(None),
        ])?;
        let mut fields = nul_fields(&staged_bytes);
        let mut conflicts = BTreeSet::new();
        let mut staged = 0;
        while let Some(status) = fields.next() {
            let path = fields.next().ok_or_else(invalid_output)?;
            match status {
                b"U" => {
                    conflicts.insert(path);
                }
                b"A" | b"D" | b"M" | b"T" => staged += 1,
                _ => return Err(invalid_output()),
            }
        }
        let count_rows = |bytes: &[u8]| {
            nul_fields(bytes)
                .filter(|path| !conflicts.contains(path))
                .count()
        };
        Ok(ev_protocol::git_review::WorktreeSummary {
            unstaged: count_rows(&unstaged) + count_rows(&untracked),
            staged,
            conflicted: conflicts.len(),
        })
    }

    pub(super) fn worktree(&self) -> Result<Vec<WorktreeFile>, ServerError> {
        let config = self.worktree_config()?;
        let tracked = |group| tracked_args(&config, group, &["--raw", "--numstat", "-z"], None);
        let [conflict_bytes, unstaged, staged, untracked] = self.together(&[
            conflict_args(&config, None),
            tracked(ChangeGroup::Unstaged),
            tracked(ChangeGroup::Staged),
            untracked_args(None),
        ])?;
        let conflicts: BTreeSet<_> = nul_fields(&conflict_bytes).collect();
        let mut changes = Vec::new();
        for (group, bytes) in [
            (ChangeGroup::Unstaged, unstaged),
            (ChangeGroup::Staged, staged),
        ] {
            changes.extend(
                parse_files_excluding(&bytes, &conflicts)?
                    .into_iter()
                    .map(|file| WorktreeFile { group, file }),
            );
        }
        let row = |path: &[u8], group, status| WorktreeFile {
            group,
            file: File {
                path: String::from_utf8_lossy(path).into_owned(),
                status,
                added: 0,
                removed: 0,
                binary: false,
                unreadable_path: std::str::from_utf8(path).is_err(),
                mode: None,
            },
        };
        changes.extend(
            nul_fields(&untracked)
                .filter(|path| !conflicts.contains(path))
                .map(|path| row(path, ChangeGroup::Untracked, FileStatus::Added)),
        );
        changes.extend(
            conflicts
                .into_iter()
                .map(|path| row(path, ChangeGroup::Conflicted, FileStatus::Conflicted)),
        );
        Ok(changes)
    }

    pub(super) fn worktree_patch(
        &self,
        group: ChangeGroup,
        path: &str,
    ) -> Result<Patch, ServerError> {
        if path.is_empty()
            || path.split('/').any(|part| {
                part.is_empty()
                    || part == "."
                    || part == ".."
                    || part.eq_ignore_ascii_case(".git")
                    || part.contains('\0')
            })
        {
            return Err(ServerError::invalid("choose a file in the worktree"));
        }
        let config = self.worktree_config()?;
        let conflicted = || {
            self.conflicts(&config, Some(path))
                .map(|bytes| nul_fields(&bytes).any(|entry| entry == path.as_bytes()))
        };
        // the comparison no longer lists this change: the row is stale, not
        // the review request.
        let unlisted = || {
            Ok(refused(
                path,
                if conflicted()? {
                    PatchUnavailable::Conflicted
                } else {
                    PatchUnavailable::Gone
                },
            ))
        };
        match group {
            ChangeGroup::Conflicted => unlisted(),
            ChangeGroup::Untracked => {
                if nul_fields(&self.untracked(Some(path))?).any(|entry| entry == path.as_bytes()) {
                    self.untracked_patch(path)
                } else {
                    unlisted()
                }
            }
            _ => {
                let tracked = read_patch(path, |flags| {
                    let flags = if flags == ["--raw", "-z"] {
                        &["--diff-filter=ADMTU", "--raw", "-z"]
                    } else {
                        flags
                    };
                    self.tracked_diff(&config, group, flags, Some(path))
                })?;
                let Some(changed) = tracked else {
                    return Ok(refused(path, PatchUnavailable::Gone));
                };
                // A conflict may have appeared after the initial check while
                // Git was preparing the patch. Never present the synthetic M
                // as a normal edit when the index now shows an unresolved path.
                if changed.unavailable.is_none() && conflicted()? {
                    return Ok(refused(path, PatchUnavailable::Conflicted));
                }
                Ok(changed)
            }
        }
    }

    /// The patch that adds a file Git does not track.
    fn untracked_patch(&self, path: &str) -> Result<Patch, ServerError> {
        let file = match crate::files::open_entry(self.root, path, false) {
            Ok(file) => file,
            Err(OpenError::Refused(errno)) => match refusal(errno) {
                Some(reason) => return Ok(refused(path, reason)),
                None => return Err(ServerError::path(errno)),
            },
            Err(OpenError::Root(error)) => return Err(error.into()),
            // Git listed this exact entry, but the file opener may still
            // reject its spelling (for example, a literal backslash).
            Err(OpenError::Path(_)) => return Ok(refused(path, PatchUnavailable::Unsupported)),
        };
        if !file.metadata()?.is_file() {
            return Ok(refused(path, PatchUnavailable::Unsupported));
        }
        let mut bytes = Vec::new();
        file.take(PATCH_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > PATCH_BYTES {
            return Ok(refused(path, PatchUnavailable::Oversized));
        }
        let Some(text) = std::str::from_utf8(&bytes)
            .ok()
            .filter(|text| !text.contains('\0'))
        else {
            return Ok(Patch {
                diff: DiffFacts {
                    path: path.to_owned(),
                    ..DiffFacts::default()
                },
                unreadable_text: true,
                ..Patch::default()
            });
        };
        if text.is_empty() {
            return parse("", path);
        }
        parse(&added(text), path)
    }
}

fn tracked_args<'a>(
    config: &'a [String],
    group: ChangeGroup,
    flags: &[&'a str],
    path: Option<&'a str>,
) -> Vec<&'a str> {
    let mut args: Vec<_> = config.iter().map(String::as_str).collect();
    args.extend([
        "--literal-pathspecs",
        "diff",
        "--no-relative",
        "--no-renames",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=dirty",
        "--submodule=short",
        "--diff-algorithm=myers",
    ]);
    if !flags.iter().any(|flag| flag.starts_with("--diff-filter=")) {
        args.push("--diff-filter=ADMT");
    }
    if group == ChangeGroup::Staged {
        args.push("--cached");
    }
    args.extend_from_slice(flags);
    args.push("--");
    args.extend(path);
    args
}

fn untracked_args(path: Option<&str>) -> Vec<&str> {
    let mut args = vec![
        "--literal-pathspecs",
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
    ];
    args.extend(path);
    args
}

// Cached U names come from the index, once per path. Unstaged Git
// output can include an ordinary-looking M for the very same conflict.
fn conflict_args<'a>(config: &'a [String], path: Option<&'a str>) -> Vec<&'a str> {
    let flags = ["--diff-filter=U", "--name-only", "-z"];
    tracked_args(config, ChangeGroup::Staged, &flags, path)
}

/// The hunk that adds every line of `text`.
fn added(text: &str) -> String {
    let mut diff = format!("@@ -0,0 +1,{} @@\n", text.lines().count());
    for line in text.split_terminator('\n') {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }
    if !text.ends_with('\n') {
        diff.push_str("\\ No newline at end of file\n");
    }
    diff
}

/// One file the host will not preview, without failing the request.
fn refused(path: &str, reason: PatchUnavailable) -> Patch {
    Patch {
        diff: DiffFacts {
            path: path.to_owned(),
            ..DiffFacts::default()
        },
        unavailable: Some(reason),
        ..Patch::default()
    }
}

/// The entry-local errno the fd-anchored nofollow walk produced. Only
/// evidence-backed entry-local conditions become a row outcome; other
/// failures (I/O, resource limits) stay failures of the whole request.
fn refusal(errno: rustix::io::Errno) -> Option<PatchUnavailable> {
    use rustix::io::Errno;
    match errno {
        Errno::LOOP | Errno::ACCESS | Errno::PERM | Errno::ISDIR => {
            Some(PatchUnavailable::Unsupported)
        }
        Errno::NOENT | Errno::NOTDIR => Some(PatchUnavailable::Gone),
        _ => None,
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
    parse_files_excluding(raw, &BTreeSet::new())
}

fn parse_files_excluding(raw: &[u8], excluded: &BTreeSet<&[u8]>) -> Result<Vec<File>, ServerError> {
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
        if excluded.contains(path) {
            continue;
        }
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
        unavailable: None,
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
