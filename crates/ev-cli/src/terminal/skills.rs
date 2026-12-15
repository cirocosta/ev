//! Hints come from the recorded catalog, without reading skill files.
use super::{display_text, feed};
use ev_protocol::Skill;
use ev_tools::skills::mention_name;
use std::fmt::Write as _;

fn single_line(text: &str) -> String {
    let prefix = feed::grapheme_prefix(text, 2048);
    let mut line = display_text(&crate::selection::single_line(prefix));
    if prefix.len() < text.len() {
        line.push('…');
    }
    line
}

pub(super) fn field(text: &str, width: usize) -> String {
    let line = single_line(text);
    if let Some(short) = feed::clipped_row(&line, width) {
        return format!("{short}…");
    }
    line
}

fn description(skill: &Skill, width: usize) -> String {
    let line = single_line(&skill.description);
    let Some(clipped) = feed::clipped_row(&line, width) else {
        return line;
    };
    if !line[clipped.len()..].starts_with(' ')
        && let Some((words, part)) = clipped.rsplit_once(' ')
        && !words.is_empty()
        && part.len() <= 6
    {
        return format!("{}…", words.trim_end());
    }
    format!("{}…", clipped.trim_end())
}

// bound the scan even when the draft ends in a long paste.
fn prefix(draft: &str) -> Option<&str> {
    let start = draft.ceil_char_boundary(draft.len().saturating_sub(256));
    let (before, name) = draft[start..].rsplit_once('$')?;
    if (start == 0 && before.is_empty() || before.ends_with(char::is_whitespace))
        && mention_name(name) == name
    {
        Some(name)
    } else {
        None
    }
}

pub(super) fn hint<'a>(
    catalog: &'a [Skill],
    draft: &str,
    columns: usize,
) -> (String, Option<&'a str>) {
    let Some(prefix) = prefix(draft) else {
        return Default::default();
    };
    let budget = columns.saturating_sub(3);
    let mut matches = catalog.iter().filter(|s| {
        !s.name.is_empty() && s.name.starts_with(prefix) && mention_name(&s.name) == s.name
    });
    let mut exact = matches.clone().filter(|s| s.name == prefix);
    let skill = if let Some(skill) = exact.next() {
        if exact.next().is_some() {
            return (format!("ambiguous: ${prefix}  ·  /skills {prefix}"), None);
        }
        skill
    } else if matches.clone().nth(1).is_some() {
        let mut names = String::from("/skills");
        let mut last = "";
        for item in matches {
            if item.name == last {
                continue;
            }
            if names.len() + item.name.len() + 3 > budget {
                break;
            }
            names.push_str("  $");
            names.push_str(&item.name);
            last = &item.name;
        }
        return (names, None);
    } else if let Some(skill) = matches.next() {
        skill
    } else {
        return Default::default();
    };
    let suffix = &skill.name[prefix.len()..];
    let complete = !suffix.is_empty() && "Right: $".len() + skill.name.len() <= budget.min(240);
    let marker = if complete { "Right: " } else { "" };
    let mut line = format!("{marker}${}", skill.name);
    let space = budget.saturating_sub(line.len() + 5);
    if space >= 5 && !skill.description.is_empty() {
        line.push_str("  ·  ");
        line.push_str(&description(skill, space));
    }
    (line, complete.then_some(suffix))
}

pub(super) fn report(catalog: &[Skill], query: &str, columns: usize) -> String {
    const LIMIT: usize = 8;
    if catalog.is_empty() {
        return "No skills recorded for this session.".into();
    }
    let query = query.strip_prefix('$').unwrap_or(query);
    let matches = crate::selection::search_phrase(query);
    let mut results = catalog
        .iter()
        .filter(|s| s.name == query)
        .chain(catalog.iter().filter(|skill| {
            skill.name != query
                && (matches(&skill.name) || matches(&skill.description) || matches(&skill.path))
        }))
        .peekable();
    if results.peek().is_none() {
        return "No matching skills. Use /skills to list them.".into();
    }
    let mut text = String::from("Session skills  ·  type $name");
    let width = columns.saturating_sub(3);
    for skill in results.by_ref().take(LIMIT) {
        // filtering by location must never disambiguate a bare mention.
        let duplicate = catalog
            .iter()
            .any(|s| s.name == skill.name && s.path != skill.path);
        let by_path = duplicate || skill.name.is_empty() || mention_name(&skill.name) != skill.name;
        let name = field(&skill.name, 128);
        let label = if by_path {
            format!("{name}  ·  use path")
        } else {
            format!("${name}")
        };
        let _ = write!(text, "\n{label}");
        if !skill.description.is_empty() {
            let space = width.saturating_sub(label.len() + 2);
            if query == skill.name {
                let _ = write!(text, "\n  {}", single_line(&skill.description));
            } else if !by_path && space >= 20 {
                let _ = write!(text, "  {}", description(skill, space));
            } else {
                let _ = write!(
                    text,
                    "\n  {}",
                    description(skill, width.saturating_sub(2).max(1))
                );
            }
        }
        if by_path || query == skill.name {
            let path = super::display_text_with(&skill.path, |c| matches!(c, '\n' | '\t'));
            let _ = write!(text, "\n  {path}");
        }
    }
    let more = results.count();
    if more != 0 {
        let _ = write!(text, "\n… {more} more  ·  /skills TEXT to filter");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str, dir: &str) -> Skill {
        Skill {
            name: name.into(),
            path: format!("/{dir}/SKILL.md"),
            description: "Format a local note".into(),
        }
    }

    #[test]
    fn filtering_does_not_make_an_ambiguous_name_selectable() {
        let catalog = [
            skill("note", "inside"),
            skill("note", "outside"),
            skill("noteworthy", "w"),
            skill("local:note", "odd"),
        ];
        let all = report(&catalog, "", 72);
        for path in ["/inside/", "/outside/", "/odd/"] {
            assert!(all.contains(path), "{all}");
        }
        assert!(!all.contains("$note ") && !all.contains("$local:note"));
        let one = report(&catalog, "INSIDE", 40);
        assert!(
            one.contains("use path") && !one.contains("outside"),
            "{one}"
        );
        assert!(hint(&catalog, "$note", 80).0.contains("ambiguous"));
        assert_eq!(hint(&catalog, "$no", 80).0, "/skills  $note  $noteworthy");
        assert_eq!(hint(&catalog, "Use $notew", 80).1, Some("orthy"));
    }

    #[test]
    fn list_limits_entries_and_searches_beyond_the_preview() {
        let mut catalog = (0..10)
            .map(|i| skill(&format!("note-{i}"), "a"))
            .collect::<Vec<_>>();
        catalog[9].description = format!("{}other needle", "word ".repeat(500));
        let list = report(&catalog, "", 46);
        assert!(
            list.contains("2 more") && !list.contains("note-8"),
            "{list}"
        );
        let found = report(&catalog, "Other needle", 46);
        assert!(found.contains("$note-9") && found.len() < 110, "{found}");
        assert!(report(&catalog, "$note-4", 46).contains("/a/SKILL.md"));
        catalog[0].description = "note-9".into();
        assert!(report(&catalog, "$note-9", 46).contains("$note-9\n"));
        assert!(report(&catalog, "missing", 40).contains("No matching"));
        assert!(report(&[], "", 52).contains("No skills"));
    }
}
