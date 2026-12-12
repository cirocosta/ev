//! Hints come from the recorded catalog, without reading skill files.
use super::{display_text, feed};
use ev_protocol::Skill;
use ev_tools::skills::mention_name;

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
            return (format!("ambiguous: ${prefix}"), None);
        }
        skill
    } else if matches.clone().nth(1).is_some() {
        let mut names = String::new();
        for item in matches {
            if names.len() + item.name.len() + 3 > budget {
                break;
            }
            if !names.is_empty() {
                names.push_str("  ");
            }
            names.push('$');
            names.push_str(&item.name);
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
