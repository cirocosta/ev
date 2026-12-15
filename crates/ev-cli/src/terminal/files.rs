//! Workspace paths and recorded file edits in the terminal.
use std::fmt::Write as _;
use std::path::{Component, Path};

use ev_client::{Client, WorkspaceFiles};
use ev_protocol::FileChange;

use super::{Failure, Lane, Ui, Update, editor};

mod patch;
use crate::selection::search_phrase;

const LIMIT: usize = 8;

impl Ui<'_> {
    pub(super) fn search_files(&mut self, command: &str) -> crate::Result<()> {
        let phrase = command["/files".len()..].trim().to_owned();
        let pod = self.session.pod.is_some();
        self.read_files(command, move |client, id| {
            Ok(Update::Print(matches(&phrase, client.all_files(id)?, pod)))
        })
    }

    pub(super) fn list_edits(&mut self, command: &str, all: bool) -> crate::Result<()> {
        let cwd = self.session.cwd.clone();
        self.read_files(command, move |client, id| {
            Ok(Update::Print(edits(&cwd, client.changes_summary(id)?, all)))
        })
    }

    pub(super) fn show_edit(
        &mut self,
        command: &str,
        spelling: &str,
        all: bool,
    ) -> crate::Result<()> {
        let Some(name) = patch::decode_path(spelling) else {
            return self.print("ev: use /edits --file followed by a listed path; draft kept");
        };
        let cwd = self.session.cwd.clone();
        let width = usize::from(self.columns()).saturating_sub(2);
        self.read_files(command, move |client, id| {
            match client.file_change(id, &cwd, &name) {
                Ok(Some(file)) => Ok(Update::Patch(patch::detail(&cwd, &file, all, width))),
                Ok(None) => Ok(Update::Print("No recorded edits for this path in this session.".into())),
                Err(ev_client::Error::Refused { status: 404, code, text, .. })
                    if code == "not_found" && text == "unknown API route" =>
                {
                    Ok(Update::Print("This server does not support single-file patches. Use /edits to list recorded changes.".into()))
                }
                Err(error) => Err(error.into()),
            }
        })
    }

    fn read_files(
        &mut self,
        command: &str,
        read: impl FnOnce(&Client, &str) -> crate::Result<Update> + Send + 'static,
    ) -> crate::Result<()> {
        let report = self.reporter();
        if self
            .schedule(Lane::Normal, Failure::Report, move |client, id| {
                report(read(&client, &id)?);
                Ok(None)
            })
            .is_err()
        {
            return self.print("ev: request queue is full; draft kept");
        }
        self.draft.clear();
        self.remember(command);
        Ok(())
    }
}

fn edits(cwd: &str, mut files: Vec<FileChange>, all: bool) -> String {
    files.retain(|file| file.edits > 0);
    let count = files.len();
    if count == 0 {
        return "No recorded file edits in this session.".into();
    }
    let shown = if all { count } else { count.min(LIMIT) };
    let mut text = String::from("Recorded file edits");
    for file in files.into_iter().take(shown) {
        edit_row(&mut text, cwd, &file);
    }
    if shown < count {
        let _ = write!(
            text,
            "\n{shown} of {count} files shown. Use /edits --all for the rest."
        );
    }
    text
}

fn edit_row(text: &mut String, cwd: &str, file: &FileChange) {
    let path = Path::new(&file.path)
        .strip_prefix(cwd)
        .ok()
        .filter(|path| {
            !path.as_os_str().is_empty()
                && !path.components().any(|part| part == Component::ParentDir)
        })
        .and_then(Path::to_str)
        .unwrap_or(&file.path);
    text.push('\n');
    push_escaped(text, path);
    let noun = if file.edits == 1 { "edit" } else { "edits" };
    let _ = write!(text, "  {} {noun}", file.edits);
    if file.net_available.unwrap_or(file.net.is_some()) {
        let _ = write!(text, "  +{} -{}", file.added, file.removed);
    } else {
        text.push_str("  net unavailable");
    }
    if !file.note.is_empty() {
        text.push_str("\n  ");
        push_escaped(text, &file.note);
    }
}

pub(super) struct FileMatches {
    pub(super) paths: Vec<String>,
    pub(super) count: usize,
    pub(super) partial: bool,
}

impl FileMatches {
    pub(super) fn new(phrase: &str, listing: WorkspaceFiles) -> Self {
        let contains = search_phrase(phrase);
        let mut paths = listing.files;
        paths.retain(|path| contains(path));
        let count = paths.len();
        if count > LIMIT {
            paths.select_nth_unstable(LIMIT);
            paths.truncate(LIMIT);
        }
        paths.sort_unstable();
        let paths = paths
            .iter()
            .map(|path| {
                let mut printable = String::new();
                push_escaped(&mut printable, path);
                printable
            })
            .collect();
        Self {
            paths,
            count,
            partial: listing.truncated,
        }
    }
}

