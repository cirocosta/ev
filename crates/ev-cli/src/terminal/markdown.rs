//! Layout for a completed reply. Only the composer changes after these rows print.
mod table;

use std::borrow::Cow;
use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthStr;

use super::{display_text, feed};

pub(super) fn render(source: &str, columns: usize, color: bool) -> String {
    // Escape CR before parsing (it is a Markdown line ending), and escape
    // decoded entities and link targets again before measuring them.
    let safe = display_text(&source.replace("\r\n", "\n"));
    // Full transcripts can contain arbitrarily large messages. Bound parser
    // work per message, never the amount the reader can recover.
    if columns >= 8
        && safe.len() <= 64 << 10
        && let Some(text) = render_document(&safe, columns - 3, color)
    {
        return text;
    }
    let mut text = String::new();
    for line in safe.replace('\t', "    ").split('\n') {
        for range in feed::wrap_line(line, columns.saturating_sub(3), feed::Wrap::Log) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str("  ");
            text.push_str(&line[range]);
        }
    }
    text
}

fn literal(text: &str) -> String {
    display_text(text).replace(['\n', '\t'], " ")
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

    fn paint(&self, range: Range<usize>, color: bool) -> Cow<'_, str> {
        if !color {
            return Cow::Borrowed(&self.text[range]);
        }
        let first = self
            .spans
            .partition_point(|(span, _)| span.end <= range.start);
        if self
            .spans
            .get(first)
            .is_none_or(|(span, _)| span.start >= range.end)
        {
            return Cow::Borrowed(&self.text[range]);
        }
        let mut out = String::new();
        let mut pos = range.start;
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
        Cow::Owned(out)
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
        for (i, range) in feed::wrap_line(text, width, feed::Wrap::Literal)
            .into_iter()
            .enumerate()
        {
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
            let style = if matches!(language, "diff" | "patch") {
                feed::diff_style(line)
            } else {
                ""
            };
            self.code_row("│", &line.replace('\t', "    "), style);
        }
    }
}

#[derive(Default)]
struct Markup<'a> {
    styles: Vec<&'static str>,
    lists: Vec<Option<u64>>,
    table: Option<table::Table>,
    margins: Vec<usize>,
    links: Vec<(usize, pulldown_cmark::CowStr<'a>)>,
    // bound repeated expansion of reference links.
    budget: usize,
}

impl<'a> Markup<'a> {
    fn open(&mut self, tag: Tag<'a>, out: &mut Writer) -> Option<()> {
        match tag {
            Tag::Table(alignment) => {
                out.block();
                self.table = Some(table::Table::new(alignment)?);
            }
            Tag::TableHead | Tag::TableRow => {
                self.table.as_mut()?.start_row()?;
                if matches!(tag, Tag::TableHead) {
                    self.styles.push("1;36");
                }
            }
            Tag::Heading { level, .. } => {
                out.block();
                self.styles.push("1;36");
                if !out.color {
                    out.line
                        .push(&format!("{} ", "#".repeat(level as usize)), &[]);
                }
            }
            Tag::BlockQuote(_) => {
                out.block();
                self.margins.push(out.indent.len());
                out.first.push_str("│ ");
                out.indent.push_str("│ ");
            }
            Tag::List(start) => {
                out.block();
                self.lists.push(start);
            }
            Tag::Item => {
                out.flush();
                let marker = match self.lists.last_mut()? {
                    Some(n) => {
                        let label = format!("{n}. ");
                        *n += 1;
                        label
                    }
                    None => "• ".to_owned(),
                };
                self.margins.push(out.indent.len());
                out.first.push_str(&marker);
                out.indent.push_str(&" ".repeat(marker.width()));
            }
            Tag::Strong => self.styles.push("1"),
            Tag::Emphasis => self.styles.push("3"),
            Tag::Strikethrough => {
                if !out.color {
                    out.line.push("~~", &[]);
                }
                self.styles.push("9");
            }
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.budget = usize::checked_sub(self.budget, dest_url.len())?;
                self.links.push((out.line.text.len(), dest_url));
                self.styles.push("4;36");
            }
            _ => {}
        }
        Some(())
    }

    fn close(&mut self, tag: TagEnd, out: &mut Writer) -> Option<()> {
        match tag {
            TagEnd::TableCell => self.table.as_mut()?.cell(std::mem::take(&mut out.line))?,
            TagEnd::Table => {
                self.table.take()?.print(out)?;
                out.block();
            }
            TagEnd::Heading(_) => {
                self.styles.pop();
                out.flush();
            }
            TagEnd::Paragraph | TagEnd::HtmlBlock => out.block(),
            TagEnd::Item | TagEnd::BlockQuote(_) => {
                out.flush();
                if out.first != out.indent {
                    out.row("");
                }
                out.indent.truncate(self.margins.pop()?);
                out.first.clone_from(&out.indent);
                if matches!(tag, TagEnd::BlockQuote(_)) {
                    out.block();
                }
            }
            TagEnd::List(_) => {
                self.lists.pop();
                out.block();
            }
            TagEnd::Strikethrough if !out.color => {
                self.styles.pop();
                out.line.push("~~", &[]);
            }
            TagEnd::TableHead | TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                self.styles.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                self.styles.pop();
                let (start, target) = self.links.pop()?;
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
        }
        Some(())
    }
}

