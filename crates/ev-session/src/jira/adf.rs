//! Render the ADF blocks used in ticket descriptions without embedding HTML or media.
use std::fmt::Write as _;

use reqwest::Url;
use serde_json::Value;

use super::{Error, Result};

const MAX_MARKDOWN: usize = 256 << 10;
const MAX_DEPTH: usize = 32;

pub(super) fn markdown(doc: &Value) -> Result<String> {
    let mut text = render(doc, 0)?;
    text.truncate(text.trim_end().len());
    Ok(text)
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
        "text" => return inline(std::slice::from_ref(node)),
        "hardBreak" => return Ok("  \n".into()),
        "codeBlock" => return code(node),
        "bulletList" | "orderedList" | "taskList" | "decisionList" => {
            return list(node, depth, kind == "orderedList");
        }
        "inlineCard" => return bounded(card(node)),
        "blockCard" | "embedCard" => return bounded(card(node) + "\n\n"),
        "date" => return Ok(date(node)),
        "status" | "mention" | "emoji" => return bounded(escape(label(node, kind))),
        "rule" => return Ok("---\n\n".into()),
        "table" => return table(node, depth),
        "media" | "mediaSingle" | "mediaGroup" => return Ok(String::new()),
        _ => (),
    }
    let mut out = String::new();
    if kind == "heading" {
        let level = node["attrs"]["level"].as_u64().unwrap_or(1).clamp(1, 6);
        out.push_str(&"#".repeat(usize::try_from(level).unwrap_or(1)));
        out.push(' ');
    }
    if let Some(title) = title(node) {
        out.push_str(&title);
        out.push_str("\n\n");
    }
    let body = contents(node, depth)?;
    match kind {
        // four leading spaces would start a code block.
        "paragraph" => out.push_str(body.trim_start()),
        // a heading ends at its line break.
        "heading" => out.push_str(body.replace("  \n", " ").trim_start()),
        "blockquote" => {
            for line in body.trim_end().lines() {
                out.push_str(if line.is_empty() { ">" } else { "> " });
                out.push_str(line);
                out.push('\n');
            }
            out.push('\n');
        }
        _ if out.is_empty() => out = body,
        _ => out.push_str(&body),
    }
    if matches!(kind, "paragraph" | "heading") {
        out.push_str("\n\n");
    }
    bounded(out)
}

fn contents(node: &Value, depth: usize) -> Result<String> {
    let mut out = String::new();
    // neighboring text shares its marks, so it renders together.
    for nodes in children(node).chunk_by(|a, b| a["type"] == "text" && b["type"] == "text") {
        out.push_str(&match nodes {
            [node] => render(node, depth + 1)?,
            nodes => inline(nodes)?,
        });
        out = bounded(out)?;
    }
    Ok(out)
}

/// The text Jira shows for a node that holds it in attributes.
fn label<'a>(node: &'a Value, kind: &str) -> &'a str {
    let attr = |name: &str| node["attrs"][name].as_str().filter(|text| !text.is_empty());
    let text = match kind {
        "mention" => attr("text").or_else(|| attr("id")),
        "emoji" => attr("text").or_else(|| attr("shortName")),
        _ => attr("text"),
    };
    text.unwrap_or_default()
}

/// A date node's day. Jira stores it as midnight UTC, in milliseconds.
fn date(node: &Value) -> String {
    let millis = node["attrs"]["timestamp"].as_str().unwrap_or_default();
    let day = millis
        .parse()
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis);
    day.map_or_else(String::new, |day| day.format("%Y-%m-%d").to_string())
}

/// An expand's title, in bold.
fn title(node: &Value) -> Option<String> {
    let title = node["attrs"]["title"].as_str()?.trim();
    (matches!(node["type"].as_str(), Some("expand" | "nestedExpand")) && !title.is_empty())
        .then(|| format!("**{}**", escape(title)))
}

fn card(node: &Value) -> String {
    let url = node["attrs"]["url"].as_str().and_then(safe_url);
    url.map_or_else(
        || "Linked item".into(),
        |url| format!("[Linked item](<{url}>)"),
    )
}

