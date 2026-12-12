//! Layout for a completed reply. Only the composer changes after these rows print.
mod table;

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthStr;

use super::{display_text_with, feed, layout_control};

pub(super) fn render(source: &str, columns: usize, color: bool) -> String {
    // Escape CR before parsing (it is a Markdown line ending), and escape
    // decoded entities and link targets again before measuring them.
    let safe = display_text_with(&source.replace("\r\n", "\n"), layout_control);
    if columns >= 8
        && let Some(text) = render_document(&safe, columns - 3, color)
    {
        return text;
    }
    feed::block(" ", &safe)
}

fn literal(text: &str) -> String {
    display_text_with(text, layout_control).replace(['\n', '\t'], " ")
}

// Spans index plain text. Wrap whole words before adding any terminal escapes.
#[derive(Default)]
struct Line {
    text: String,
    spans: Vec<(Range<usize>, String)>,
}

impl Line {
    fn push(&mut self, text: &str, styles: &[&str]) {
        let start = self.text.len();
        self.text.push_str(&literal(text));
        if !styles.is_empty() && start < self.text.len() {
            self.spans.push((start..self.text.len(), styles.join(";")));
        }
    }

    fn paint(&self, range: Range<usize>, color: bool) -> String {
        if !color {
            return self.text[range].to_owned();
        }
        let mut out = String::new();
        let mut pos = range.start;
        let first = self.spans.partition_point(|(span, _)| span.end <= pos);
        for (span, style) in &self.spans[first..] {
            if span.start >= range.end {
                break;
            }
            let start = pos.max(span.start);
            out.push_str(&self.text[pos..start]);
            pos = range.end.min(span.end);
            out.push_str(&feed::paint(&self.text[start..pos], style, true));
        }
        out.push_str(&self.text[pos..range.end]);
        out
    }
}

#[derive(Default)]
struct Writer {
    width: usize,
    color: bool,
    rows: Vec<String>,
    line: Line,
    // A marker is consumed once. Wrapped rows use its hanging indent.
    first: String,
    indent: String,
    gap: bool,
}

impl Writer {
    fn available(&self) -> usize {
        self.width.saturating_sub(self.indent.width())
    }

    fn row(&mut self, body: &str) {
        if self.gap && !self.rows.is_empty() {
            self.rows.push(String::new());
        }
        self.gap = false;
        let margin = feed::paint(
            &self.first,
            "2",
            self.color && !self.first.trim().is_empty(),
        );
        self.rows.push(format!("  {margin}{body}"));
        self.first.clone_from(&self.indent);
    }

    fn flush(&mut self) {
        if self.line.text.is_empty() {
            return;
        }
        let line = std::mem::take(&mut self.line);
        for range in feed::wrap(&line.text, self.available()) {
            self.row(&line.paint(range, self.color));
        }
    }

    fn block(&mut self) {
        self.flush();
        self.gap |= self.indent.is_empty();
    }

    fn code_row(&mut self, marker: &str, text: &str, style: &str) {
        let width = self.available().saturating_sub(2);
        for (i, range) in feed::wrap_line(text, width, false).into_iter().enumerate() {
            let guide = feed::paint(if i == 0 { marker } else { "┊" }, "2", self.color);
            let body = feed::paint(&text[range], style, self.color && !style.is_empty());
            self.row(&format!("{guide} {body}"));
        }
    }

    fn code(&mut self, code: &str, language: &str) {
        if !language.is_empty() {
            self.code_row("┌", &literal(language), "2");
        }
        for line in code.split_terminator('\n') {
            let style = match (language, line.chars().next()) {
                ("diff" | "patch", Some('+')) => "32",
                ("diff" | "patch", Some('-')) => "31",
                ("diff" | "patch", Some('@')) => "36",
                _ => "",
            };
            self.code_row("│", &line.replace('\t', "    "), style);
        }
    }
}

