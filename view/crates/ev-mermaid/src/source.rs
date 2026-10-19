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
    for (i, raw) in source.lines().enumerate() {
        let text = raw.trim();
        if text == "---" && (front_matter || lines.is_empty()) {
            front_matter = !front_matter;
            continue;
        }
        if front_matter || text.is_empty() || text.starts_with("%%") {
            continue;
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
    fn bounds_the_source() {
        let long = "a".repeat(MAX_SOURCE_BYTES + 1);
        assert!(matches!(prepare(&long), Err(Error::Limit(_))));
        assert!(matches!(
            prepare("  \n"),
            Err(Error::Syntax { line: 1, .. })
        ));
    }
}
