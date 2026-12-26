//! Bounded, normalized source lines.
//!
//! The limits and line handling follow edson's `source.go` (MIT, see
//! NOTICE), except that front matter and `%%{init}%%` directives are
//! skipped rather than refused: models write them often, and they change
//! only styling.

use std::borrow::Cow;

use crate::Error;

pub const MAX_SOURCE_BYTES: usize = 50_000;
pub const MAX_NODES: usize = 500;
pub const MAX_EDGES: usize = 1_000;
pub const MAX_EVENTS: usize = 2_000;
pub const MAX_NESTING: usize = 32;

/// A trimmed source line and its one-based number. Only a flowchart has
/// lines that are blank, a comment, or a description in braces: a quoted
/// label may go on over them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub num: usize,
}

impl Line {
    /// Whether the line says nothing, unless a label goes on over it.
    pub fn is_blank(&self) -> bool {
        is_blank(&self.text)
    }
}

fn is_blank(text: &str) -> bool {
    text.is_empty() || text.starts_with("%%")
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
    let mut keep_blank = false;
    let mut keep_descriptions = false;
    let mut raw_lines = source.lines().enumerate();
    let mut closes = true;
    while let Some((i, raw)) = raw_lines.next() {
        let text = raw.trim();
        if text == "---" && (front_matter || lines.is_empty()) {
            front_matter = !front_matter;
            continue;
        }
        if front_matter {
            continue;
        }
        if is_blank(text) && !keep_blank {
            continue;
        }
        if !keep_descriptions
            && skips_description(text, &mut raw_lines, |(_, raw)| raw, &mut closes)
        {
            continue;
        }
        if lines.is_empty() {
            // event modeling reads its own descriptions, and only a flowchart's
            // parser knows whether a quoted label is open.
            keep_blank = matches!(
                text.split_whitespace().next(),
                Some("flowchart" | "graph" | "swimlane" | "swimlane-beta")
            );
            keep_descriptions = keep_blank || text.starts_with("eventmodeling");
        }
        lines.push(Line {
            text: text.to_owned(),
            num: i + 1,
        });
    }
    if lines.is_empty() {
        return Err(Error::syntax(1, "expected a diagram header"));
    }
    Ok(lines)
}

/// A standalone one-line accessibility directive. Call only where the
/// parser knows it is reading a statement, not literal content.
pub(crate) fn is_accessibility_line(text: &str) -> bool {
    ["accTitle", "accDescr"].into_iter().any(|word| {
        text.strip_prefix(word)
            .map(str::trim_start)
            // a node with this name can still use `:::class`.
            .is_some_and(|rest| rest.starts_with(':') && !rest.starts_with(":::"))
    })
}

/// Whether `text` opens a description in braces, which may hold anything on
/// several lines. `after` then goes on past the line that closes it. One
/// that never closes hides nothing, and clears `closes` so that the next
/// one does not look again.
pub(crate) fn skips_description<'a, I: Iterator + Clone>(
    text: &str,
    after: &mut I,
    text_of: impl Fn(I::Item) -> &'a str,
    closes: &mut bool,
) -> bool {
    let Some(description) = text.strip_prefix("accDescr") else {
        return false;
    };
    if !description.trim_start().starts_with('{') {
        return false;
    }
    if description.contains('}') {
        return true;
    }
    let mut rest = after.clone();
    *closes = *closes && rest.any(|line| text_of(line).contains('}'));
    if *closes {
        *after = rest;
    }
    *closes
}

