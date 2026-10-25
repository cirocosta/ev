//! Bounded program presentation, independent of evaluation and exact originals.

use serde_json::Value;

const SOURCE_BYTES: usize = 64 * 1024;
const PREVIEW_CHARS: usize = 240;
const FOLD_BYTES: usize = 160;

#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub source: String,
    pub value: String,
    pub inline: String,
    pub source_preview: String,
    pub folded: bool,
    pub structural: bool,
}

impl Program {
    pub(super) fn new(source: &str, value: &str) -> Self {
        let parsed = (value.len() <= SOURCE_BYTES)
            .then(|| serde_json::from_str::<Value>(value).ok())
            .flatten();
        let readable = match &parsed {
            Some(Value::String(text)) => text.clone(),
            Some(value) => serde_json::to_string_pretty(value).unwrap_or_default(),
            None => value.to_string(),
        };
        let inline = compact(&readable, PREVIEW_CHARS);
        let preview = structural(source);
        Self {
            source: source.to_string(),
            value: readable,
            inline,
            source_preview: preview.as_ref().map_or_else(String::new, |p| p.0.clone()),
            folded: preview.as_ref().is_some_and(|p| p.1),
            structural: preview.is_some(),
        }
    }
}

/// One safe display line; originals remain available for explicit inspection.
fn compact(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    let mut count = 0;
    for ch in text.chars() {
        if ch.is_whitespace() || super::invisible(ch) {
            space = !out.is_empty();
            continue;
        }
        if count >= limit {
            out.push_str(" …");
            break;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Lexical folding only: evaluator recovery and language validity are not inferred.
fn structural(source: &str) -> Option<(String, bool)> {
    if source.len() > SOURCE_BYTES {
        return None;
    }
    let bytes = source.as_bytes();
    let mut stack = Vec::new();
    let mut folds = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b';' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' => {
                let start = i;
                i += 1;
                loop {
                    match bytes.get(i)? {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                if i - start > FOLD_BYTES {
                    folds.push((start, i, "\"…\"".to_string()));
                }
            }
            open @ (b'(' | b'[' | b'{') => {
                if stack.len() >= 128 {
                    return None;
                }
                stack.push((i, open));
                i += 1;
            }
            close @ (b')' | b']' | b'}') => {
                let (start, open) = stack.pop()?;
                if !matches!((open, close), (b'(', b')') | (b'[', b']') | (b'{', b'}')) {
                    return None;
                }
                i += 1;
                if stack.len() >= 2 && i - start > FOLD_BYTES {
                    let head = source[start + 1..i - 1]
                        .split(|c: char| c.is_whitespace() || "()[]{}\";".contains(c))
                        .next()
                        .unwrap_or_default();
                    let head = compact(head, 32);
                    folds.push((
                        start,
                        i,
                        format!("{}{} …{}", open as char, head, close as char),
                    ));
                }
            }
            _ => i += 1,
        }
    }
    if !stack.is_empty() {
        return None;
    }
    folds.sort_by_key(|(start, end, _)| (*start, std::cmp::Reverse(*end)));
    let mut text = String::new();
    let mut end = 0;
    let mut folded = false;
    for (start, next, replacement) in folds {
        if start < end {
            continue;
        }
        text.push_str(&source[end..start]);
        text.push_str(&replacement);
        end = next;
        folded = true;
    }
    text.push_str(&source[end..]);
    Some((text, folded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_read_as_values_without_losing_false_null_or_empty_strings() {
        for (value, shown) in [
            ("false", "false"),
            ("null", "null"),
            ("0", "0"),
            ("\"\"", ""),
            ("\"hello\\nworld\"", "hello world"),
        ] {
            let p = Program::new("(len [])", value);
            assert_eq!(p.inline, shown);
            assert_eq!(p.source, "(len [])");
        }
        assert_eq!(Program::new("1", "[1,2]").value, "[\n  1,\n  2\n]");
    }

    #[test]
    fn inline_values_are_bounded_and_cannot_inject_rows_or_bidi_controls() {
        let p = Program::new("1", &format!("{}\n\u{202e}end", "日本語".repeat(500)));
        assert!(p.inline.chars().count() <= PREVIEW_CHARS + 2);
        assert!(!p.inline.contains(['\n', '\u{202e}']));
        assert!(p.inline.ends_with('…'));
    }

    #[test]
    fn scanner_respects_strings_escapes_comments_and_unicode_boundaries() {
        let source = "(let x \"escaped \\\" ; ) \\\\ 日本語\" ; ignored ] }\n (len x))";
        assert_eq!(structural(source), Some((source.into(), false)));
        let source = format!(
            "(do (call \"write_file\" {{\"content\":\"{}\"}}) true)",
            "日本語".repeat(300)
        );
        let p = Program::new(&source, "true");
        assert!(p.folded);
        assert!(p.source_preview.contains('…'));
        assert!(p.source_preview.len() < 200);
        assert_eq!(p.source, source);
    }

    #[test]
    fn scanner_falls_back_without_judging_evaluator_recovery() {
        for source in [
            "(len []",
            "(len []))",
            "([)]",
            "\"unterminated",
            "\"escape\\",
        ] {
            assert!(!Program::new(source, "").structural, "{source}");
        }
        assert!(Program::new(&format!("{}0{}", "(".repeat(128), ")".repeat(128)), "").structural);
        assert!(!Program::new(&format!("{}0{}", "(".repeat(129), ")".repeat(129)), "").structural);
        assert!(Program::new(&" ".repeat(SOURCE_BYTES), "").structural);
        assert!(!Program::new(&" ".repeat(SOURCE_BYTES + 1), "").structural);
    }

    #[test]
    fn overlapping_folds_keep_originals_and_outermost_preview() {
        let source = format!(
            "(do (call \"x\" {{\"a\":[\"{}\"]}}) false)",
            "x".repeat(1000)
        );
        let p = Program::new(&source, "false");
        assert_eq!(p.source_preview.matches('…').count(), 1);
        assert_eq!(p.source, source);
    }
}
