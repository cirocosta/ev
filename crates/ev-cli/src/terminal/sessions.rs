//! Session listings appended by /resume.
use std::cmp::Reverse;

use ev_client::SessionInfo;
use unicode_width::UnicodeWidthStr as _;

use super::{Ui, Update, editor, requests::Lane};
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
}

impl Listing {
    fn new(sessions: &[SessionInfo], current: &str, all: bool, phrase: Option<&str>) -> Self {
        let matches = phrase.map(crate::selection::search_phrase);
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
                Row {
                    id: single_line(id),
                    here: session.id == current,
                    details: format!("{}  {title}", single_line(&session.status)),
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
