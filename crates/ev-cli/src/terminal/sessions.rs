//! Session listings for /resume and terminal output from ev sessions.
use std::{cmp::Reverse, ops::Range};

use ev_client::SessionInfo;
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use super::{Ui, Update, editor, feed, requests::Lane};
use crate::selection::single_line;

const RECENT: usize = 8;

impl Ui<'_> {
    pub(super) fn list_sessions(&self, all: bool, phrase: Option<String>) {
        let report = self.reporter();
        self.action(Lane::Normal, move |client, current| {
            let sessions = client.list()?;
            let listing = Listing::new(&sessions, &current, all, phrase.as_deref());
            report(Update::Sessions(listing));
            Ok(None)
        });
    }
}

pub(super) struct Listing {
    total: usize,
    all: bool,
    searched: bool,
    rows: Vec<Row>,
}

struct Row {
    id: String,
    here: bool,
    details: String,
    focus: Option<(usize, Range<usize>)>,
}

impl Listing {
    fn new(sessions: &[SessionInfo], current: &str, all: bool, phrase: Option<&str>) -> Self {
        let matches = phrase.map(crate::selection::search_phrase);
        let folded_query = if all {
            None
        } else {
            phrase.map(|phrase| unicase::UniCase::new(phrase.trim()).to_folded_case())
        };
        let mut selected = sessions
            .iter()
            .filter_map(|session| {
                if let Some(matches) = &matches {
                    let title = single_line(session.display_title());
                    if matches(&title) {
                        return Some((session, Some(title)));
                    }
                    let directory = single_line(&session.cwd);
                    return matches(&directory).then_some((session, Some(directory)));
                }
                (all || session.parent.is_none() && session.status != "closed")
                    .then_some((session, None))
            })
            .collect::<Vec<_>>();
        selected.sort_unstable_by_key(|(s, _)| (Reverse(s.updated), &s.id));
        let total = if matches.is_some() {
            selected.len()
        } else {
            sessions.len()
        };
        if !all {
            selected.truncate(RECENT);
        }
        let rows = selected
            .into_iter()
            .map(|(session, matched)| {
                let id = if all {
                    &session.id
                } else {
                    prefix(session, sessions)
                };
                let title = matched.unwrap_or_else(|| {
                    let title = single_line(session.display_title());
                    if title.trim().is_empty() {
                        single_line(&session.cwd)
                    } else {
                        title
                    }
                });
                let status = single_line(&session.status);
                let focus = folded_query.as_deref().and_then(|query| {
                    match_range(&title, query).map(|range| (status.len() + 2, range))
                });
                Row {
                    id: single_line(id),
                    here: session.id == current,
                    details: format!("{status}  {title}"),
                    focus,
                }
            })
            .collect();
        Self {
            total,
            all,
            searched: matches.is_some(),
            rows,
        }
    }

    pub(super) fn render(&self, columns: u16) -> String {
        let columns = usize::from(columns);
        if self.total == 0 {
            return if self.searched {
                "No matching sessions."
            } else {
                "No sessions on this server."
            }
            .into();
        }
        let mut lines = Vec::new();
        if !self.all {
            lines.push(if self.searched {
                format!(
                    "{} matching session{}",
                    self.total,
                    if self.total == 1 { "" } else { "s" }
                )
            } else if self.rows.is_empty() {
                "No open top-level sessions.".into()
            } else {
                "Recent sessions · /resume ID".into()
            });
        }
        for row in &self.rows {
            let marker = if row.here { " (here)" } else { "" };
            if self.all {
                lines.push(format!("{}{marker}  {}", row.id, row.details));
                continue;
            }
            // Reserve the whole ID even if it must wrap. A compact marker still
            // distinguishes the current row when only the ID fits on one line.
            let available = columns.saturating_sub(2 + row.id.width());
            let mut line = if available < marker.len() {
                format!("* {}", row.id)
            } else {
                format!("{}{marker}", row.id)
            };
            let budget = columns.saturating_sub(4 + line.width());
            if budget > 0 {
                line.push_str("  ");
                let visible = editor::fit(&row.details, budget);
                if visible.len() == row.details.len() {
                    line.push_str(&visible);
                } else if let Some((offset, range)) = &row.focus {
                    let (status, field) = row.details.split_at(*offset);
                    let mut space = budget;
                    if status.width() + field[range.clone()].width() <= budget {
                        line.push_str(status);
                        space -= status.width();
                    }
                    line.push_str(&match_excerpt(field, range.clone(), space));
                } else {
                    line.push_str(&editor::fit(&row.details, budget - 1));
                    line.push('…');
                }
            }
            lines.push(line);
        }
        if self.searched && self.rows.len() < self.total {
            lines.push(format!(
                "{} of {} matches · add --all before --search",
                self.rows.len(),
                self.total
            ));
        } else if !self.all && self.rows.len() < self.total {
            let noun = if self.total == 1 {
                "session"
            } else {
                "sessions"
            };
            lines.push(format!(
                "{} of {} {noun} · /resume --all",
                self.rows.len(),
                self.total
            ));
        }
        lines.join("\n")
    }
}

