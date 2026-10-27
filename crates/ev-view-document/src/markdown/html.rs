//! A bounded data adapter, not an HTML document renderer. Failure is atomic.
use super::{Block, Draft, Inline, Span, image, table::TableBuild};

pub(super) const MAX_BYTES: usize = 16 * 1024;
const MAX_TOKENS: usize = 4096;
const MAX_DEPTH: usize = 16;

struct Tag<'a> {
    name: String,
    close: bool,
    empty: bool,
    attrs: &'a str,
    source: &'a str,
}

enum Token<'a> {
    Text(&'a str),
    Comment,
    Tag(Tag<'a>),
}

// quotes and comments have their own boundaries; '>' inside either is not a tag end.
fn token<'a>(rest: &mut &'a str) -> Option<Token<'a>> {
    let source = *rest;
    if let Some(comment) = source.strip_prefix("<!--") {
        let end = comment.find("-->")?;
        if comment[..end].contains("--") {
            return None;
        }
        *rest = &comment[end + 3..];
        return Some(Token::Comment);
    }
    if !source.starts_with('<') {
        let end = source.find('<').unwrap_or(source.len());
        *rest = &source[end..];
        return Some(Token::Text(&source[..end]));
    }
    let mut quote = None;
    let mut end = None;
    for (at, ch) in source.char_indices().skip(1) {
        match (quote, ch) {
            (Some(open), ch) if open == ch => quote = None,
            (None, '\'' | '"') => quote = Some(ch),
            (None, '>') => {
                end = Some(at);
                break;
            }
            (None, '<') => return None,
            _ => {}
        }
    }
    let end = end?;
    *rest = &source[end + 1..];
    let body = &source[1..end];
    let (close, body) = body.strip_prefix('/').map_or((false, body), |s| (true, s));
    let (empty, body) = body.strip_suffix('/').map_or((false, body), |s| (true, s));
    let name_end = body
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(body.len());
    if name_end == 0 {
        return None;
    }
    let attrs = &body[name_end..];
    if !attrs.is_empty() && !attrs.starts_with(char::is_whitespace) {
        return None;
    }
    Some(Token::Tag(Tag {
        name: body[..name_end].to_ascii_lowercase(),
        close,
        empty,
        attrs,
        source: &source[..=end],
    }))
}

fn attributes(tag: &Tag<'_>) -> Option<()> {
    let mut rest = tag.attrs;
    let mut seen = Vec::new();
    while !rest.trim().is_empty() {
        let (name, value, tail) = image::attribute(rest)?;
        let name = name.to_ascii_lowercase();
        if name.is_empty()
            || !name
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b':'))
            || seen.contains(&name)
        {
            return None;
        }
        if tag.name != "img"
            && (!matches!(tag.name.as_str(), "td" | "th")
                || !matches!(name.as_str(), "rowspan" | "colspan")
                || value != Some("1"))
        {
            return None;
        }
        if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
            return None;
        }
        seen.push(name);
        rest = tail;
    }
    Some(())
}

fn style(name: &str) -> Option<Span> {
    match name {
        "pre" | "code" => Some(Span::Code),
        "strong" | "b" => Some(Span::Strong),
        "em" | "i" => Some(Span::Emphasis),
        "s" | "strike" | "del" => Some(Span::Strike),
        _ => None,
    }
}

fn whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

