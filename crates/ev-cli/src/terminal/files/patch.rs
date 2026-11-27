//! A bounded preview of the session owner's net change to one file.
use std::fmt::Write as _;

use ev_protocol::FileChange;

use super::super::{display_text_with, feed, layout_control};

/// Read the same escapes that the listing and the path picker write.
pub(super) fn decode_path(spelling: &str) -> Option<String> {
    let mut chars = spelling.chars();
    let mut path = String::new();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            path.push(ch);
            continue;
        }
        path.push(match chars.next()? {
            '\\' => '\\',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '0' => '\0',
            'u' => {
                let (digits, rest) = chars.as_str().strip_prefix('{')?.split_once('}')?;
                if digits.len() > 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return None;
                }
                chars = rest.chars();
                char::from_u32(u32::from_str_radix(digits, 16).ok()?)?
            }
            _ => return None,
        });
    }
    (!path.is_empty()).then_some(path)
}

pub(super) fn detail(cwd: &str, file: &FileChange, all: bool, width: usize) -> String {
    let mut text = String::from("Recorded net patch");
    super::edit_row(&mut text, cwd, file);
    let Some(net) = &file.net else {
        return text;
    };
    let hunks = || net.hunks.iter().filter(|h| !h.lines.is_empty());
    let source_rows: usize = hunks().map(|h| h.lines.len()).sum();
    if (!net.path.is_empty() && std::path::Path::new(&net.path) != std::path::Path::new(&file.path))
        || hunks()
            .flat_map(|h| &h.lines)
            .any(|line| !line.starts_with([' ', '-', '+']))
    {
        text.push_str("\nThe server returned malformed patch lines.");
        return text;
    }
    if source_rows == 0 {
        text.push_str(if file.added == 0 && file.removed == 0 && net.more == 0 {
            "\nNo net line changes."
        } else {
            "\nNo retained patch lines."
        });
    }
    let budget = if all { 1024 } else { 24 };
    let mut shown = 0;
    let mut wide = false;
    let mut shortened = 0;
    for hunk in hunks() {
        if shown >= budget {
            break;
        }
        let mut header = format!(
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
        );
        let section = feed::grapheme_prefix(&hunk.section, 4096);
        if !section.is_empty() {
            header.push(' ');
            header.push_str(section);
        }
        for (i, row) in std::iter::once(&header)
            .chain(&hunk.lines)
            .take(budget - shown)
            .enumerate()
        {
            let prefix = feed::grapheme_prefix(row, 4096);
            let cut = prefix.len() < row.len() || i == 0 && section.len() < hunk.section.len();
            shortened += usize::from(cut);
            let mut safe = display_text_with(prefix, |ch| ch == '\n' || layout_control(ch))
                .replace('\t', "    ");
            if cut {
                safe.push('…');
            }
            text.push('\n');
            if !all && let Some(prefix) = feed::clipped_row(&safe, width) {
                text.push_str(prefix);
                if width > 0 {
                    text.push('…');
                }
                wide = true;
            } else {
                text.push_str(&safe);
            }
            shown += 1;
        }
    }
    let rows = source_rows + hunks().count();
    if shown < rows {
        let _ = write!(text, "\n{} more preview rows.", rows - shown);
    }
    if !all && (wide || shown < rows) {
        text.push_str("\nUse /edits --all --file PATH for expanded rows that wrap.");
    }
    if shortened > 0 {
        let _ = write!(
            text,
            "\nRows shortened at the 4 KiB display limit: {shortened}."
        );
    }
    if net.more > 0 {
        let _ = write!(text, "\n{} more lines omitted by the server.", net.more);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn copied_paths_round_trip_without_shell_parsing() {
        for path in [
            "  --file ",
            "--all",
            "dir/it's \"café\" &+%.txt",
            "dir/back\\n",
            "dir/line\nbreak\t\r\u{1b}\u{202e}",
        ] {
            let mut spelling = String::new();
            super::super::push_escaped(&mut spelling, path);
            assert_eq!(decode_path(&spelling).as_deref(), Some(path));
        }
        for bad in ["", "oops\\", r"\q", r"\u{}", r"\u{110000}", r"\u{d800}"] {
            assert_eq!(decode_path(bad), None);
        }
    }

    #[test]
    fn compact_and_all_rows_keep_local_and_server_omissions_distinct() {
        let lines = vec!["+long source \\n\tend\u{1b}\u{202e}"; 26];
        let file: FileChange = serde_json::from_value(json!({
            "path":"/work/test","edits":2,"added":28,"removed":1,
            "note":"Changed externally.\ninspect", "net":{"more":3,"hunks":[{
                "old_start":3,"old_lines":1,"new_start":2,"new_lines":28,
                "section":"f(\nname)","lines":lines
            }]}
        }))
        .unwrap();
        let compact = detail("/work", &file, false, 10);
        assert_eq!(
            compact
                .lines()
                .filter(|line| line.starts_with("+long"))
                .count(),
            23
        );
        assert!(compact.contains("+long sou…"));
        assert!(compact.contains("3 more preview rows."));
        assert!(compact.contains("3 more lines omitted by the server."));
        let all = detail("/work", &file, true, 10);
        assert!(all.contains("@@ -3,1 +2,28 @@ f(\\u{a}name)"));
        assert!(all.contains("Changed externally.\\ninspect"));
        assert_eq!(
            all.lines()
                .filter(|line| *line == r"+long source \n    end\u{1b}\u{202e}")
                .count(),
            26
        );
        assert!(!all.contains("more preview rows"));
        assert!(all.contains("3 more lines omitted by the server."));
    }

    #[test]
    fn larger_owner_previews_use_reader_bounds_and_report_what_was_omitted() {
        let mut lines = vec![String::from("+short"); 1030];
        lines[0] = format!("+{}👩🏽‍💻", "a".repeat(4091));
        let file: FileChange = serde_json::from_value(json!({
            "path":"test","edits":1,"added":1030,
            "net":{"more":13,"hunks":[{"section":"b".repeat(190),"lines":lines}]}
        }))
        .unwrap();
        let expanded = detail("", &file, true, 12);
        assert!(expanded.contains(&"b".repeat(190)));
        assert!(expanded.contains(&format!("+{}…", "a".repeat(4091))));
        assert!(expanded.contains("7 more preview rows."));
        assert!(expanded.contains("4 KiB display limit: 1"));
        assert!(expanded.contains("13 more lines omitted by the server."));
        let one: FileChange = serde_json::from_value(json!({
            "path":"t","edits":1,"added":1,
            "net":{"hunks":[{"lines":["+a-long-but-retained-line"]}]}
        }))
        .unwrap();
        let compact = detail("", &one, false, 8);
        assert!(compact.contains("Use /edits --all --file PATH"));
        assert!(!compact.contains("more preview rows."));
        assert!(detail("", &one, true, 8).contains("+a-long-but-retained-line"));
    }

    #[test]
    fn an_unavailable_or_damaged_patch_never_claims_a_revert() {
        for (fields, expected) in [
            (
                json!({"note":"Its first version was not kept."}),
                "net unavailable",
            ),
            (json!({"net":{"hunks":[]}}), "No net line changes."),
            (json!({"added":1,"net":{}}), "No retained patch lines."),
            (
                json!({"added":1,"net":{"hunks":[{"lines":["forged row"]}]}}),
                "malformed patch",
            ),
        ] {
            let mut value = json!({"edits":1,"path":"/work/f"});
            value
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let file = serde_json::from_value(value).unwrap();
            let text = detail("/work", &file, false, 80);
            assert!(text.contains(expected), "{text}");
            if !expected.starts_with("No net") {
                assert!(!text.contains("No net"), "{text}");
            }
        }
    }
}