fn render_document(source: &str, width: usize, color: bool) -> Option<String> {
    let mut out = Writer {
        width,
        color,
        ..Writer::default()
    };
    let mut markup = Markup {
        budget: 64 << 10,
        ..Markup::default()
    };
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
    let mut events = Parser::new_ext(source, options).into_offset_iter();
    let mut last_cell = 0;
    while let Some((event, range)) = events.next() {
        if markup.margins.len() + markup.styles.len() > 24 || out.available() < 3 {
            return None;
        }
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                out.block();
                let language = match &kind {
                    CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or(""),
                    CodeBlockKind::Indented => "",
                };
                let mut code = String::new();
                for (event, _) in events.by_ref() {
                    if let Event::Text(text) = event {
                        code.push_str(&text);
                    } else {
                        break;
                    }
                }
                out.code(&code, language);
                out.block();
            }
            Event::Start(tag) => markup.open(tag, &mut out)?,
            Event::End(tag) => {
                // GFM discards cells past the header width. Show the source
                // if the parser left any content at the end of a body row.
                if tag == TagEnd::TableCell {
                    last_cell = range.end;
                } else if tag == TagEnd::TableRow
                    && source
                        .get(last_cell..range.end)?
                        .contains(|ch: char| ch != '|' && !ch.is_whitespace())
                {
                    return None;
                }
                markup.close(tag, &mut out)?;
            }
            Event::Text(text) | Event::InlineHtml(text) => out.line.push(&text, &markup.styles),
            Event::Code(text) => {
                markup.styles.push("36");
                out.line.push(&text, &markup.styles);
                markup.styles.pop();
            }
            Event::Html(html) => {
                for line in html.lines() {
                    out.line.push(line, &markup.styles);
                    out.flush();
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                // keep a label with its target, and a table cell in its row.
                if markup.links.is_empty() && markup.table.is_none() {
                    out.flush();
                } else {
                    out.line.push(" ", &markup.styles);
                }
            }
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
                out.line.push(if done { "[x] " } else { "[ ] " }, &["36"]);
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
    fn plain_segments_are_borrowed_even_with_color_enabled() {
        let mut line = Line::default();
        line.push("before", &[]);
        line.push("bold", &["1"]);
        line.push("after", &[]);
        assert!(matches!(line.paint(0..6, true), Cow::Borrowed("before")));
        assert!(matches!(line.paint(10..15, true), Cow::Borrowed("after")));
        assert_eq!(line.paint(5..11, true), "e\x1b[1mbold\x1b[0ma");
    }

    #[test]
    fn separate_answers_and_commands_keep_their_line_breaks() {
        assert_eq!(render("Text\nNewcomer", 40, false), "  Text\n  Newcomer");
        assert_eq!(
            render("`cargo fmt`\n`cargo test`  \n**done**", 40, false),
            "  cargo fmt\n  cargo test\n  done"
        );
        assert_eq!(
            render("- **one\ntwo**", 40, true),
            "  \x1b[2m• \x1b[0m\x1b[1mone\x1b[0m\n    \x1b[1mtwo\x1b[0m"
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
        let literal = render(&references, 80, true);
        assert!(literal.lines().all(|line| line.width() < 80));
        assert_eq!(
            literal.lines().map(|l| &l[2..]).collect::<String>(),
            references.replace('\n', "")
        );
    }
}
