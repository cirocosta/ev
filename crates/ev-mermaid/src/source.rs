//! Bounded, normalized source lines.
//!
//! The limits and line handling follow edson's `source.go` (MIT, see
//! NOTICE), except that front matter and `%%{init}%%` directives are
//! skipped rather than refused: models write them often, and they change
//! only styling.

use crate::Error;

pub const MAX_SOURCE_BYTES: usize = 50_000;
pub const MAX_NODES: usize = 500;
pub const MAX_EDGES: usize = 1_000;
pub const MAX_EVENTS: usize = 2_000;
pub const MAX_NESTING: usize = 32;

/// A trimmed, nonempty source line and its one-based number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub num: usize,
}

pub fn prepare(source: &str) -> Result<Vec<Line>, Error> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(Error::limit(format!(
            "the diagram is longer than {MAX_SOURCE_BYTES} bytes"
        )));
    }
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut lines = Vec::new();
    let mut front_matter = false;
    let mut raw_lines = source.lines().enumerate();
    let mut closes = true;
    while let Some((i, raw)) = raw_lines.next() {
        let text = raw.trim();
        if text == "---" && (front_matter || lines.is_empty()) {
            front_matter = !front_matter;
            continue;
        }
        if front_matter || text.is_empty() || text.starts_with("%%") {
            continue;
        }
        // a description in braces may hold anything, on several lines.
        // event modeling reads its own.
        let keeps = |header: &Line| header.text.starts_with("eventmodeling");
        if !lines.first().is_some_and(keeps)
            && let Some(description) = text.strip_prefix("accDescr")
            && description.trim_start().starts_with('{')
        {
            if description.contains('}') {
                continue;
            }
            let mut after = raw_lines.clone();
            closes = closes && after.any(|(_, raw)| raw.contains('}'));
            if closes {
                raw_lines = after;
                continue;
            }
        }
        lines.push(Line {
            text: text.to_string(),
            num: i + 1,
        });
    }
    if lines.is_empty() {
        return Err(Error::syntax(1, "expected a diagram header"));
    }
    Ok(lines)
}

/// A `true` or `false` setting named `key` in the front matter or an
/// `%%{init}%%` directive of `source`, wherever it nests: the few
/// settings that change a layout are read; the rest only style.
pub fn setting(source: &str, key: &str) -> Option<bool> {
    let mut front_matter = false;
    let mut found = None;
    for (i, raw) in source.lines().enumerate() {
        let text = raw.trim();
        if text == "---" && (front_matter || i == 0) {
            front_matter = !front_matter;
            continue;
        }
        let directive = text.starts_with("%%{") && text.contains("init");
        if !front_matter && !directive {
            continue;
        }
        let mut rest = text;
        while let Some(at) = rest.find(key) {
            let after = rest[at + key.len()..].trim_start_matches(['"', '\'']);
            let after = after.trim_start();
            if let Some(value) = after.strip_prefix(':') {
                let value = value.trim_start();
                if value.starts_with("true") {
                    found = Some(true);
                } else if value.starts_with("false") {
                    found = Some(false);
                }
            }
            rest = &rest[at + key.len()..];
        }
    }
    found
}

/// `s` trimmed, without one pair of surrounding double quotes.
pub fn unquote(s: &str) -> &str {
    let s = s.trim();
    s.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(s)
}

/// A statement without the `:::class` suffixes of its nodes, which only
/// style them.
pub fn without_classes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(":::") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 3..];
        let end = after
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_front_matter_comments_and_directives() {
        let lines =
            prepare("---\ntitle: x\n---\n%%{init: {}}%%\n\nflowchart LR\n  %% note\n  A --> B\n")
                .expect("prepares");
        let texts: Vec<_> = lines.iter().map(|l| (l.num, l.text.as_str())).collect();
        assert_eq!(texts, [(6, "flowchart LR"), (8, "A --> B")]);
    }

    #[test]
    fn skips_a_description_over_lines() {
        for block in [
            "accDescr {\n  Two --> lines\n  of text\n}",
            "accDescr{ Two\n lines }",
            "accDescr: { one line",
            "accDescr { one line }",
        ] {
            let lines = prepare(&format!("erDiagram\n  {block}\n  A ||--o{{ B : has\n")).unwrap();
            let last = lines.last().unwrap();
            assert_eq!(last.text, "A ||--o{ B : has", "{block}");
            assert!(lines.len() <= 3, "{lines:?}");
            assert!(lines.iter().all(|l| !l.text.contains("Two")), "{lines:?}");
        }
        // one that never closes hides nothing.
        let lines = prepare("erDiagram\n accDescr {\n A ||--o{ B : has\n").unwrap();
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn reads_layout_settings() {
        let front =
            "---\nconfig:\n  class:\n    hierarchicalNamespaces: false\n---\nclassDiagram\n";
        assert_eq!(setting(front, "hierarchicalNamespaces"), Some(false));
        let init = "%%{init: {\"class\": {\"hideEmptyMembersBox\": true}}}%%\nclassDiagram\n";
        assert_eq!(setting(init, "hideEmptyMembersBox"), Some(true));
        assert_eq!(
            setting(
                "classDiagram\n  A : hideEmptyMembersBox: true\n",
                "hideEmptyMembersBox"
            ),
            None
        );
    }

    #[test]
    fn bounds_the_source() {
        let long = "a".repeat(MAX_SOURCE_BYTES + 1);
        assert!(matches!(prepare(&long), Err(Error::Limit(_))));
        assert!(matches!(
            prepare("  \n"),
            Err(Error::Syntax { line: 1, .. })
        ));
    }
}
