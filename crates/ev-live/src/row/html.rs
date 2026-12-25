//! The HTML that GitHub's own Markdown uses, read for a rendered document:
//! a comment shows nothing, `<details>` shows what it holds, `<summary>` is
//! a title, `<br>` breaks the line and `<img>` is an image. Any other tag
//! stays the text it is.

/// A tag longer than this is text, which bounds the search for its end.
const MAX_TAG: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Piece {
    Text(String),
    Summary(String),
    Image { url: String, alt: String },
}

/// What `html`, one block or one inline tag, shows.
pub(super) fn pieces(html: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("<!--") {
            rest = after_comment(rest);
            continue;
        }
        let Some(tag) = tag(rest) else {
            text.push('<');
            rest = &rest[1..];
            continue;
        };
        let after = &rest[tag.len() + 2..];
        match kind(tag) {
            TagKind::DetailsBoundary | TagKind::ClosingSummary => rest = after,
            TagKind::Break => {
                text.push('\n');
                rest = after.strip_prefix('\n').unwrap_or(after);
            }
            TagKind::Summary => {
                push_text(&mut out, &mut text);
                let (title, next) = summary(after);
                if !title.is_empty() {
                    out.push(Piece::Summary(title));
                }
                rest = next;
            }
            TagKind::Image if let Some(url) = attribute(tag, "src") => {
                push_text(&mut out, &mut text);
                let alt = attribute(tag, "alt").unwrap_or_default();
                out.push(Piece::Image { url, alt });
                rest = after;
            }
            _ => {
                text.push_str(&rest[..tag.len() + 2]);
                rest = after;
            }
        }
    }
    text.push_str(rest);
    push_text(&mut out, &mut text);
    out
}

fn push_text(out: &mut Vec<Piece>, text: &mut String) {
    if !text.is_empty() {
        out.push(Piece::Text(std::mem::take(text)));
    }
}

/// What follows the comment `html` starts with; nothing if it never ends.
fn after_comment(html: &str) -> &str {
    // `<!-->` is a whole comment.
    html[2..]
        .find("-->")
        .map_or("", |end| &html[2 + end + "-->".len()..])
}

/// The inside of the tag `html` starts with, without its brackets.
fn tag(html: &str) -> Option<&str> {
    let first = html[1..].trim_start_matches('/').bytes().next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut quote = None;
    for (at, byte) in html.bytes().enumerate().skip(1).take(MAX_TAG) {
        match (quote, byte) {
            (Some(open), _) => quote = Some(open).filter(|open| *open != byte),
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'>') => return Some(&html[1..at]),
            (None, b'<') => return None,
            _ => {}
        }
    }
    None
}

enum TagKind {
    DetailsBoundary,
    ClosingSummary,
    Break,
    Summary,
    Image,
    Other,
}

/// Classify only the recognized tag names; the ASCII spelling is borrowed.
fn kind(tag: &str) -> TagKind {
    let end = tag
        .find(|c: char| c.is_ascii_whitespace())
        .unwrap_or(tag.len());
    let name = tag[..end].trim_end_matches('/');
    if name.eq_ignore_ascii_case("details") || name.eq_ignore_ascii_case("/details") {
        TagKind::DetailsBoundary
    } else if name.eq_ignore_ascii_case("/summary") {
        TagKind::ClosingSummary
    } else if name.eq_ignore_ascii_case("br") {
        TagKind::Break
    } else if name.eq_ignore_ascii_case("summary") {
        TagKind::Summary
    } else if name.eq_ignore_ascii_case("img") {
        TagKind::Image
    } else {
        TagKind::Other
    }
}

/// The quoted or bare value of the attribute `wanted`.
fn attribute(tag: &str, wanted: &str) -> Option<String> {
    let mut rest = &tag[tag.find(|c: char| c.is_ascii_whitespace())?..];
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .find(|c: char| c == '=' || c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let key = &rest[..end];
        rest = rest[end..].trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let (value, after) = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].split_once(quote)?,
            _ => value.split_at(
                value
                    .find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(value.len()),
            ),
        };
        if key.eq_ignore_ascii_case(wanted) {
            return Some(value.replace("&amp;", "&"));
        }
        rest = after;
    }
}

/// Read a one-line summary title and the document after it.
fn summary(mut rest: &str) -> (String, &str) {
    let mut out = String::new();
    let next = loop {
        let Some(at) = rest.find('<') else {
            out.push_str(rest);
            break "";
        };
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("<!--") {
            rest = after_comment(rest);
        } else if let Some(tag) = tag(rest) {
            rest = &rest[tag.len() + 2..];
            match kind(tag) {
                TagKind::ClosingSummary => break rest,
                TagKind::Break => out.push(' '),
                _ => {}
            }
        } else {
            out.push('<');
            rest = &rest[1..];
        }
    };
    (out.split_whitespace().collect::<Vec<_>>().join(" "), next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Piece {
        Piece::Text(text.into())
    }

    #[test]
    fn github_tags_show_what_they_mean() {
        let summary = |text: &str| Piece::Summary(text.into());
        let image = |url: &str, alt: &str| Piece::Image {
            url: url.into(),
            alt: alt.into(),
        };
        for (html, expected) in [
            ("<!-- a > b -->", vec![]),
            ("<!-->x", vec![text("x")]),
            ("<!-- open", vec![]),
            ("a<!-- b -->c", vec![text("ac")]),
            ("<details open>\n", vec![text("\n")]),
            (
                "<DeTaIlS/><SUMMARY/>A<EM>B</EM><bR />C</SuMmArY/></DETAILS>",
                vec![summary("AB C")],
            ),
            (
                "<BRé> <SUMMARY-other> <image>",
                vec![text("<BRé> <SUMMARY-other> <image>")],
            ),
            (
                "<DETAILS><Summary>The <b>full</b>\nlog</SUMMARY>x</details>",
                vec![summary("The full log"), text("x")],
            ),
            (
                "<summary>First<br>second<BR/>third</summary>",
                vec![summary("First second third")],
            ),
            // only `</summary>` itself ends the title, in any case.
            (
                "<summary>a</summary-x> b</summarys> c</SUMMARY\n>d",
                vec![summary("a b c"), text("d")],
            ),
            // nor does one in a comment, or inside another tag's quotes.
            (
                "<summary>a<!-- </summary> --> b</summary>c",
                vec![summary("a b"), text("c")],
            ),
            (
                r#"<summary><b title="</summary>">a</b> b</summary>c"#,
                vec![summary("a b"), text("c")],
            ),
            ("<summary>a<!-- </summary>b", vec![summary("a")]),
            ("a<br/>\nb<br>c", vec![text("a\nb\nc")]),
            (
                r#"<img width=9 alt="a > b" src='x.png?a=1&amp;b' />"#,
                vec![image("x.png?a=1&b", "a > b")],
            ),
            ("<img alt=x>", vec![text("<img alt=x>")]),
            ("<kbd>a</kbd> 1 < 2 <3", vec![text("<kbd>a</kbd> 1 < 2 <3")]),
        ] {
            assert_eq!(pieces(html), expected, "{html}");
        }
    }

    #[test]
    fn hostile_tags_read_in_linear_time() {
        let size = 256 << 10;
        for part in [
            "<",
            "<a ",
            "<a \"",
            "<summary>",
            "<!--",
            "</",
            "<a '\">",
            "</a \"",
        ] {
            let html = part.repeat(size / part.len());
            for html in [format!("<summary>{html}"), html] {
                let start = std::time::Instant::now();
                pieces(&html);
                assert!(start.elapsed().as_secs() < 5, "{part}");
            }
        }
    }
}