/// A `true` or `false` setting named `key` in the front matter or an
/// `%%{init}%%` directive of `source`, wherever it nests: the few
/// settings that change a layout are read; the rest only style.
/// Returns `None` for an empty key.
pub fn setting(source: &str, key: &str) -> Option<bool> {
    if key.is_empty() {
        return None;
    }
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut front_matter = false;
    let mut found = None;
    for (i, raw) in source.lines().enumerate() {
        let text = raw.trim();
        if text == "---" && (front_matter || i == 0) {
            front_matter = !front_matter;
            continue;
        }
        let directive = text.starts_with("%%{") && text.contains("init");
        if text.starts_with('#') || (!front_matter && !directive) {
            continue;
        }
        for (at, matched) in text.match_indices(key) {
            if text[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
            {
                continue;
            }
            let after = text[at + matched.len()..].trim_start_matches(['"', '\'']);
            let after = after.trim_start();
            if let Some(value) = after.strip_prefix(':') {
                let token = value
                    .trim_start()
                    .split(|c: char| c.is_whitespace() || matches!(c, ',' | '}' | ']'))
                    .next();
                match token {
                    Some("true") => found = Some(true),
                    Some("false") => found = Some(false),
                    _ => {}
                }
            }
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
    strip_classes(text).into_owned()
}

pub(crate) fn strip_classes(text: &str) -> Cow<'_, str> {
    let mut out = None;
    let mut rest = text;
    while let Some(at) = rest.find(":::") {
        out.get_or_insert_with(|| String::with_capacity(text.len()))
            .push_str(&rest[..at]);
        let after = &rest[at + 3..];
        let end = after
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.map_or(Cow::Borrowed(text), |mut out| {
        out.push_str(rest);
        Cow::Owned(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrows_statements_without_class_suffixes() {
        let plain = "Café --> Tea";
        assert!(matches!(strip_classes(plain), Cow::Borrowed(s) if s == plain));
        let styled = "Café:::déjà-vu --> Tea:::style_2";
        assert!(matches!(strip_classes(styled), Cow::Owned(s) if s == plain));
        assert_eq!(without_classes(styled), plain);
    }

    #[test]
    fn skips_front_matter_comments_and_directives() {
        let read = |diagram: &str| {
            let source = format!("---\ntitle: x\n---\n%%{{init: {{}}}}%%\n\n{diagram}");
            let lines = prepare(&source).expect("prepares");
            let texts: Vec<_> = lines.into_iter().map(|l| (l.num, l.text)).collect();
            texts
        };
        let expected = |lines: &[(usize, &str)]| -> Vec<_> {
            lines.iter().map(|(n, t)| (*n, (*t).to_owned())).collect()
        };
        assert_eq!(
            read("erDiagram\n  %% note\n\n  A ||--o{ B : has\n"),
            expected(&[(6, "erDiagram"), (9, "A ||--o{ B : has")])
        );
        // a flowchart's parser skips them where no label is open.
        assert_eq!(
            read("flowchart LR\n  %% note\n\n  A --> B\n"),
            expected(&[(6, "flowchart LR"), (7, "%% note"), (8, ""), (9, "A --> B")])
        );
    }

    #[test]
    fn normalizes_bom_and_crlf_without_changing_line_numbers() {
        let lines = prepare("\u{feff}erDiagram\r\n  %% note\r\n  A ||--o{ B : has\r\n").unwrap();
        let lines: Vec<_> = lines
            .iter()
            .map(|line| (line.num, line.text.as_str()))
            .collect();
        assert_eq!(lines, [(1, "erDiagram"), (3, "A ||--o{ B : has")]);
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
    fn ignores_longer_layout_setting_keys() {
        let front = "---\npréhideEmptyMembersBox: true\ncustom-hideEmptyMembersBox: true\n---\nclassDiagram\n";
        assert_eq!(setting(front, "hideEmptyMembersBox"), None);
        let init =
            "%%{init: {\"hideEmptyMembersBox\": false, \"custom_hideEmptyMembersBox\": true}}%%";
        assert_eq!(setting(init, "hideEmptyMembersBox"), Some(false));
    }

    #[test]
    fn ignores_full_line_comments_in_front_matter_settings() {
        let front = "---\nconfig:\n  class:\n    hideEmptyMembersBox: true\n    # hideEmptyMembersBox: false\n---\nclassDiagram\n";
        assert_eq!(setting(front, "hideEmptyMembersBox"), Some(true));
    }

    #[test]
    fn ignores_values_that_only_start_with_a_boolean() {
        let front = "---\nhideEmptyMembersBox: trueish\n---\nclassDiagram\n";
        assert_eq!(setting(front, "hideEmptyMembersBox"), None);
        let init = "%%{init: {hideEmptyMembersBox: true, hideEmptyMembersBox: falsehood}}%%";
        assert_eq!(setting(init, "hideEmptyMembersBox"), Some(true));
        let comment = "---\nhideEmptyMembersBox: false # comment\n---\nclassDiagram\n";
        assert_eq!(setting(comment, "hideEmptyMembersBox"), Some(false));
    }

    #[test]
    fn reads_layout_settings_after_a_bom() {
        let front = "\u{feff}---\r\nhierarchicalNamespaces: false\r\n---\r\nclassDiagram\r\n";
        assert_eq!(setting(front, "hierarchicalNamespaces"), Some(false));
        let init = "\u{feff}%%{init: {\"hideEmptyMembersBox\": true}}%%\nclassDiagram\n";
        assert_eq!(setting(init, "hideEmptyMembersBox"), Some(true));
    }

    #[test]
    fn reads_the_last_boolean_when_settings_repeat() {
        let init = "%%{init: {'é': false, 'é': true, 'é': other}}%%";
        assert_eq!(setting(init, "é"), Some(true));
    }

    #[test]
    fn ignores_an_empty_setting_key() {
        assert_eq!(setting("---\n: true\n---\nclassDiagram\n", ""), None);
    }

    #[test]
    fn bounds_the_source() {
        let prefix = "erDiagram\n%%";
        let comment = "é".repeat((MAX_SOURCE_BYTES - prefix.len()) / 'é'.len_utf8());
        let mut source = format!("{prefix}{comment}");
        assert_eq!(source.len(), MAX_SOURCE_BYTES);
        assert!(prepare(&source).is_ok());

        source.push('\n');
        assert!(matches!(prepare(&source), Err(Error::Limit(_))));
        assert!(matches!(
            prepare("  \n"),
            Err(Error::Syntax { line: 1, .. })
        ));
    }
}