fn matches(phrase: &str, listing: WorkspaceFiles, pod: bool) -> String {
    let FileMatches {
        paths,
        count,
        partial,
    } = FileMatches::new(phrase, listing);
    let mut query = editor::fit(phrase, 48);
    if query.len() < phrase.len() {
        query.push('…');
    }
    let mut text = format!("Files matching {query:?}");
    if pod {
        text.push_str(" (server copy of pod workspace)");
    }
    if partial {
        text.push_str(" · partial workspace listing");
    }
    if count == 0 {
        text.push_str("\nNo matching paths in this listing.");
    }
    for path in paths {
        text.push('\n');
        text.push_str(&path);
    }
    if count > LIMIT {
        let _ = write!(
            text,
            "\n{LIMIT} of {count} matches shown. Narrow your search."
        );
    }
    text
}

// Preserve ordinary names for copying. Escape controls, directional
// marks and the backslash itself so distinct names stay distinct.
pub(super) fn push_escaped(text: &mut String, value: &str) {
    for ch in value.chars() {
        if ch.is_control() || ch == '\\' || super::layout_control(ch) {
            text.extend(ch.escape_debug());
        } else {
            text.push(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_rows_show_net_changes_and_the_servers_notes() {
        let files = serde_json::from_value(serde_json::json!([
            {"path":"/work/café 雪.txt","edits":2,"added":3,"removed":1,"net":{},
             "note":"It also changed outside this session."},
            {"path":"/work/unchanged","edits":2,"net":{}},
            {"path":"/work-sibling/bad\n\u{1b}","edits":1,"added":99,"removed":42,
             "note":"Missing baseline.\nNext line."},
            {"path":"/work/../outside","edits":1,"net":{}},
            {"path":"/work/summary","edits":2,"net_available":true,"added":0,"removed":0},
            {"path":"/work/missing","edits":1,"net_available":false,"added":99}
        ]))
        .unwrap();
        assert_eq!(
            edits("/work", files, false),
            [
                "Recorded file edits",
                "café 雪.txt  2 edits  +3 -1",
                "  It also changed outside this session.",
                "unchanged  2 edits  +0 -0",
                r"/work-sibling/bad\n\u{1b}  1 edit  net unavailable",
                r"  Missing baseline.\nNext line.",
                "/work/../outside  1 edit  +0 -0",
                "summary  2 edits  +0 -0",
                "missing  1 edit  net unavailable",
            ]
            .join("\n")
        );
    }

    #[test]
    fn edits_limits_recorded_files_in_server_order() {
        let mut files = vec![FileChange::default()];
        assert_eq!(
            edits("/work", files.clone(), true),
            "No recorded file edits in this session."
        );
        files.extend((1..=10).rev().map(|n| FileChange {
            path: format!("/work/file {n:02}"),
            edits: 1,
            net: Some(ev_protocol::DiffFacts::default()),
            ..FileChange::default()
        }));
        let first = edits("/work", files.clone(), false);
        let all = edits("/work", files, true);
        let rows: Vec<_> = all.lines().skip(1).collect();
        assert_eq!(rows.len(), 10);
        assert_eq!(rows[0], "file 10  1 edit  +0 -0");
        assert_eq!(rows[9], "file 01  1 edit  +0 -0");
        assert_eq!(first.lines().skip(1).take(8).collect::<Vec<_>>(), rows[..8]);
        assert_eq!(
            first.lines().nth(9),
            Some("8 of 10 files shown. Use /edits --all for the rest.")
        );
        assert_eq!(first.lines().count(), 10);
    }

    #[test]
    fn the_first_eight_paths_keep_their_order_and_full_names() {
        let root = "long directory/".repeat(20);
        let mut files: Vec<_> = (1..=10)
            .rev()
            .map(|n| format!("{root}Straße  map {n:02}.rs"))
            .collect();
        files.push("Straße map.rs".into());
        let listing = WorkspaceFiles {
            files,
            truncated: true,
        };
        let text = matches("STRASSE  map", listing, false);
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("Files matching \"STRASSE  map\" · partial workspace listing")
        );
        for n in 1..=8 {
            assert_eq!(
                lines.next().unwrap(),
                format!("{root}Straße  map {n:02}.rs")
            );
        }
        assert_eq!(
            lines.next(),
            Some("8 of 10 matches shown. Narrow your search.")
        );
        assert_eq!(lines.next(), None);
    }

    #[test]
    fn empty_or_partial_pod_listings_name_the_scope_of_the_search() {
        let listing = WorkspaceFiles {
            files: vec!["other".into()],
            truncated: true,
        };
        assert_eq!(
            matches("absent", listing, true),
            "Files matching \"absent\" (server copy of pod workspace) · partial workspace listing\nNo matching paths in this listing."
        );
        assert_eq!(
            matches("absent", WorkspaceFiles::default(), false),
            "Files matching \"absent\"\nNo matching paths in this listing."
        );
    }

    #[test]
    fn paths_stay_distinct_single_lines_with_visible_controls() {
        let files = [
            "p/a\nb",
            "p/a\\nb",
            "p/\t\u{1b}[2J\u{7f}",
            "p/\u{202e}name",
            "p/界's 👩‍💻.md",
        ]
        .map(str::to_owned)
        .to_vec();
        let text = matches(
            "p/",
            WorkspaceFiles {
                files,
                truncated: false,
            },
            false,
        );
        assert_eq!(
            text.lines().skip(1).collect::<Vec<_>>(),
            [
                r"p/\t\u{1b}[2J\u{7f}",
                r"p/a\nb",
                r"p/a\\nb",
                r"p/\u{202e}name",
                "p/界's 👩‍💻.md"
            ]
        );
    }
}