fn table(node: &Value, depth: usize) -> Result<String> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    // rows each column still owes to a cell above it.
    let mut held: Vec<u64> = Vec::new();
    // text and cells so far: a hostile span must not grow either without end.
    let mut size = 0;
    for row in children(node) {
        let mut cells = Vec::new();
        for cell in children(row) {
            let span = |name: &str| cell["attrs"][name].as_u64().unwrap_or(1).max(1);
            while let Some(rows) = held.get_mut(cells.len()).filter(|rows| **rows > 0) {
                *rows -= 1;
                cells.push(String::new());
            }
            let mut text = flat(cell, depth + 1)?;
            size += text.len();
            for _ in 0..span("colspan") {
                size += 1;
                if size > MAX_MARKDOWN {
                    return Err(Error::Upstream);
                }
                if held.len() == cells.len() {
                    held.push(0);
                }
                held[cells.len()] = span("rowspan") - 1;
                cells.push(std::mem::take(&mut text));
            }
        }
        for rows in held.iter_mut().skip(cells.len()) {
            *rows = rows.saturating_sub(1);
        }
        size += cells.len();
        rows.push(cells);
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return Ok(String::new());
    }
    let titled = children(node).first().is_some_and(|row| {
        children(row)
            .iter()
            .all(|cell| cell["type"] == "tableHeader")
    });
    if !titled {
        // Markdown needs a header row, and these cells are not one.
        rows.insert(0, Vec::new());
    }
    let mut out = String::new();
    for (index, cells) in rows.iter().enumerate() {
        for column in 0..width {
            let _ = write!(out, "| {} ", cells.get(column).map_or("", String::as_str));
        }
        out.push_str("|\n");
        if index == 0 {
            out.push_str(&"| --- ".repeat(width));
            out.push_str("|\n");
        }
        out = bounded(out)?;
    }
    out.push('\n');
    Ok(out)
}