// keep full IDs for copying across machines. /resume can resolve
// shorter prefixes against a single server.
pub(crate) struct SessionRows {
    width: usize,
    color: bool,
    query: String,
}

impl SessionRows {
    pub(crate) fn for_stdout(stdout: &std::io::StdoutLock<'_>, search: &str) -> Self {
        let (columns, color) = super::stdout_style(stdout);
        Self::new(columns, color, search)
    }

    fn new(columns: usize, color: bool, search: &str) -> Self {
        Self {
            width: columns.saturating_sub(1),
            color,
            query: unicase::UniCase::new(search.trim()).to_folded_case(),
        }
    }

    pub(crate) fn render(&self, session: &SessionInfo, machine: &str) -> String {
        let safe = |value: &str| super::display_text(&single_line(value));
        let updated = crate::time::session(&session.updated);
        let status = safe(&session.status);
        let title = safe(session.display_title());
        let directory = safe(&session.cwd);
        let query = (!self.query.is_empty()).then_some(self.query.as_str());
        let title_hit = query.and_then(|q| match_range(&title, q));
        let path_first = title.trim().is_empty() || (query.is_some() && title_hit.is_none());
        let (primary, secondary, hit) = if path_first {
            let matched = query.and_then(|q| match_range(&directory, q));
            (&directory, &title, matched)
        } else {
            (&title, &directory, title_hit)
        };
        let style = match status.as_str() {
            "approval" | "question" => "1;33",
            "running" | "provisioning" => "36",
            _ => "2",
        };
        // move the time to the details if it would crowd out the match.
        let wide = self.width >= 44
            && hit.as_ref().is_none_or(|range| {
                primary[range.clone()].width() + updated.width() + status.width().max(8) + 4
                    <= self.width
            });
        let heading = if wide {
            format!("{updated}  {status:<8}")
        } else {
            status
        };
        let space = self.width.saturating_sub(heading.width() + 2);
        let mut lines = Vec::new();
        let first = if space < 6 {
            lines.push(feed::paint(&heading, style, self.color));
            Self::excerpt(primary, hit, self.width, path_first)
        } else {
            let preview = Self::excerpt(primary, hit, space, path_first);
            format!(
                "{}  {}",
                feed::paint(&heading, style, self.color),
                feed::paint(&preview, "1", self.color)
            )
        };
        lines.push(first);
        let id = safe(&session.id);
        let machine = self.machine(safe(machine));
        let access = safe(&session.permissions);
        let mut info = String::new();
        let gap = if self.width >= 54 { "  " } else { " " };
        for field in [
            id.as_str(),
            if wide { "" } else { &updated },
            &machine,
            &access,
        ] {
            if field.is_empty() {
                continue;
            }
            if !info.is_empty() {
                if info.width() + gap.len() + field.width() > self.width {
                    lines.push(std::mem::take(&mut info));
                } else {
                    info.push_str(gap);
                }
            }
            info.push_str(field);
        }
        let space = self.width.saturating_sub(info.width() + 2);
        if !secondary.is_empty() && secondary != primary {
            // identical titles are common across checkouts. give the
            // directory its own line if no useful suffix fits beside the ID.
            let budget = if space < 8 {
                lines.push(std::mem::take(&mut info));
                self.width.saturating_sub(2)
            } else {
                space
            };
            let preview = Self::excerpt(secondary, None, budget, !path_first);
            info.push_str("  ");
            info.push_str(&feed::paint(&preview, "2", self.color));
        }
        lines.push(info);
        if let Some(parent) = &session.parent {
            let machine = safe(&parent.machine);
            let label = if machine.is_empty() {
                "parent".into()
            } else {
                self.machine(format!("parent on {machine}"))
            };
            let id = safe(&parent.session);
            let sep = if label.width() + 2 + id.width() <= self.width {
                "  "
            } else {
                "\n"
            };
            lines.push(feed::paint(&format!("{label}{sep}{id}"), "2", self.color));
        }
        lines.join("\n")
    }

