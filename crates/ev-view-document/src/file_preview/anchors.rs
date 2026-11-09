//! Heading destinations in a bounded file preview, indexed by virtual row.
use std::collections::HashMap;

use crate::markdown::Block;

pub(super) fn index(blocks: &[Block]) -> HashMap<String, usize> {
    fn walk(
        blocks: &[Block],
        row: usize,
        out: &mut HashMap<String, usize>,
        next: &mut HashMap<String, usize>,
    ) {
        for block in blocks {
            match block {
                Block::Heading(_, inline) => {
                    // mirrors the documentation check's convention for ordinary headings.
                    let base: String = inline
                        .text
                        .to_lowercase()
                        .chars()
                        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                        .map(|c| if c == ' ' { '-' } else { c })
                        .collect();
                    // do not rescan every earlier suffix for repeated headings.
                    let suffix = next.entry(base.clone()).or_default();
                    let mut slug = if *suffix == 0 {
                        base.clone()
                    } else {
                        format!("{base}-{suffix}")
                    };
                    while out.contains_key(&slug) {
                        *suffix += 1;
                        slug = format!("{base}-{suffix}");
                    }
                    *suffix += 1;
                    out.insert(slug, row);
                }
                Block::Quote(inner) => walk(inner, row, out, next),
                Block::List { items, .. } => {
                    for item in items {
                        walk(item, row, out, next);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = HashMap::new();
    let mut next = HashMap::new();
    for (row, block) in blocks.iter().enumerate() {
        walk(std::slice::from_ref(block), row, &mut out, &mut next);
    }
    out
}

/// URL fragments are percent-encoded UTF-8, not form data (`+` stays literal).
pub(super) fn decode(url: &str) -> Option<String> {
    let mut input = url.strip_prefix('#')?.bytes();
    let mut decoded = Vec::new();
    while let Some(byte) = input.next() {
        decoded.push(if byte == b'%' {
            let high = char::from(input.next()?).to_digit(16)?;
            let low = char::from(input.next()?).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()?
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown;

    #[test]
    fn heading_ids_preserve_labels_and_allocate_collisions() {
        let blocks = markdown::parse_document(
            "## Snapshot and coverage\n\n## PR #2613: [MPE-1815] add profile-service recipe exclusions client\n\n## Foo\n\n## Foo\n\n## Foo-1\n\n## **Code** `label` [link](https://example.com)\n\n## Café 日本語_foo  bar!\n\n> ## Nested\n\n- ## Item\n",
        );
        let ids = index(&blocks);
        for (slug, row) in [
            ("snapshot-and-coverage", 0),
            (
                "pr-2613-mpe-1815-add-profile-service-recipe-exclusions-client",
                1,
            ),
            ("foo", 2),
            ("foo-1", 3),
            ("foo-1-1", 4),
            ("code-label-link", 5),
            ("café-日本語_foo--bar", 6),
            ("nested", 7),
            ("item", 8),
        ] {
            assert_eq!(ids.get(slug), Some(&row), "{slug}");
        }
    }

    #[test]
    fn duplicate_heavy_documents_keep_distinct_targets() {
        let blocks = markdown::parse_document(&"# x\n".repeat(4000));
        let ids = index(&blocks);
        assert_eq!(ids.len(), 4000);
        assert_eq!(ids.get("x"), Some(&0));
        assert_eq!(ids.get("x-3999"), Some(&3999));
    }

    #[test]
    fn fragments_decode_once_without_form_or_case_normalization() {
        assert_eq!(decode("#caf%C3%A9"), Some("café".into()));
        assert_eq!(decode("#%2520+Foo"), Some("%20+Foo".into()));
        assert_eq!(decode("#"), Some(String::new()));
        for invalid in ["relative.md#foo", "#%", "#%2", "#%gg", "#%FF"] {
            assert_eq!(decode(invalid), None, "{invalid}");
        }
    }
}
