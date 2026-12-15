//! Markdown preview policy. Parser events retain the containers the feed's
//! row model flattens.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// The Mermaid budgets of a file preview, independent of feed diagrams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_mermaid_diagrams: usize,
    pub max_mermaid_bytes: usize,
    pub max_mermaid_marks: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_mermaid_diagrams: 500,
            max_mermaid_bytes: 16 * 1024,
            max_mermaid_marks: 768,
        }
    }
}

impl Limits {
    pub(super) fn problem(self, source: &str) -> Option<String> {
        if source.len() > self.max_mermaid_bytes {
            return Some(format!(
                "diagram exceeds {} bytes; showing source",
                self.max_mermaid_bytes
            ));
        }
        let marks = source
            .chars()
            .filter(|c| matches!(c, '\n' | ';' | '-' | '[' | '(' | '{'));
        if marks.take(self.max_mermaid_marks.saturating_add(1)).count() > self.max_mermaid_marks {
            return Some(format!(
                "diagram exceeds {} structural marks; showing source",
                self.max_mermaid_marks
            ));
        }
        None
    }
}

/// The bounded source shown by a preview, including accepted diagrams.
pub fn diagram_source(source: &str) -> &str {
    let source = &source[..source.floor_char_boundary(8 * 1024)];
    let end = source
        .match_indices('\n')
        .nth(127)
        .filter(|(at, _)| at + 1 < source.len())
        .map_or(source.len(), |(at, _)| at);
    &source[..end]
}

pub const SOURCE_NOTICE: &str = "Source excerpt. Use Edit for the complete diagram.";
const COMPLEX: &str = "a Markdown block exceeds preview complexity limits";
pub(super) const MAX_ROW: usize = 16 * 1024;
const MAX_COLUMNS: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct Budget {
    bytes: usize,
    size_label: &'static str,
    lines: usize,
    items: usize,
    container: usize,
}

impl Budget {
    pub(super) const FILE: Self = Self {
        bytes: ev_protocol::MAX_FILE_BYTES,
        size_label: "2.5 MiB",
        lines: 40_000,
        items: 1280,
        container: 160 * 1024,
    };

    // PR conversations lay out whole bodies rather than virtualizing rows.
    pub(super) const REVIEW: Self = Self {
        bytes: 256 * 1024,
        size_label: "256 KiB",
        lines: 4000,
        items: 128,
        container: MAX_ROW,
    };
}

#[cfg(test)]
mod tests;

#[derive(Default)]
struct Frame {
    size: usize,
    completed: usize,
    count: usize,
    end: Option<TagEnd>,
    source: Option<String>,
    diagram: bool,
    block: bool,
    span: bool,
}

impl Frame {
    fn finish(mut self, end: TagEnd, budget: Budget) -> Result<usize, String> {
        match end {
            TagEnd::List(_) if self.count > budget.items => {
                return Err(format!("list exceeds {} items", budget.items));
            }
            TagEnd::Table if self.count > budget.items => return Err(table_limit(budget)),
            _ => {}
        }
        if self.span && self.size > 0 {
            self.size += 16;
        }
        if let Some(source) = self.source {
            let source = source.strip_suffix('\n').unwrap_or(&source);
            self.size = if self.diagram {
                diagram_source(source).len()
            } else {
                source.len()
            };
        }
        let limit = match end {
            TagEnd::List(_) | TagEnd::Table | TagEnd::BlockQuote(_) => budget.container,
            // tight list items and table rows have no paragraph frame of their own
            TagEnd::Item | TagEnd::TableHead | TagEnd::TableRow => MAX_ROW,
            _ if self.block => MAX_ROW,
            _ => return Ok(self.completed + self.size),
        };
        if self.size > limit {
            return Err(COMPLEX.into());
        }
        Ok(self.completed + self.size)
    }
}

fn table_limit(budget: Budget) -> String {
    format!(
        "table exceeds {} rows or {MAX_COLUMNS} columns",
        budget.items
    )
}

/// Images split a paragraph into separate blocks in the pinned renderer.
/// Close and reopen inline spans at that split, retaining enclosing totals.
fn flush_inline(frames: &mut [Frame]) -> Result<Option<usize>, String> {
    let Some(at) = frames
        .iter()
        .rposition(|f| matches!(f.end, Some(TagEnd::Paragraph | TagEnd::Item)))
    else {
        return Ok(None);
    };
    let mut size = 0;
    for frame in frames[at..].iter_mut().rev() {
        size += std::mem::take(&mut frame.size);
        if frame.span && size > 0 {
            size += 16;
        }
    }
    if size > MAX_ROW {
        return Err(COMPLEX.into());
    }
    frames[at].completed += size;
    Ok(Some(at))
}