    fn machine(&self, name: String) -> String {
        if name.width() <= self.width {
            return name;
        }
        let head = editor::fit(&name, self.width / 2);
        let tail = editor::fit_status_tail(&name, self.width, head.width() + 1);
        format!("{head}…{tail}")
    }

    fn excerpt(field: &str, hit: Option<Range<usize>>, space: usize, path: bool) -> String {
        if space == 0 {
            return String::new();
        }
        if path && field.width() > space {
            let tail = editor::fit_status_tail(field, space, 1);
            let needed = hit.as_ref().map_or(0, |range| field.len() - range.start);
            if tail.len() >= needed {
                let tail = tail
                    .find('/')
                    .map(|i| &tail[i..])
                    .filter(|s| s.len() >= needed && s.width() * 2 >= tail.width())
                    .unwrap_or(tail);
                return format!("…{tail}");
            }
            // many projects can match the same parent. keep the leaf visible too.
            if let Some(hit) = &hit
                && let Some((_, leaf)) = field[hit.end..].rsplit_once('/')
                && !leaf.is_empty()
                && field[hit.clone()].width() + leaf.width() + 3 <= space
            {
                let before = &field[..hit.end];
                let shown = editor::fit_status_tail(before, space, leaf.width() + 3);
                if shown.len() >= hit.len() {
                    let leading = if shown.len() < before.len() {
                        "…"
                    } else {
                        ""
                    };
                    return format!("{leading}{shown}…/{leaf}");
                }
            }
        }
        if let Some(hit) = hit {
            return match_excerpt(field, hit, space);
        }
        feed::clipped_row(field, space).map_or_else(
            || field.to_owned(),
            |short| {
                let words = short
                    .rsplit_once(' ')
                    .map(|(s, _)| s)
                    .filter(|s| s.width() * 4 >= short.width() * 3)
                    .unwrap_or(short);
                format!("{words}…")
            },
        )
    }
}

// map folded bytes back to whole graphemes, including case-fold expansions.
fn match_range(text: &str, query: &str) -> Option<Range<usize>> {
    let folded = unicase::UniCase::new(text).to_folded_case();
    let start = folded.find(query)?;
    let end = start + query.len();
    if text.is_ascii() {
        return Some(start..end);
    }
    let mut offset = 0;
    let mut first = None;
    for (at, grapheme) in text.grapheme_indices(true) {
        let next = offset + unicase::UniCase::new(grapheme).to_folded_case().len();
        if first.is_none() && next > start {
            first = Some(at);
        }
        if next >= end {
            return Some(first?..at + grapheme.len());
        }
        offset = next;
    }
    None
}