/// All blocks are returned only after the entire fragment passes the grammar and limits.
#[allow(clippy::too_many_lines)] // keep this finite grammar and its rejection paths together
pub(super) fn parse(source: &str) -> Option<Vec<Block>> {
    if source.len() > MAX_BYTES {
        return None;
    }
    let mut rest = source;
    let mut out = Vec::new();
    let mut stack: Vec<(String, usize)> = Vec::new();
    let mut table: Option<TableBuild> = None;
    let mut row: Option<Vec<Inline>> = None;
    let mut header = None;
    let mut cell: Option<Draft> = None;
    let mut pending_space = false;
    let mut span_work = 0usize;
    for _ in 0..MAX_TOKENS {
        if rest.is_empty() {
            return (stack.is_empty() && !out.is_empty()).then_some(out);
        }
        match token(&mut rest)? {
            Token::Comment => {}
            Token::Text(text) => {
                if let Some(cell) = &mut cell {
                    let decoded = image::entities(text);
                    if stack.iter().any(|(name, _)| name == "pre") {
                        cell.text.push_str(&decoded);
                    } else {
                        for ch in decoded.chars() {
                            if whitespace(ch) {
                                pending_space =
                                    !cell.text.is_empty() && !cell.text.ends_with([' ', '\n']);
                            } else {
                                if pending_space {
                                    cell.text.push(' ');
                                    pending_space = false;
                                }
                                cell.text.push(ch);
                            }
                        }
                    }
                } else if !text.chars().all(whitespace) {
                    return None;
                }
            }
            Token::Tag(tag) => {
                let name = tag.name.as_str();
                if name == "img" && stack.is_empty() && !tag.close {
                    attributes(&tag)?;
                    let (source, alt, bounds) = image::tag(tag.source)?;
                    out.push(Block::Image {
                        source,
                        alt,
                        bounds,
                    });
                    continue;
                }
                if tag.close {
                    if tag.empty || !tag.attrs.trim().is_empty() {
                        return None;
                    }
                    let (open, start) = stack.pop()?;
                    if open != name {
                        return None;
                    }
                    if let Some(span) = style(name) {
                        let cell = cell.as_mut()?;
                        if start < cell.text.len() {
                            if span == Span::Code {
                                cell.spans.retain(|(range, old)| {
                                    *old != Span::Code
                                        || range.start < start
                                        || range.end > cell.text.len()
                                });
                            }
                            cell.spans.push((start..cell.text.len(), span));
                        }
                    } else {
                        match name {
                            "td" | "th" => {
                                let draft = cell.take()?;
                                row.as_mut()?.push(Inline {
                                    text: draft.text.into(),
                                    spans: draft.spans,
                                    links: Vec::new(),
                                });
                                pending_space = false;
                            }
                            "tr" => {
                                let row = row.take()?;
                                let table = table.as_mut()?;
                                if row.is_empty() {
                                    return None;
                                }
                                if table.head.is_empty() {
                                    if header != Some(true) {
                                        return None;
                                    }
                                    table.head = row;
                                } else {
                                    if header != Some(false)
                                        || row.len() != table.head.len()
                                        || table.rows.len() >= 128
                                    {
                                        return None;
                                    }
                                    table.rows.push(row);
                                }
                                header = None;
                            }
                            "table" => {
                                let table = table.take()?;
                                if table.head.is_empty() {
                                    return None;
                                }
                                out.push(table.finish());
                            }
                            "thead" | "tbody" | "tfoot" => {}
                            _ => return None,
                        }
                    }
                } else {
                    attributes(&tag)?;
                    let parent = stack.last().map(|(name, _)| name.as_str());
                    match name {
                        "table" if parent.is_none() => table = Some(TableBuild::default()),
                        "thead" | "tbody" | "tfoot" if parent == Some("table") => {}
                        "tr" if matches!(parent, Some("table" | "thead" | "tbody" | "tfoot")) => {
                            row = Some(Vec::new());
                        }
                        "td" | "th" if parent == Some("tr") => {
                            if row.as_ref()?.len() >= 16 {
                                return None;
                            }
                            let is_head = name == "th";
                            if header.is_some_and(|h| h != is_head) {
                                return None;
                            }
                            header = Some(is_head);
                            cell = Some(Draft::default());
                            pending_space = false;
                        }
                        "br" if cell.is_some() => {
                            cell.as_mut()?.text.push('\n');
                            pending_space = false;
                            continue;
                        }
                        name if style(name).is_some() && cell.is_some() => {
                            span_work += 1;
                            if span_work > 512 {
                                return None;
                            }
                            if name == "pre" && !matches!(parent, Some("td" | "th")) {
                                return None;
                            }
                            if name == "pre" {
                                pending_space = false;
                            } else if pending_space {
                                cell.as_mut()?.text.push(' ');
                                pending_space = false;
                            }
                        }
                        _ => return None,
                    }
                    if tag.empty || stack.len() >= MAX_DEPTH {
                        return None;
                    }
                    stack.push((tag.name, cell.as_ref().map_or(0, |cell| cell.text.len())));
                }
            }
        }
    }
    None
}