fn start(
    tag: Tag<'_>,
    frames: &mut [Frame],
    diagrams: &mut usize,
    limits: Limits,
    budget: Budget,
) -> Result<Frame, String> {
    let in_image = frames.iter().any(|f| f.end == Some(TagEnd::Image));
    let text_image = in_image
        || frames
            .iter()
            .any(|f| matches!(f.end, Some(TagEnd::Heading(_) | TagEnd::Table)));
    let mut frame = Frame {
        end: Some(tag.to_end()),
        block: matches!(
            tag,
            Tag::Paragraph
                | Tag::Heading { .. }
                | Tag::CodeBlock(_)
                | Tag::BlockQuote(_)
                | Tag::List(_)
                | Tag::Table(_)
                | Tag::HtmlBlock
        ) || (matches!(tag, Tag::Image { .. }) && !text_image),
        span: !in_image
            && matches!(
                tag,
                Tag::Strong | Tag::Emphasis | Tag::Strikethrough | Tag::Link { .. }
            ),
        ..Frame::default()
    };
    if matches!(
        tag,
        Tag::List(_) | Tag::BlockQuote(_) | Tag::CodeBlock(_) | Tag::Heading { .. } | Tag::Table(_)
    ) || (matches!(tag, Tag::Image { .. }) && !text_image)
    {
        flush_inline(frames)?;
    }
    match tag {
        Tag::CodeBlock(kind) => {
            frame.diagram = matches!(kind, CodeBlockKind::Fenced(info) if info.split_whitespace().next().is_some_and(|s| s.eq_ignore_ascii_case("mermaid")));
            if frame.diagram {
                *diagrams += 1;
                if *diagrams > limits.max_mermaid_diagrams {
                    return Err(format!(
                        "more than {} Mermaid diagram{}",
                        limits.max_mermaid_diagrams,
                        if limits.max_mermaid_diagrams == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ));
                }
            }
            frame.source = Some(String::new());
        }
        Tag::Table(aligns) if aligns.len() > MAX_COLUMNS => return Err(table_limit(budget)),
        Tag::Image { dest_url, .. } if !text_image => frame.size = dest_url.len(),
        Tag::Link { dest_url, .. }
            if dest_url.starts_with("ev:") && !dest_url.starts_with("ev:ref/") =>
        {
            frame.span = false;
        }
        _ => {}
    }
    Ok(frame)
}

/// Counts the original blocks before the feed flattens containers into
/// rows. Keep both the aggregate container cost and individual rows bounded.
pub(super) fn check(source: &str, limits: Limits, budget: Budget) -> Result<(), String> {
    if source.len() > budget.bytes {
        return Err(format!("document exceeds {}", budget.size_label));
    }
    if source.lines().count() > budget.lines {
        return Err(format!("document exceeds {} lines", budget.lines));
    }
    let body = super::split_front(source).map_or(source, |(_, at)| &source[at..]);
    for line in body.lines() {
        let mut indent = 0;
        let mut quotes = 0;
        for c in line.chars().take_while(|c| c.is_whitespace() || *c == '>') {
            if c == '>' {
                quotes += 1;
            } else {
                indent += if c == '\t' { 4 } else { 1 };
            }
        }
        if quotes > 32 || indent > 64 {
            return Err("nesting exceeds preview limits".into());
        }
    }
    events(body, limits, budget)
}

fn events(source: &str, limits: Limits, budget: Budget) -> Result<(), String> {
    let mut frames: Vec<Frame> = Vec::new();
    let mut diagrams = 0;
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    for event in Parser::new_ext(source, options) {
        match event {
            Event::Start(tag) => {
                if frames.len() >= 32 {
                    return Err("nesting exceeds 32 levels".into());
                }
                let frame = start(tag, &mut frames, &mut diagrams, limits, budget)?;
                frames.push(frame);
            }
            Event::End(end) => {
                let Some(frame) = frames.pop() else {
                    continue;
                };
                let separate_image = end == TagEnd::Image && frame.block;
                let block = frame.block;
                let size = frame.finish(end, budget)?;
                if separate_image
                    && let Some(at) = frames
                        .iter()
                        .rposition(|f| matches!(f.end, Some(TagEnd::Paragraph | TagEnd::Item)))
                {
                    frames[at].completed += size;
                    continue;
                }
                if let Some(parent) = frames.last_mut() {
                    if block && parent.end == Some(TagEnd::Item) {
                        parent.completed += size;
                    } else {
                        parent.size += size;
                    }
                    if matches!(end, TagEnd::Item | TagEnd::TableRow) {
                        parent.count += 1;
                    }
                    if end == TagEnd::Item {
                        parent.size += 1;
                    }
                }
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                if let Some(frame) = frames.last_mut() {
                    if let Some(source) = frame.source.as_mut() {
                        source.push_str(&text);
                    } else {
                        frame.size += text.len();
                    }
                }
            }
            Event::Code(text) => {
                let style = !frames.iter().any(|f| f.end == Some(TagEnd::Image));
                if let Some(frame) = frames.last_mut() {
                    frame.size += text.len() + if style { 16 } else { 0 };
                }
            }
            Event::SoftBreak | Event::HardBreak | Event::Rule => {
                if let Some(frame) = frames.last_mut() {
                    frame.size += 1;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