fn match_excerpt(text: &str, matched: Range<usize>, budget: usize) -> String {
    if budget == 0 {
        return String::new();
    }
    let hit = &text[matched.clone()];
    let width = hit.width();
    if width > budget {
        return format!("{}…", editor::fit(hit, budget - 1));
    }
    // share context between both sides so different suffixes stay visible.
    let spare = budget - width;
    let edges = usize::from(matched.start > 0) + usize::from(matched.end < text.len());
    let context = spare.saturating_sub(edges);
    let after = editor::fit(&text[matched.end..], context.div_ceil(2));
    let before = editor::fit_status_tail(&text[..matched.start], context, after.width());
    let start = matched.start - before.len();
    let leading = start > 0 && spare > 0;
    let available = budget - usize::from(leading);
    let mut excerpt = if leading { "…".into() } else { String::new() };
    if available == 0 {
        return excerpt;
    }
    let rest = &text[start..];
    let shown = editor::fit(rest, available);
    if shown.len() < rest.len() && (available > width || shown.len() < hit.len()) {
        excerpt.push_str(&editor::fit(rest, available - 1));
        excerpt.push('…');
    } else {
        excerpt.push_str(&shown);
    }
    excerpt
}

// every row can match during /resume ID, including those outside the recent list.
fn prefix<'a>(session: &'a SessionInfo, sessions: &[SessionInfo]) -> &'a str {
    let id = &session.id;
    if !ev_protocol::peer::valid_session(id) {
        return id;
    }
    let mut length = 8;
    for other in sessions
        .iter()
        .filter(|other| !std::ptr::eq(*other, session))
    {
        let common = id
            .bytes()
            .zip(other.id.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        length = length.max(common + 1);
    }
    &id[..length.min(id.len())]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn terminal_listing(columns: usize, search: &str, session: &SessionInfo) -> String {
        super::SessionRows::new(columns, false, search).render(session, "local")
    }

    #[test]
    fn session_rows_keep_full_ids_and_distinguish_titles_from_directory_matches() {
        let id = "abcde012300000000000000000000001";
        let mut session = row(id, 1, &format!("Plan {}", "more ".repeat(60)));
        session.cwd = format!("/work/{}Straße/{}", "one/".repeat(40), "two/".repeat(20));
        session.permissions = "full-access".into();
        for columns in [32, 40, 52, 80, 120] {
            let shown = terminal_listing(columns, "", &session);
            assert!(
                shown.contains(id)
                    && shown.contains("Plan")
                    && shown.contains("local")
                    && shown.contains("full-access"),
                "{shown}"
            );
            assert!(
                shown
                    .lines()
                    .all(|line| line.width() < columns || line == id),
                "{shown}"
            );
            if columns >= 80 {
                assert_eq!(shown.lines().count(), 2, "{shown}");
            }
            let filtered = terminal_listing(columns, "STRASSE", &session);
            assert!(
                filtered.lines().next().unwrap().contains("Straße"),
                "{filtered}"
            );
        }
        session.title.clear();
        session.cwd = "/work/projects/samples/terminal".into();
        assert!(
            terminal_listing(32, "", &session)
                .lines()
                .next()
                .unwrap()
                .ends_with("terminal")
        );
    }

    #[test]
    fn narrow_terminal_rows_distinguish_equal_titles_and_preserve_the_id() {
        let id = "abcde012300000000000000000000001";
        let mut session = row(id, 1, "Run the tests");
        session.permissions = "full-access".into();
        for columns in [32, 52] {
            for project in ["guide", "pricing"] {
                session.cwd = format!("/work/{}projects/{project}", "sub/".repeat(20));
                let shown = terminal_listing(columns, "", &session);
                assert!(
                    shown.contains(id)
                        && shown.contains("Run the tests")
                        && shown.contains(project),
                    "{shown}"
                );
                assert!(
                    shown
                        .lines()
                        .all(|line| line.width() < columns || line == id),
                    "{shown}"
                );
            }
        }
    }

    #[test]
    fn long_machines_and_pod_contexts_do_not_wrap_into_the_next_row() {
        let session = row("abcde012300000000000000000000001", 1, "Run the tests");
        let machine = format!("builder/{}east", "us-".repeat(40));
        let shown = SessionRows::new(40, false, "").render(&session, &machine);
        assert!(shown.lines().all(|line| line.width() < 40), "{shown}");
        assert!(
            shown.contains("builder/") && shown.contains('…') && shown.contains("east"),
            "{shown}"
        );
    }

    #[test]
    fn directory_search_keeps_the_distinct_project_after_a_shared_match() {
        let mut session = row("abcde012300000000000000000000001", 1, "");
        for name in ["sample", "pricing"] {
            session.cwd = format!(
                "/work/shared-directory/{}projects/{name}",
                "nested/".repeat(30)
            );
            let shown = terminal_listing(35, "shared-directory", &session);
            let first = shown.lines().next().unwrap();
            assert!(
                first.contains("shared-directory") && first.ends_with(name),
                "{shown}"
            );
            assert!(first.width() < 35, "{shown}");
        }
    }

    #[test]
    fn session_rows_keep_parent_context_and_sanitize_before_fitting() {
        let id = "abcde012300000000000000000000001";
        let parent = "abcde012300000000000000000000002";
        let mut session = row(
            id,
            1,
            &format!("{}\u{202e}界e\u{301}abc\na\tb\x1b", "news ".repeat(30)),
        );
        session.parent = Some(ev_protocol::Parent {
            session: parent.into(),
            machine: "builder".into(),
            call: "call".into(),
        });
        for width in [32, 52, 80, 120] {
            let shown = super::SessionRows::new(width, false, "界E\u{301}")
                .render(&session, "remote/cluster");
            assert!(
                shown.contains(id)
                    && shown.contains(parent)
                    && shown.contains("builder")
                    && shown.contains("remote/cluster"),
                "{shown}"
            );
            assert!(
                shown.contains("界e\u{301}") && !shown.contains(['\x1b', '\t', '\u{202e}']),
                "{shown}"
            );
        }
    }

    fn listing(sessions: &[SessionInfo], current: &str, all: bool, columns: u16) -> String {
        Listing::new(sessions, current, all, None).render(columns)
    }

    fn row(id: &str, second: u8, title: &str) -> SessionInfo {
        serde_json::from_value(json!({
            "id": id, "title": title, "cwd": "/work/ev", "status": "idle",
            "updated": format!("2026-11-14T09:15:{second:02}Z")
        }))
        .unwrap()
    }

    #[test]
    fn recent_ids_resolve_against_hidden_sessions_and_the_overflow() {
        let here = "abcde012300000000000000000000001";
        let mut rows = vec![row(here, 40, "triage")];
        for i in 1..=9 {
            rows.push(row(&format!("{i:08x}{i:024x}"), i, "notes"));
        }
        let mut closed = row("abcde012310000000000000000000002", 45, "closed work");
        closed.status = "closed".into();
        let mut child = row("abcde012302000000000000000000003", 44, "child work");
        child.parent = Some(ev_protocol::Parent::default());
        rows.extend([
            closed,
            child,
            row("abcde012300400000000000000000004", 0, "old work"),
        ]);
        let brief = listing(&rows, here, false, 80);
        let visible: Vec<_> = brief.lines().collect();
        assert_eq!(visible.len(), RECENT + 2);
        assert_eq!(visible[1], "abcde0123000 (here)  idle  triage");
        assert!(visible[2].starts_with("00000009  idle"));
        assert_eq!(
            visible.last().copied(),
            Some("8 of 13 sessions · /resume --all")
        );
        for line in &visible[1..=RECENT] {
            let id = line.split_whitespace().next().unwrap();
            assert!(
                crate::selection::select(rows.clone(), id, None, "local")
                    .unwrap()
                    .is_some()
            );
        }
        let full = listing(&rows, here, true, 40);
        assert_eq!(full.lines().count(), rows.len());
        assert!(
            full.lines()
                .next()
                .unwrap()
                .ends_with("closed  closed work")
        );
        for row in &rows {
            assert!(full.lines().any(|line| line.starts_with(&row.id)));
        }
    }

    #[test]
    fn narrow_listings_preserve_ids_graphemes_and_each_row_as_one_line() {
        let rows = [
            row("0f000000000000000000000000000001", 1, "👩‍🔧👩‍🔧👩‍🔧👩‍🔧"),
            row("old-session", 1, "  "),
            row("legacy", 0, "one\u{001b}[2J\rnext"),
        ];
        let tiny = listing(&rows, &rows[0].id, false, 11);
        assert_eq!(tiny.lines().nth(1), Some("* 0f000000"));
        let short = listing(&rows, "", false, 24);
        let first = short.lines().nth(1).unwrap();
        assert_eq!(first, "0f000000  idle  👩‍🔧👩‍🔧…");
        let normal = listing(&rows, "", false, 80);
        assert!(normal.contains("old-session  idle  /work/ev"));
        assert!(normal.contains("legacy  idle  one [2J next"));
        assert_eq!(normal.lines().count(), 4);
        assert_eq!(
            listing(&rows, &rows[0].id, false, 17).lines().nth(1),
            Some("0f000000 (here)")
        );
    }

    #[test]
    fn tied_sessions_keep_the_same_order_and_current_marker_after_a_resize() {
        let first = "cccccccc000000000000000000000001";
        let second = "cccccccc000000000000000000000002";
        let mut rows = [row(second, 2, "second"), row(first, 2, "first")];
        let response = Listing::new(&rows, second, false, None);
        let narrow = response.render(40);
        let wide = response.render(80);
        assert!(
            narrow
                .lines()
                .nth(2)
                .unwrap()
                .starts_with(&format!("* {second}"))
        );
        assert!(
            wide.lines()
                .nth(2)
                .unwrap()
                .contains("(here)  idle  second")
        );
        rows.reverse();
        assert_eq!(Listing::new(&rows, second, false, None).render(80), wide);
    }

    #[test]
    fn search_counts_matches_before_truncation_and_disambiguates_against_every_session() {
        let here = "abcde001aaaa00000000000000000000";
        let mut rows = vec![row(here, 40, "Straße  review")];
        for n in 1..=8 {
            rows.push(row(&format!("{n:032x}"), n, "Straße  review"));
        }
        rows[1].status = "closed".into();
        rows[2].parent = Some(ev_protocol::Parent::default());
        rows[2].title = "different name".into();
        rows[2].cwd = "/repos/Straße  review".into();
        rows.push(row("abcde001bbbb00000000000000000000", 45, "unrelated"));
        let query = Some("STRASSE  review");
        let brief = Listing::new(&rows, here, false, query).render(80);
        assert!(brief.contains("abcde001a (here)  idle  Straße  review"));
        assert!(brief.contains("idle  /repos/Straße  review"));
        assert!(brief.ends_with("8 of 9 matches · add --all before --search"));
        assert_eq!(brief.lines().count(), RECENT + 2);
        let full = Listing::new(&rows, here, true, query).render(80);
        assert_eq!(full.lines().count(), 9);
        assert!(
            full.lines()
                .last()
                .unwrap()
                .ends_with("closed  Straße  review")
        );
        assert_eq!(
            Listing::new(&rows, here, false, Some("strasse review")).render(80),
            "No matching sessions."
        );
    }

    #[test]
    fn compact_search_shows_title_and_directory_matches() {
        let id = "12345678000000000000000000000000";
        let title = row(
            id,
            1,
            "Read crates/ev-cli/src/terminal/file_picker.rs carefully",
        );
        let all = Listing::new(std::slice::from_ref(&title), id, true, Some("file_picker"));
        assert_eq!(
            all.render(52),
            format!("{id} (here)  idle  Read crates/ev-cli/src/terminal/file_picker.rs carefully")
        );
        let result = Listing::new(&[title], id, false, Some("file_picker")).render(52);
        let line = result.lines().nth(1).unwrap();
        assert!(line.starts_with("12345678 (here)  idle  "), "{line}");
        assert!(line.contains("file_picker"), "{line}");
        assert!(line.contains('…'), "{line}");

        let mut directory = row(id, 1, "unrelated");
        directory.cwd = "/a/very/long/directory/component/sample/project".into();
        let result = Listing::new(&[directory], "", false, Some("sample")).render(40);
        let line = result.lines().nth(1).unwrap();
        assert!(line.starts_with("12345678  idle  "), "{line}");
        assert!(line.contains("sample"), "{line}");
        assert!(line.contains('…'), "{line}");
    }

    #[test]
    fn a_narrow_current_session_spends_status_cells_on_the_match() {
        let id = "12345678000000000000000000000000";
        let rows = [row(id, 1, "Inspect a long path/to/sample/project")];
        let list = Listing::new(&rows, id, false, Some("sample"));
        assert_eq!(
            list.render(27).lines().nth(1),
            Some("12345678 (here)  …sample…")
        );
        for columns in 25..=54 {
            let text = list.render(columns);
            let row = text.lines().nth(1).unwrap();
            assert!(row.starts_with("12345678 (here)  "), "{row}");
            assert!(row.contains("sample"), "{columns}: {row}");
            assert!(row.width() + 2 <= usize::from(columns), "{columns}: {row}");
            assert_eq!(row.contains("idle  "), columns >= 31, "{columns}: {row}");
        }
    }

    #[test]
    fn nearby_suffixes_distinguish_matches_with_a_common_prefix() {
        for suffix in ["one", "two"] {
            let text = format!("read the same long path/to/needle-{suffix}");
            let range = match_range(&text, "needle").unwrap();
            let excerpt = match_excerpt(&text, range, 16);
            assert!(excerpt.ends_with(&format!("needle-{suffix}")), "{excerpt}");
        }
        for text in ["needle followed by text", "前👩‍🔧 and then needle"] {
            let range = match_range(text, "needle").unwrap();
            for cells in 6..30 {
                let excerpt = match_excerpt(text, range.clone(), cells);
                assert!(excerpt.contains("needle"), "{cells}: {excerpt}");
                assert!(excerpt.width() <= cells, "{cells}: {excerpt}");
            }
        }
    }

    #[test]
    fn oversized_graphemes_do_not_hide_the_following_match() {
        let text = format!("long prefix a{}needle", "\u{301}".repeat(10_000));
        let hit = match_range(&text, "needle").unwrap();
        assert_eq!(match_excerpt(&text, hit, 9), "…needle");
        let zero_width = "x\u{200b}end";
        assert_eq!(match_excerpt(zero_width, 1..4, 1), "…");
    }

    #[test]
    fn compact_search_handles_fold_expansions_graphemes_and_tiny_widths() {
        let id = "12345678000000000000000000000000";
        let title = row(id, 1, "a long prefix with 👩‍🔧 Straße and suffix");
        let result = Listing::new(&[title], "", false, Some("STRASSE"));
        let line = result.render(32).lines().nth(1).unwrap().to_owned();
        assert!(line.contains("Straße"), "{line}");
        assert!(line.starts_with("12345678  idle  "), "{line}");
        assert!(line.width() <= 30, "{line}");
        for columns in 1..32 {
            let rendered = result.render(columns);
            let line = rendered.lines().nth(1).unwrap();
            assert!(line.contains("12345678"), "{columns}: {line}");
            assert!(!line.contains('\u{fffd}'), "{columns}: {line}");
        }
        let text = "前👩‍🔧Straße界後";
        let range = match_range(text, "strasse界").unwrap();
        assert_eq!(&text[range.clone()], "Straße界");
        assert_eq!(match_excerpt(text, range.clone(), 8), "Straße界");
        let cjk = match_range(text, "界").unwrap();
        assert_eq!(match_excerpt(text, cjk, 1), "…");
        let partial_expansion = match_range(text, "ss").unwrap();
        assert_eq!(&text[partial_expansion], "ß");
    }

    #[test]
    fn empty_and_all_closed_catalogues_explain_what_can_be_listed() {
        assert_eq!(listing(&[], "", false, 40), "No sessions on this server.");
        let mut closed = row("old-session", 0, "archived");
        closed.status = "closed".into();
        assert_eq!(
            listing(&[closed], "", false, 40),
            "No open top-level sessions.\n0 of 1 session · /resume --all"
        );
    }
}
