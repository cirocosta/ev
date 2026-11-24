//! Render the ADF blocks used in ticket descriptions without embedding HTML or media.
use reqwest::Url;
use serde_json::Value;

use super::{Error, Result};

const MAX_MARKDOWN: usize = 256 << 10;
const MAX_DEPTH: usize = 32;

pub(super) fn markdown(doc: &Value) -> Result<String> {
    let text = render(doc, 0)?;
    Ok(text.trim_end().to_owned())
}

fn children(node: &Value) -> &[Value] {
    node["content"].as_array().map_or(&[], Vec::as_slice)
}

fn bounded(text: String) -> Result<String> {
    if text.len() > MAX_MARKDOWN {
        return Err(Error::Upstream);
    }
    Ok(text)
}

fn render(node: &Value, depth: usize) -> Result<String> {
    if depth >= MAX_DEPTH {
        return Err(Error::Upstream);
    }
    let kind = node["type"].as_str().unwrap_or_default();
    match kind {
        "text" => return bounded(inline(node)),
        "hardBreak" => return Ok("  \n".into()),
        "codeBlock" => return code(node),
        "bulletList" | "orderedList" => return list(node, depth, kind == "orderedList"),
        "media" | "mediaSingle" | "mediaGroup" => return Ok(String::new()),
        _ => (),
    }
    let mut out = String::new();
    if kind == "heading" {
        let level = node["attrs"]["level"].as_u64().unwrap_or(1).clamp(1, 6);
        out.push_str(&"#".repeat(usize::try_from(level).unwrap_or(1)));
        out.push(' ');
    }
    for child in children(node) {
        out.push_str(&render(child, depth + 1)?);
        out = bounded(out)?;
    }
    if matches!(kind, "paragraph" | "heading") {
        out.push_str("\n\n");
    }
    bounded(out)
}

fn list(node: &Value, depth: usize, ordered: bool) -> Result<String> {
    use std::fmt::Write as _;
    let mut out = String::new();
    let start = node["attrs"]["order"]
        .as_u64()
        .unwrap_or(1)
        .min(999_000_000);
    for (index, item) in children(node).iter().enumerate() {
        let text = render(item, depth + 1)?;
        let marker = if ordered {
            format!("{}. ", start + index as u64)
        } else {
            "- ".to_owned()
        };
        let mut lines = text.trim_end().lines();
        if let Some(first) = lines.next() {
            let _ = writeln!(out, "{marker}{first}");
            for line in lines {
                if line.is_empty() {
                    out.push('\n');
                } else {
                    let _ = writeln!(out, "{:width$}{line}", "", width = marker.len());
                }
            }
            out = bounded(out)?;
        }
    }
    out.push('\n');
    bounded(out)
}

fn code(node: &Value) -> Result<String> {
    let mut text = String::new();
    for child in children(node) {
        match child["type"].as_str() {
            Some("text") => text.push_str(child["text"].as_str().unwrap_or_default()),
            Some("hardBreak") => text.push('\n'),
            _ => (),
        }
        text = bounded(text)?;
    }
    let language = node["attrs"]["language"]
        .as_str()
        .filter(|lang| {
            lang.len() <= 32
                && lang
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'#'))
        })
        .unwrap_or_default();
    // fence longer than any run in the code, so Jira text can't close it.
    let fence = "`".repeat(3.max(longest_ticks(&text) + 1));
    let newline = if text.ends_with('\n') { "" } else { "\n" };
    bounded(format!("{fence}{language}\n{text}{newline}{fence}\n\n"))
}

fn longest_ticks(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

fn inline(node: &Value) -> String {
    let text = node["text"].as_str().unwrap_or_default();
    let marks = node["marks"].as_array();
    let mut out = if marks.is_some_and(|marks| marks.iter().any(|mark| mark["type"] == "code"))
        && !text.trim().is_empty()
    {
        let fence = "`".repeat(longest_ticks(text) + 1);
        let pad = if text.starts_with(['`', ' ']) || text.ends_with(['`', ' ']) {
            " "
        } else {
            ""
        };
        format!("{fence}{pad}{text}{pad}{fence}")
    } else {
        // escape Markdown syntax and HTML delimiters in the literal text.
        let mut out = String::new();
        for ch in text.chars() {
            if matches!(
                ch,
                '\\' | '`'
                    | '*'
                    | '_'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | '<'
                    | '>'
                    | '#'
                    | '!'
                    | '|'
                    | '~'
                    | '&'
                    | '.'
                    | '-'
                    | '+'
                    | '('
                    | ')'
            ) {
                out.push('\\');
            }
            // block structure comes from ADF nodes, not text.
            out.push(if matches!(ch, '\r' | '\n' | '\t') {
                ' '
            } else {
                ch
            });
        }
        out
    };
    if let Some(marks) = marks {
        let has = |kind: &str| marks.iter().any(|mark| mark["type"] == kind);
        for (kind, delimiter) in [("strong", "**"), ("em", "*"), ("strike", "~~")] {
            if has(kind) {
                out = format!("{delimiter}{out}{delimiter}");
            }
        }
        if let Some(url) = marks.iter().find_map(link) {
            out = format!("[{out}](<{url}>)");
        }
    }
    out
}

fn link(mark: &Value) -> Option<Url> {
    if mark["type"] != "link" {
        return None;
    }
    let url = Url::parse(mark["attrs"]["href"].as_str()?).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && !url.as_str().contains(['<', '>', '\\']))
    .then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_nodes_keep_text_without_html_or_unsafe_links() {
        let doc = json!({"type":"doc","content":[
            {"type":"mediaSingle","content":[{"type":"media","attrs":{"url":"https://example.com/image"}}]},
            {"type":"unknown","content":[{"type":"text","text":"<img> ![a](b)","marks":[
                {"type":"link","attrs":{"href":"javascript:alert(1)"}}]}]}
        ]});
        assert_eq!(markdown(&doc).unwrap(), r"\<img\> \!\[a\]\(b\)");
    }

    #[test]
    fn nested_lists_and_code_keep_their_structure() {
        let doc = json!({"type":"orderedList","attrs":{"order":3},"content":[
            {"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"step"}]},
                {"type":"bulletList","content":[{"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"nested"}]}]}]}]}
        ]});
        assert_eq!(markdown(&doc).unwrap(), "3. step\n\n   - nested");
        let doc = json!({"type":"codeBlock","content":[{"type":"text","text":"```\n<script>"}]});
        assert_eq!(markdown(&doc).unwrap(), "````\n```\n<script>\n````");
    }

    #[test]
    fn description_depth_and_output_are_bounded() {
        let mut doc = json!({"type":"text","text":"anything"});
        for _ in 0..MAX_DEPTH {
            doc = json!({"type":"nested","content":[doc]});
        }
        assert!(markdown(&doc).is_err());
        assert!(markdown(&json!({"type":"text","text":"a".repeat(MAX_MARKDOWN + 1)})).is_err());
    }
}