// CommonMark ends raw HTML blocks at blank lines. Capture a closed, split
// table as one unit rather than interpreting its middle as Markdown.
pub(super) fn split_table_end(source: &str, first_end: usize) -> Option<usize> {
    let mut limit = source.len().min(MAX_BYTES);
    while !source.is_char_boundary(limit) {
        limit -= 1;
    }
    let mut rest = source[..limit].trim_start_matches(whitespace);
    let Token::Tag(first) = token(&mut rest)? else {
        return None;
    };
    if first.name != "table" || first.close {
        return None;
    }
    let mut depth = 1usize;
    for _ in 0..MAX_TOKENS {
        match token(&mut rest)? {
            Token::Tag(tag) if tag.name == "table" => {
                if tag.close {
                    depth = depth.checked_sub(1)?;
                } else {
                    depth += 1;
                }
                if depth > MAX_DEPTH {
                    return None;
                }
                if depth == 0 {
                    let end = limit - rest.len();
                    if source[..end].lines().any(|line| {
                        let line = line.trim_start();
                        line.starts_with("```") || line.starts_with("~~~")
                    }) {
                        return None;
                    }
                    return (end > first_end).then_some(end);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{parse as conversation, parse_document};
    fn table(body: &str) -> String {
        format!("<table><tr><th>head</th></tr><tr><td>{body}</td></tr></table>")
    }
    #[test]
    fn supported_cells_collapse_html_space_but_pre_is_exact() {
        let source = table(
            "  first \n <b> second </b> third<br/>four<pre><code>\n  é &lt;x&gt;\n\tlast\n</code></pre>",
        );
        let blocks = parse(&source).unwrap();
        let Block::Table { rows, .. } = &blocks[0] else {
            panic!()
        };
        let cell = &rows[0][0];
        assert_eq!(cell.text, "first second third\nfour\n  é <x>\n\tlast\n");
        assert_eq!(
            cell.spans
                .iter()
                .filter(|(_, span)| *span == Span::Code)
                .count(),
            1
        );
        assert!(
            cell.spans
                .iter()
                .all(|(range, _)| cell.text.get(range.clone()).is_some())
        );
    }
    #[test]
    fn rejected_fragments_fall_back_atomically() {
        for source in [
            table("<script>bad</script>"),
            table("<style>x</style>"),
            table("<iframe>x</iframe>"),
            table("<table><tr><th>nested</th></tr></table>"),
            "<table><tr><td>headerless</td></tr></table>".into(),
            "<table><tr><th>a</th><th>b</th></tr><tr><td>x</td></tr></table>".into(),
            "<table><tr><th colspan='2'>a</th></tr></table>".into(),
            "<table><tr><th rowspan=0>a</th></tr></table>".into(),
            "<table><tr><th onclick='bad'>a</th></tr></table>".into(),
            "<table><tr><th colspan='1'colspan='1'>a</th></tr></table>".into(),
            "<table><tr><th>a</tr></th></table>".into(),
            format!("{}<script>bad</script><img src='x'>", table("safe")),
            format!("{}<img src='x'alt='y'>", table("safe")),
            format!("{}<img src='x' alt='y' alt='z'>", table("safe")),
        ] {
            assert!(parse(&source).is_none(), "{source}");
            let blocks = parse_document(&source);
            assert!(
                matches!(blocks.as_slice(), [Block::Paragraph(text)] if text.text.as_ref() == source),
                "{blocks:?}"
            );
        }
    }
    #[test]
    fn scanner_respects_comments_and_quoted_delimiters() {
        let source = format!(
            "<!-- > <script> ignored -->{}<img src='a.png' alt='a > b'>",
            table("x<!-- > -->y &amp;lt; &lt;strong&gt;")
        );
        let blocks = parse(&source).unwrap();
        assert!(matches!(&blocks[1], Block::Image { alt, .. } if alt == "a > b"));
        let Block::Table { rows, .. } = &blocks[0] else {
            panic!()
        };
        assert_eq!(rows[0][0].text, "xy &lt; <strong>");
        assert!(parse("<!-- unterminated").is_none());
    }
    #[test]
    fn limits_reject_before_table_measurement() {
        assert!(parse(&table(&"x".repeat(MAX_BYTES))).is_none());
        assert!(
            parse(&table(&format!(
                "{}x{}",
                "<b>".repeat(17),
                "</b>".repeat(17)
            )))
            .is_none()
        );
        assert!(parse(&table(&"<b>x</b>".repeat(513))).is_none());
        let columns = format!("<table><tr>{}</tr></table>", "<th>x</th>".repeat(17));
        assert!(parse(&columns).is_none());
        let rows = format!(
            "<table><tr><th>h</th></tr>{}</table>",
            "<tr><td>x</td></tr>".repeat(129)
        );
        assert!(parse(&rows).is_none());
    }
    #[test]
    fn split_table_keeps_pre_whitespace_and_following_markdown_and_fences_survive() {
        let raw = "<table><tr><th>head</th></tr><tr><td><pre>one\n\n**literal**\n</pre></td></tr></table>\n";
        let blocks = parse_document(&format!(
            "{raw}\n# Following\n\n```html\n<table>literal</table>\n```"
        ));
        assert!(
            matches!(&blocks[0], Block::Table { rows, .. } if rows[0][0].text == "one\n\n**literal**\n"),
            "{blocks:?}"
        );
        let unsafe_raw = raw.replace("**literal**", "<script>bad</script>");
        let rejected = parse_document(&format!("{unsafe_raw}\nFollowing"));
        assert!(
            matches!(&rejected[0], Block::Paragraph(text) if text.text.as_ref() == unsafe_raw),
            "{rejected:?}"
        );
        assert!(matches!(&blocks[1], Block::Heading(1, text) if text.text == "Following"));
        assert!(matches!(&blocks[2], Block::Code { text, .. } if text == "<table>literal</table>"));
        let unclosed = parse_document("<table>\n\n```html\n</table>\n```\n\nFollowing");
        assert!(matches!(&unclosed[1], Block::Code { .. }), "{unclosed:?}");
    }
    #[test]
    fn gfm_and_conversation_keep_existing_behavior() {
        let source = "| **a** | `b` |\n|:---|---:|\n| [x](https://example.com) | ![alt](a.png) |";
        assert_eq!(parse_document(source), conversation(source));
        assert!(!matches!(
            conversation(&table("x")).first(),
            Some(Block::Table { .. })
        ));
    }
}

#[cfg(test)]
mod container_fence_tests {
    #[test]
    fn split_capture_never_consumes_quoted_or_listed_fences() {
        for source in [
            "> <table>\n>\n> ```html\n> </table>\n> ```\n",
            "- <table>\n\n  ```html\n  </table>\n  ```\n",
        ] {
            assert_eq!(
                crate::markdown::parse_document(source),
                crate::markdown::parse(source),
                "{source}"
            );
        }
    }
}

#[cfg(test)]
mod capture_extent_tests {
    use crate::markdown::{Block, Span, parse_document};
    #[test]
    fn split_probe_preserves_styled_paragraph_tail_and_its_byte_budget() {
        for tail in [
            "following **bold prose**".to_string(),
            format!("following **bold prose** {}", "long ".repeat(4000)),
        ] {
            let source = format!("<table>\n\ntext </table>\n{tail}\n\n# Following heading");
            let blocks = parse_document(&source);
            assert!(
                matches!(blocks.last(), Some(Block::Heading(1, text)) if text.text == "Following heading"),
                "{blocks:?}"
            );
            assert!(blocks.iter().any(|block| matches!(block, Block::Paragraph(text) if text.spans.iter().any(|(_, span)| *span == Span::Strong))), "styled prose must not be captured as raw HTML");
            assert!(
                matches!(&blocks[0], Block::Paragraph(text) if text.text.as_ref() == "<table>\n")
            );
        }
    }
}