fn render_document(source: &str, width: usize, color: bool) -> Option<String> {
    let mut out = Writer {
        width,
        color,
        ..Writer::default()
    };
    let mut styles = Vec::new();
    let mut lists = Vec::new();
    let mut table = None;
    let mut margins = Vec::new();
    let mut links = Vec::new();
    let mut budget = 64 << 10;
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
    let mut events = Parser::new_ext(source, options);
    while let Some(event) = events.next() {
        // Reject excessive nesting and repeated expansion of reference links.
        if margins.len() + styles.len() > 24 || out.available() < 3 {
            return None;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Table(alignment) => {
                    out.block();
                    table = Some(table::Table::new(alignment)?);
                }
                Tag::TableHead | Tag::TableRow => {
                    table.as_mut()?.start_row()?;
                    if matches!(tag, Tag::TableHead) {
                        styles.push("1;36");
                    }
                }
                Tag::Heading { level, .. } => {
                    out.block();
                    styles.push("1;36");
                    if !color {
                        out.line
                            .push(&format!("{} ", "#".repeat(level as usize)), &[]);
                    }
                }
                Tag::BlockQuote(_) => {
                    out.block();
                    margins.push(out.indent.len());
                    out.first.push_str("│ ");
                    out.indent.push_str("│ ");
                }
                Tag::List(start) => {
                    out.block();
                    lists.push(start);
                }
                Tag::Item => {
                    out.flush();
                    let marker = match lists.last_mut()? {
                        Some(n) => {
                            let label = format!("{n}. ");
                            *n += 1;
                            label
                        }
                        None => "• ".to_owned(),
                    };
                    margins.push(out.indent.len());
                    out.first.push_str(&marker);
                    out.indent.push_str(&" ".repeat(marker.width()));
                }
                Tag::CodeBlock(kind) => {
                    out.block();
                    let language = match &kind {
                        CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or(""),
                        CodeBlockKind::Indented => "",
                    };
                    let mut code = String::new();
                    for event in events.by_ref() {
                        if let Event::Text(text) = event {
                            code.push_str(&text);
                        } else {
                            break;
                        }
                    }
                    out.code(&code, language);
                    out.block();
                }
                Tag::Strong => styles.push("1"),
                Tag::Emphasis => styles.push("3"),
                Tag::Strikethrough => {
                    if !color {
                        out.line.push("~~", &[]);
                    }
                    styles.push("9");
                }
                Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                    budget = usize::checked_sub(budget, dest_url.len())?;
                    links.push((out.line.text.len(), dest_url));
                    styles.push("4;36");
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::TableCell => table.as_mut()?.cell(std::mem::take(&mut out.line))?,
                TagEnd::TableHead => {
                    styles.pop();
                }
                TagEnd::Table => {
                    table.take()?.print(&mut out)?;
                    out.block();
                }
                TagEnd::Heading(_) => {
                    styles.pop();
                    out.flush();
                }
                TagEnd::Paragraph | TagEnd::HtmlBlock => out.block(),
                TagEnd::Item | TagEnd::BlockQuote(_) => {
                    out.flush();
                    if out.first != out.indent {
                        out.row("");
                    }
                    out.indent.truncate(margins.pop()?);
                    out.first.clone_from(&out.indent);
                    if matches!(tag, TagEnd::BlockQuote(_)) {
                        out.block();
                    }
                }
                TagEnd::List(_) => {
                    lists.pop();
                    out.block();
                }
                TagEnd::Strikethrough if !color => {
                    styles.pop();
                    out.line.push("~~", &[]);
                }
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                    styles.pop();
                }
                TagEnd::Link | TagEnd::Image => {
                    styles.pop();
                    let (start, target) = links.pop()?;
                    let label = out.line.text.get(start..).unwrap_or_default();
                    if !target.is_empty() && label != target.as_ref() {
                        let target = if label.is_empty() {
                            target.to_string()
                        } else {
                            format!(" ({target})")
                        };
                        out.line.push(&target, &["4"]);
                    }
                }
                _ => {}
            },
            Event::Text(text) | Event::InlineHtml(text) => out.line.push(&text, &styles),
            Event::Code(text) => {
                styles.push("36");
                out.line.push(&text, &styles);
                styles.pop();
            }
            Event::Html(html) => {
                for line in html.lines() {
                    out.line.push(line, &styles);
                    out.flush();
                }
            }
            Event::HardBreak if links.is_empty() => out.flush(),
            Event::SoftBreak | Event::HardBreak => out.line.push(" ", &styles),
            Event::Rule => {
                out.block();
                out.row(&feed::paint(
                    &"─".repeat(out.available().min(48)),
                    "2",
                    color,
                ));
                out.block();
            }
            Event::TaskListMarker(done) => {
                out.line.push(if done { "[x] " } else { "[ ] " }, &["36"])
            }
            _ => {}
        }
    }
    out.flush();
    (!out.rows.is_empty()).then(|| out.rows.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_wrapping_flows_but_hard_breaks_survive() {
        assert_eq!(
            render("**one\ntwo**  \nthree", 40, false),
            "  one two\n  three"
        );
    }

    #[test]
    fn continued_code_retains_every_space_and_the_quote_margin() {
        let source = "> ```shell\n>     a   b界界c\n> ```";
        let output = render(source, 12, false);
        assert!(output.lines().all(|line| line.width() < 12), "{output}");
        assert_eq!(output, "  │ ┌ shell\n  │ │     a\n  │ ┊    b\n  │ ┊ 界界c");
    }

    #[test]
    fn hanging_indents_follow_nested_markers_and_quoted_tasks() {
        assert_eq!(
            render(
                "9. first\n   - second long item\n10. last\n\n> - [x] done\n> - [ ] next",
                20,
                false
            ),
            "  9. first\n     • second long\n       item\n  10. last\n\n  │ • [x] done\n  │ • [ ] next"
        );
    }

    #[test]
    fn prose_wraps_across_styles_and_resets_before_the_margin() {
        assert_eq!(
            render("## Title\n\nUse **two words** and `code`.", 13, true),
            "  \x1b[1;36mTitle\x1b[0m\n  Use \x1b[1mtwo\x1b[0m\n  \x1b[1mwords\x1b[0m and\n  \x1b[36mcode\x1b[0m."
        );
        assert_eq!(
            render("**one *two* three**", 80, true),
            "  \x1b[1mone \x1b[0m\x1b[1;3mtwo\x1b[0m\x1b[1m three\x1b[0m"
        );
        assert_eq!(
            render("## Title\n\n~~old~~ **new**", 40, false),
            "  ## Title\n  ~~old~~ new"
        );
    }

    #[test]
    fn code_is_literal_even_when_the_fence_is_unclosed() {
        assert_eq!(
            render("```sh\n  **echo**\n\n\t# hi", 80, false),
            "  ┌ sh\n  │   **echo**\n  │ \n  │     # hi"
        );
        assert!(render("```diff\n+new\n-old\n```", 80, true).contains("\x1b[32m+new\x1b[0m"));
    }

    #[test]
    fn links_keep_destinations_visible_once_without_terminal_hyperlinks() {
        let input = "[file](a.rs#L1) <https://ev.test> [label\nnext](url) ![pic](img)";
        assert_eq!(
            render(input, 80, false),
            "  file (a.rs#L1) https://ev.test label next (url) pic (img)"
        );
        let controls = "\x1b[31m&#27;[2J &#x202e; [go](a&#27;b)\rtest";
        for color in [true, false] {
            let output = render(controls, 120, color);
            assert!(!output.contains("\x1b[2J") && !output.contains("\x1b[31m"));
            assert!(output.contains(r"\u{1b}[2J \u{202e}"), "{output}");
            assert!(output.contains(r"a\u{1b}b") && output.contains(r"\u{d}test"));
        }
    }

    #[test]
    fn narrow_unicode_and_deep_nesting_never_drop_text() {
        let word = "界e\u{301}👩‍💻".repeat(12);
        for width in 8..42 {
            let text = render(&word, width, false);
            assert!(text.lines().all(|row| row.width() < width));
            assert_eq!(text.lines().map(str::trim_start).collect::<String>(), word);
        }
        let nested = format!("{}**content**", "> ".repeat(50));
        assert_eq!(render(&nested, 200, true), format!("  {nested}"));
        let references = format!("{}\n\n[x]: {}", "[x] ".repeat(1000), "a".repeat(1024));
        assert_eq!(render(&references, 80, true), feed::block(" ", &references));
    }
}
