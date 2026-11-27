//! Workspace paths printed by /files.
use std::fmt::Write as _;

use ev_client::WorkspaceFiles;

use super::{Failure, Lane, Ui, Update, editor};
use crate::selection::search_phrase;

const LIMIT: usize = 8;

impl Ui<'_> {
    pub(super) fn search_files(&mut self, command: &str) -> crate::Result<()> {
        let phrase = command["/files".len()..].trim().to_owned();
        let pod = self.session.pod.is_some();
        let report = self.reporter();
        if self
            .schedule(Lane::Normal, Failure::Report, move |client, id| {
                let listing = client.all_files(&id)?;
                report(Update::Print(matches(&phrase, listing, pod)));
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

fn matches(phrase: &str, listing: WorkspaceFiles, pod: bool) -> String {
    let contains = search_phrase(phrase);
    let mut paths = listing.files;
    paths.retain(|path| contains(path));
    let count = paths.len();
    if count > LIMIT {
        paths.select_nth_unstable(LIMIT);
        paths.truncate(LIMIT);
    }
    paths.sort_unstable();

    let mut query = editor::fit(phrase, 48);
    if query.len() < phrase.len() {
        query.push('…');
    }
    let mut text = format!("Files matching {query:?}");
    if pod {
        text.push_str(" (server copy of pod workspace)");
    }
    if listing.truncated {
        text.push_str(" · partial workspace listing");
    }
    if count == 0 {
        text.push_str("\nNo matching paths in this listing.");
    }
    for path in paths {
        text.push('\n');
        // preserve ordinary names for copying. Escape controls, directional
        // marks and the backslash itself so distinct names stay distinct.
        for ch in path.chars() {
            if ch.is_control()
                || matches!(ch, '\\' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                text.extend(ch.escape_debug());
            } else {
                text.push(ch);
            }
        }
    }
    if count > LIMIT {
        let _ = write!(
            text,
            "\n{LIMIT} of {count} matches shown. Narrow your search."
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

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