/// A table cell's blocks on the one line Markdown gives them.
fn flat(node: &Value, depth: usize) -> Result<String> {
    if depth >= MAX_DEPTH {
        return Err(Error::Upstream);
    }
    let mut parts: Vec<String> = title(node).into_iter().collect();
    for child in children(node) {
        let text = match child["type"].as_str().unwrap_or_default() {
            "paragraph" | "heading" | "taskItem" | "decisionItem" | "caption" => {
                contents(child, depth + 1)?
            }
            "codeBlock" => {
                let text: String = children(child)
                    .iter()
                    .filter_map(|text| text["text"].as_str())
                    .collect();
                code_span(&text)
            }
            "blockCard" | "embedCard" => card(child),
            "rule" => String::new(),
            _ => flat(child, depth + 1)?,
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let bullet = match child["type"].as_str() {
            Some("listItem" | "decisionItem") => "• ",
            Some("taskItem" | "blockTaskItem") if child["attrs"]["state"] == "DONE" => "☑ ",
            Some("taskItem" | "blockTaskItem") => "☐ ",
            _ => "",
        };
        // escaped text already guards its bars; code and links do not.
        let mut cell = bullet.to_owned();
        for ch in text.chars() {
            if ch == '|' && !cell.ends_with('\\') {
                cell.push('\\');
            }
            cell.push(if ch == '\n' { ' ' } else { ch });
        }
        parts.push(cell);
    }
    bounded(parts.join(" "))
}

fn list(node: &Value, depth: usize, ordered: bool) -> Result<String> {
    let mut out = String::new();
    let start = node["attrs"]["order"]
        .as_u64()
        .unwrap_or(1)
        .min(999_000_000);
    for (index, item) in children(node).iter().enumerate() {
        let text = render(item, depth + 1)?;
        let (marker, indent) = match item["type"].as_str() {
            _ if ordered => {
                let marker = format!("{}. ", start + index as u64);
                let indent = marker.len();
                (marker, indent)
            }
            // a nested task list sits beside its parent item, not inside it.
            Some("taskList") => ("  ".to_owned(), 2),
            Some("taskItem" | "blockTaskItem") if item["attrs"]["state"] == "DONE" => {
                ("- [x] ".to_owned(), 2)
            }
            Some("taskItem" | "blockTaskItem") => ("- [ ] ".to_owned(), 2),
            _ => ("- ".to_owned(), 2),
        };
        let mut lines = text.trim_end().lines();
        if let Some(first) = lines.next() {
            let _ = writeln!(out, "{marker}{first}");
            for line in lines {
                if line.is_empty() {
                    out.push('\n');
                } else {
                    let _ = writeln!(out, "{:width$}{line}", "", width = indent);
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

/// Neighboring text nodes, with marks opened and closed only where they change.
fn inline(nodes: &[Value]) -> Result<String> {
    let mut out = String::new();
    for nodes in nodes.chunk_by(|a, b| target(a) == target(b)) {
        let text = marked(nodes);
        match target(&nodes[0]) {
            Some(url) if !text.trim().is_empty() => {
                let (before, text, after) = edges(&text);
                let _ = write!(out, "{before}[{text}](<{url}>){after}");
            }
            _ => out.push_str(&text),
        }
        out = bounded(out)?;
    }
    Ok(out)
}

fn marked(nodes: &[Value]) -> String {
    const MARKS: [(&str, &str); 3] = [("strong", "**"), ("em", "*"), ("strike", "~~")];
    let mut out = String::new();
    let mut open: Vec<(&str, &str)> = Vec::new();
    for node in nodes {
        let raw = node["text"].as_str().unwrap_or_default();
        if raw.trim().is_empty() {
            // a mark around a space alone would show its delimiters.
            out.push_str(&escape(raw));
            continue;
        }
        let has = |kind: &str| {
            let marks = node["marks"].as_array();
            marks.is_some_and(|marks| marks.iter().any(|mark| mark["type"] == kind))
        };
        let text = if has("code") {
            code_span(raw)
        } else {
            escape(raw)
        };
        let keep = open.iter().take_while(|(kind, _)| has(kind)).count();
        close(&mut out, &mut open, keep);
        let (before, text, after) = edges(&text);
        out.push_str(before);
        for mark in MARKS {
            if has(mark.0) && !open.contains(&mark) {
                out.push_str(mark.1);
                open.push(mark);
            }
        }
        out.push_str(text);
        out.push_str(after);
    }
    close(&mut out, &mut open, 0);
    out
}

/// End every mark after the first `keep`, before any space the text ends with:
/// Markdown does not close a mark that follows a space.
fn close(out: &mut String, open: &mut Vec<(&str, &str)>, keep: usize) {
    let space = out.split_off(out.trim_end().len());
    for (_, delimiter) in open.drain(keep..).rev() {
        out.push_str(delimiter);
    }
    out.push_str(&space);
}

/// `text` as its leading space, its words, and its trailing space.
fn edges(text: &str) -> (&str, &str, &str) {
    let (before, rest) = text.split_at(text.len() - text.trim_start().len());
    let (text, after) = rest.split_at(rest.trim_end().len());
    (before, text, after)
}

fn code_span(text: &str) -> String {
    let text = text.replace(['\r', '\n'], " ");
    if text.trim().is_empty() {
        return text;
    }
    let fence = "`".repeat(longest_ticks(&text) + 1);
    let pad = if text.starts_with(['`', ' ']) || text.ends_with(['`', ' ']) {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}

fn escape(text: &str) -> String {
    // block structure comes from ADF nodes, not literal Markdown or HTML.
    let mut out = String::new();
    for ch in text.chars() {
        if r"\`*_{}[]<>#!|~&.-+()=".contains(ch) {
            out.push('\\');
        }
        out.push(if matches!(ch, '\r' | '\n' | '\t') {
            ' '
        } else {
            ch
        });
    }
    out
}

fn target(node: &Value) -> Option<Url> {
    node["marks"].as_array()?.iter().find_map(link)
}

fn link(mark: &Value) -> Option<Url> {
    if mark["type"] != "link" {
        return None;
    }
    safe_url(mark["attrs"]["href"].as_str()?)
}

fn safe_url(raw: &str) -> Option<Url> {
    const MAX_URL: usize = 4096;
    if raw.len() > MAX_URL {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.as_str().len() <= MAX_URL
        && matches!(url.scheme(), "https" | "http")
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
    fn mentions_emoji_dates_and_cards_keep_their_text() {
        let doc = json!({"type":"doc","content":[
            {"type":"paragraph","content":[
                {"type":"text","text":"Ask "},
                {"type":"mention","attrs":{"id":"1","text":"@Ada Lovelace"}},
                {"type":"text","text":" by "},
                {"type":"date","attrs":{"timestamp":"1798070400000"}},
                {"type":"text","text":" "},
                {"type":"emoji","attrs":{"shortName":":smile:","text":"😄"}},
                {"type":"emoji","attrs":{"shortName":":parrot:"}}]},
            {"type":"blockCard","attrs":{"url":"https://example.com/a"}},
            {"type":"paragraph","content":[{"type":"text","text":"after"}]}
        ]});
        assert_eq!(
            markdown(&doc).unwrap(),
            "Ask @Ada Lovelace by 2026-12-24 😄:parrot:\n\n[Linked item](<https://example.com/a>)\n\nafter"
        );
    }

    #[test]
    fn quotes_rules_expands_and_tasks_keep_their_structure() {
        let text = |text: &str| json!({"type":"text","text":text});
        let paragraph = |body: &str| json!({"type":"paragraph","content":[text(body)]});
        let doc = json!({"type":"doc","content":[
            {"type":"blockquote","content":[paragraph("one"), paragraph("two")]},
            {"type":"rule"},
            {"type":"expand","attrs":{"title":"Logs"},"content":[paragraph("inside")]},
            {"type":"taskList","content":[
                {"type":"taskItem","attrs":{"state":"DONE"},"content":[text("built")]},
                {"type":"taskItem","attrs":{"state":"TODO"},"content":[text("shipped")]},
                {"type":"taskList","content":[
                    {"type":"taskItem","attrs":{"state":"TODO"},"content":[text("notes")]}]}]},
            {"type":"decisionList","content":[
                {"type":"decisionItem","content":[text("keep it")]},
                {"type":"decisionItem","content":[text("ship it")]}]}
        ]});
        assert_eq!(
            markdown(&doc).unwrap(),
            "> one\n>\n> two\n\n---\n\n**Logs**\n\ninside\n\n\
             - [x] built\n- [ ] shipped\n  - [ ] notes\n\n- keep it\n- ship it"
        );
    }

    #[test]
    fn tables_keep_their_rows_and_columns() {
        let cell = |kind: &str, attrs: Value, text: &str| {
            json!({"type":kind,"attrs":attrs,"content":[
                {"type":"paragraph","content":[{"type":"text","text":text}]}]})
        };
        let doc = json!({"type":"table","content":[
            {"type":"tableRow","content":[
                cell("tableHeader", json!({}), "Case"),
                cell("tableHeader", json!({"colspan":2}), "Result")]},
            {"type":"tableRow","content":[
                cell("tableCell", json!({"rowspan":2}), "a|b"),
                {"type":"tableCell","content":[
                    {"type":"paragraph","content":[{"type":"text","text":"x|y","marks":[{"type":"code"}]}]},
                    {"type":"bulletList","content":[
                        {"type":"listItem","content":[
                            {"type":"paragraph","content":[{"type":"text","text":"point"}]}]}]}]},
                {"type":"tableCell","content":[{"type":"paragraph","content":[
                    {"type":"text","text":"a"}, {"type":"hardBreak"}, {"type":"text","text":"b"}]}]}]},
            {"type":"tableRow","content":[
                cell("tableCell", json!({}), "3"),
                cell("tableCell", json!({}), "4")]}
        ]});
        assert_eq!(
            markdown(&doc).unwrap(),
            "| Case | Result |  |\n| --- | --- | --- |\n\
             | a\\|b | `x\\|y` • point | a   b |\n|  | 3 | 4 |"
        );
    }

    #[test]
    fn marks_leave_edge_spaces_outside_and_join_across_nodes() {
        let strong = json!([{"type":"strong"}]);
        let both = json!([{"type":"strong"},{"type":"em"}]);
        let doc = json!({"type":"paragraph","content":[
            {"type":"text","text":"Note: ","marks":strong},
            {"type":"text","text":"read "},
            {"type":"text","text":"this","marks":strong},
            {"type":"text","text":" now","marks":both},
            {"type":"text","text":" please"}
        ]});
        assert_eq!(
            markdown(&doc).unwrap(),
            "**Note:** read **this *now*** please"
        );
    }

    #[test]
    fn description_depth_and_output_are_bounded() {
        let mut doc = json!({"type":"text","text":"anything"});
        for _ in 0..MAX_DEPTH {
            doc = json!({"type":"nested","content":[doc]});
        }
        assert!(markdown(&doc).is_err());
        assert!(markdown(&json!({"type":"text","text":"a".repeat(MAX_MARKDOWN + 1)})).is_err());
        let cell = json!({"type":"tableCell","attrs":{"colspan":u64::MAX,"rowspan":u64::MAX}});
        let row = json!({"type":"tableRow","content":[cell]});
        assert!(markdown(&json!({"type":"table","content":[row]})).is_err());
    }
}
