//! A plain-text rendering of rows, for humans and golden tests: one line
//! per row, indented by depth, with a fold marker (`v` open by default,
//! `>` closed by default, blank when the row does not fold), a short kind
//! tag, and the row's text. It shows the row's content, not its id or
//! revision.
//!
//! ```text
//! v [turn] Turn 2  running  "run the tests"
//!   > [group] 3 commands  cargo check; cargo test  4.2s
//!       [tool] Ran cargo check  1.2s
//! ```

use std::fmt::Write as _;

use super::model::{
    BlockKind, CaseStatus, Decision, DiffKind, Fold, LinkTarget, OutputKind, QuestionState, Role,
    Row, RowBody, SpanStyle, StepStatus, TextBlock, ThinkingState, ToolState, TurnState,
};
use crate::tree::Tree;

/// Renders `rows`, one line each, into `out`.
pub fn dump(rows: &Tree<Row>, out: &mut String) {
    for row in rows {
        line(row, out);
        out.push('\n');
    }
}

fn line(row: &Row, out: &mut String) {
    for _ in 0..row.depth {
        out.push_str("  ");
    }
    out.push(match row.fold {
        Fold::None => ' ',
        Fold::Open => 'v',
        Fold::Closed => '>',
    });
    out.push(' ');
    body(&row.body, out);
}

fn state(state: TurnState) -> &'static str {
    match state {
        TurnState::Running => "running",
        TurnState::Done => "done",
        TurnState::Failed => "failed",
        TurnState::Interrupted => "interrupted",
    }
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n")
}

/// The text of a block with its spans written as Markdown marks.
fn marked(block: &TextBlock) -> String {
    let text = &*block.text;
    let mut marks: Vec<(usize, bool, String)> = Vec::new();
    for span in block.spans.iter() {
        let (open, close) = marks_of(span.style, span.link.as_deref(), span.target.as_deref());
        marks.push((span.range.start as usize, true, open));
        marks.push((span.range.end as usize, false, close));
    }
    // closes before opens at one place, so adjacent spans do not nest.
    marks.sort_by_key(|(at, open, _)| (*at, *open));
    let mut out = String::new();
    let mut at = 0;
    for (place, _, mark) in marks {
        if place > at && text.is_char_boundary(place) {
            out.push_str(&escape(&text[at..place]));
            at = place;
        }
        out.push_str(&mark);
    }
    out.push_str(&escape(&text[at..]));
    out
}

fn marks_of(style: SpanStyle, link: Option<&str>, target: Option<&LinkTarget>) -> (String, String) {
    let (mut open, mut close) = (String::new(), String::new());
    for (bit, mark) in [
        (SpanStyle::BOLD, "**"),
        (SpanStyle::ITALIC, "*"),
        (SpanStyle::STRIKE, "~~"),
        (SpanStyle::CODE, "`"),
    ] {
        if style.has(bit) {
            open.push_str(mark);
            close.insert_str(0, mark);
        }
    }
    if style.has(SpanStyle::LINK) {
        open.insert(0, '[');
        let _ = write!(close, "]({})", link.unwrap_or_default());
        match target {
            Some(LinkTarget::File {
                path,
                line,
                end_line,
            }) => {
                let _ = write!(close, "{{file {path}:{line}-{end_line}}}");
            }
            Some(LinkTarget::Session { id }) => {
                let _ = write!(close, "{{session {id}}}");
            }
            Some(LinkTarget::Shell { id, row }) => {
                let _ = write!(
                    close,
                    "{{shell {id}{}}}",
                    if row.is_some() { " row" } else { "" }
                );
            }
            None => {}
        }
    }
    (open, close)
}

fn text_block(block: &TextBlock, out: &mut String) {
    let role = match block.role {
        Role::User => "user",
        Role::Answer => "ans",
        Role::Thinking => "think",
        Role::Note => "note",
    };
    let _ = write!(out, "[{role}");
    match &block.kind {
        BlockKind::Paragraph => out.push_str(" p"),
        BlockKind::Heading(level) => {
            let _ = write!(out, " h{level}");
        }
        BlockKind::Code { lang, first_line } => {
            let _ = write!(out, " code {lang}:{first_line}");
        }
        BlockKind::ListItem {
            ordered,
            task,
            level,
        } => {
            let _ = write!(out, " li{level}");
            match ordered {
                Some(n) => {
                    let _ = write!(out, " {n}.");
                }
                None => out.push_str(" -"),
            }
            match task {
                Some(true) => out.push_str(" [x]"),
                Some(false) => out.push_str(" [ ]"),
                None => {}
            }
        }
        BlockKind::Quote { level } => {
            let _ = write!(out, " quote{level}");
        }
        BlockKind::TableRow {
            header,
            cells,
            aligns,
            shape,
        } => {
            let _ = write!(out, " {}", if *header { "th" } else { "tr" });
            let aligns: String = aligns
                .iter()
                .map(|a| match a {
                    super::model::Align::None => '-',
                    super::model::Align::Left => 'l',
                    super::model::Align::Center => 'c',
                    super::model::Align::Right => 'r',
                })
                .collect();
            let _ = write!(out, " {aligns} {}", cells.len());
            // the table's shared shape: per column, display columns and
            // characters of the widest cell, then the row count.
            let widths: Vec<String> = shape
                .columns
                .iter()
                .map(|c| format!("{}/{}", c.width, c.chars))
                .collect();
            let _ = write!(out, " w{} x{}", widths.join(","), shape.rows);
        }
        BlockKind::Rule => out.push_str(" hr"),
        BlockKind::Image { url } => {
            let _ = write!(out, " img {url}");
        }
        BlockKind::Diagram { lang } => {
            let _ = write!(out, " diagram {lang}");
        }
    }
    if block.indent > 0 {
        let _ = write!(out, " in{}", block.indent);
    }
    if block.live {
        out.push_str(" live");
    }
    if block.interrupted {
        out.push_str(" interrupted");
    }
    out.push_str("] ");
    if let BlockKind::TableRow { cells, .. } = &block.kind {
        let cells: Vec<&str> = cells
            .iter()
            .map(|r| &block.text[r.start as usize..r.end as usize])
            .collect();
        let _ = write!(out, "{}", escape(&cells.join(" | ")));
    } else {
        out.push_str(&marked(block));
    }
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let more = text.lines().count() > 1;
    format!("{}{}", escape(line), if more { " ..." } else { "" })
}

#[allow(clippy::too_many_lines)] // one arm per kind of row
fn body(body: &RowBody, out: &mut String) {
    match body {
        RowBody::Setup(s) => {
            let state = match s.state {
                super::model::SetupState::Pending => "pending",
                super::model::SetupState::Ready => "ready",
                super::model::SetupState::Failed => "failed",
            };
            let _ = write!(out, "[setup] {} ({}) {state}", s.cwd, s.branch);
            if let Some(sources) = &s.sources {
                let _ = write!(out, "  \"{}\"", sources.text);
            }
            if let Some(error) = &s.error {
                let _ = write!(out, "  {error}");
            }
        }
        RowBody::Turn(t) => {
            let _ = write!(out, "[turn] Turn {}  {}", t.number, state(t.state));
            let _ = write!(out, "  {}", t.start.format("%H:%M:%S"));
            if !t.prompt.is_empty() {
                let _ = write!(out, "  \"{}\"", escape(&t.prompt));
            }
        }
        RowBody::Text(b) => text_block(b, out),
        RowBody::Thinking(t) => {
            let _ = write!(out, "[thought] {}", t.label);
            match t.state {
                ThinkingState::Live => out.push_str(" (live)"),
                ThinkingState::Done | ThinkingState::Interrupted => {}
            }
            if t.truncated {
                out.push_str(" (capture limit reached)");
            }
        }
        RowBody::Tool(t) => {
            let _ = write!(out, "[tool] {} {}", t.verb, t.hint);
            if let Some(ms) = t.duration_ms {
                let _ = write!(out, "  {}", super::tools::duration(ms.cast_signed()));
            }
            if t.added > 0 || t.removed > 0 {
                let _ = write!(out, "  +{} -{}", t.added, t.removed);
            }
            if let Some(lines) = t.output_lines {
                let _ = write!(out, "  {lines} lines");
            }
            if let Some((total, failed)) = t.tests {
                let _ = write!(out, "  {}", super::tools::count_tests(total, failed));
            }
            if let Some(process) = t.process {
                let _ = write!(out, "  [{}]", process.label());
            }
            match t.state {
                ToolState::Running => out.push_str("  (running)"),
                ToolState::Background => out.push_str("  (background)"),
                ToolState::Done => {}
                ToolState::Failed | ToolState::Interrupted | ToolState::Skipped => {
                    let name = format!("{:?}", t.state).to_lowercase();
                    let _ = write!(out, "  ({name}");
                    if let Some(reason) = &t.reason {
                        let _ = write!(out, ": {reason}");
                    }
                    out.push(')');
                }
            }
        }
        RowBody::Output(o) => match o.kind {
            OutputKind::Truncated => {
                let _ = write!(out, "[out] {} characters remain", o.remaining);
            }
            OutputKind::Omitted => out.push_str("[out] earlier output omitted"),
            kind => {
                let tag = match kind {
                    OutputKind::Command => "cmd",
                    OutputKind::Terminal => "term",
                    _ => "out",
                };
                let _ = write!(out, "[{tag} {}+{}", o.first_line, o.lines);
                if o.preview {
                    out.push_str(" preview");
                }
                if o.more {
                    out.push_str(" more");
                }
                if o.remaining > 0 {
                    let _ = write!(out, " {} bytes hidden", o.remaining);
                }
                let _ = write!(out, "] {}", first_line(o.text()));
            }
        },
        RowBody::Diff(d) => {
            let (mut added, mut removed) = (0, 0);
            for line in d.lines.iter() {
                match line.kind {
                    DiffKind::Added => added += 1,
                    DiffKind::Removed => removed += 1,
                    _ => {}
                }
            }
            let _ = write!(out, "[diff] {} lines +{added} -{removed}", d.lines.len());
            if d.more {
                out.push_str(" more");
            }
            if d.hidden > 0 {
                let _ = write!(out, " folds {}", d.hidden);
            }
            if !d.marks.is_empty() {
                let _ = write!(out, " words {}", d.marks.len());
            }
            for line in d.lines.iter().take(4) {
                let mark = match line.kind {
                    DiffKind::Context => ' ',
                    DiffKind::Added => '+',
                    DiffKind::Removed => '-',
                    DiffKind::Hunk => '@',
                };
                let _ = write!(
                    out,
                    "  {}/{}{mark}{}",
                    line.old,
                    line.new,
                    escape(d.line_text(line))
                );
            }
            if d.omitted > 0 {
                let _ = write!(out, "  ({} more lines omitted)", d.omitted);
            }
        }
        RowBody::Group(g) => {
            let _ = write!(out, "[group] {}", g.label);
            if g.calls > 0 && g.thoughts > 0 {
                let _ = write!(
                    out,
                    "  {}",
                    super::tools::plural(g.thoughts, "thought", "thoughts")
                );
            }
            if let Some(preview) = &g.preview {
                let _ = write!(out, "  {preview}");
            } else if !g.tally.is_empty() {
                let _ = write!(out, "  {}", g.tally);
            }
            if g.failed > 0 {
                let _ = write!(
                    out,
                    "  {} failed",
                    super::tools::plural(g.failed, "call", "calls")
                );
            }
            if g.added > 0 || g.removed > 0 {
                let _ = write!(out, "  +{} -{}", g.added, g.removed);
            }
            if let Some(ms) = g.elapsed_ms {
                let _ = write!(out, "  {}", super::tools::duration(ms.cast_signed()));
            }
            if g.running {
                out.push_str("  (running)");
            }
        }
        RowBody::Approval(a) => {
            let decision = match a.decision {
                Decision::Pending => "pending",
                Decision::Approved => "approved",
                Decision::Denied => "denied",
            };
            let _ = write!(
                out,
                "[approval] {}: {}  {decision}",
                a.tool,
                first_line(&a.effect)
            );
            if !a.reason.is_empty() {
                let _ = write!(out, "  \"{}\"", a.reason);
            }
            // the call the approval names, the tool row that is its call
            // (when there is one), and the whole of what it does.
            let _ = write!(
                out,
                "  call {}{}",
                a.call_id,
                if a.call.is_some() { " (row)" } else { "" }
            );
            if !a.subject.is_empty() {
                let _ = write!(out, "  subject {}", escape(&a.subject));
            }
            if a.required {
                out.push_str("  (required)");
            }
        }
        RowBody::Question(q) => {
            let state = match q.state {
                QuestionState::Pending => "pending",
                QuestionState::Answered => "answered",
                QuestionState::Withdrawn => "withdrawn",
            };
            let _ = write!(out, "[question] {state}  call {}", q.call_id);
            for query in &q.queries {
                let options: Vec<String> = query
                    .options
                    .iter()
                    .map(|o| {
                        format!(
                            "{}{}{}",
                            if o.chosen { "*" } else { "" },
                            o.title,
                            if o.recommended { " (recommended)" } else { "" }
                        )
                    })
                    .collect();
                let _ = write!(
                    out,
                    "  {} [{}]",
                    escape(&query.question),
                    options.join(", ")
                );
                if !query.answer.is_empty() {
                    let _ = write!(out, " -> {}", escape(&query.answer));
                }
            }
            if !q.reason.is_empty() {
                let _ = write!(out, "  ({})", q.reason);
            }
        }
        RowBody::AsyncQuestion(q) => {
            let _ = write!(out, "[async question] {:?}  id {}", q.status, q.id);
            for query in &q.queries {
                let _ = write!(
                    out,
                    "  {} = {}",
                    escape(&query.question),
                    escape(&query.answer)
                );
            }
            if let Some(attempt) = &q.attempt {
                let _ = write!(out, "  attempt {attempt}");
            }
        }
        RowBody::Plan(p) => {
            let _ = write!(out, "[plan] {} {}/{}", p.title, p.done, p.steps.len());
            for step in &p.steps {
                let mark = match step.status {
                    StepStatus::Pending => ' ',
                    StepStatus::InProgress => '~',
                    StepStatus::Done => 'x',
                };
                let _ = write!(out, "  [{mark}] {}", step.text);
            }
        }
        RowBody::Tests(t) => {
            let _ = write!(out, "[tests] {}  ({})", t.label, t.runner);
        }
        RowBody::TestFile(f) => {
            let _ = write!(out, "[test-file] {}  {}", f.name, f.summary);
        }
        RowBody::TestCase(c) => {
            let status = match c.status {
                CaseStatus::Pass => "pass",
                CaseStatus::Fail => "fail",
                CaseStatus::Skip => "skip",
            };
            let _ = write!(out, "[test] {status} {}", c.name);
            if let Some(ms) = c.duration_ms {
                let _ = write!(out, "  {ms}ms");
            }
            if !c.location.is_empty() {
                let _ = write!(out, "  {}", c.location);
            }
            if !c.message.is_empty() {
                let _ = write!(out, "  {}", first_line(&c.message));
            }
        }
        RowBody::Child(c) => {
            let _ = write!(out, "[child] {}", c.key);
            if !c.machine.is_empty() {
                let _ = write!(out, "@{}", c.machine);
            }
            let _ = write!(out, "  {}  {}", c.status, c.task);
        }
        RowBody::Originals(o) => {
            let _ = write!(out, "[originals] {} observations", o.count);
            if o.hidden > 0 {
                let _ = write!(out, " ({} oldest not shown)", o.hidden);
            }
        }
        RowBody::Attachments(a) => {
            out.push_str("[attachments]");
            for item in a.items.iter() {
                let _ = write!(out, "  {} {} {}B", item.name, item.mime, item.size);
                if item.width > 0 || item.height > 0 {
                    let _ = write!(out, " {}x{}", item.width, item.height);
                }
                let _ = write!(out, " blob:{}", item.blob.get(..12).unwrap_or(&item.blob));
            }
        }
        RowBody::Memory(memory) => {
            let _ = write!(out, "[memory] {}", memory.label);
            if let Some(available) = &memory.available {
                let _ = write!(out, "  {available}");
            }
        }
        RowBody::MemoryFact(fact) => {
            let level = if fact.range.start == 0 {
                &*fact.level
            } else {
                "continued"
            };
            let _ = write!(out, "[memory fact] {level}: {}", escape(fact.text()));
        }
        RowBody::Note(n) => {
            let _ = write!(out, "[note {:?}] {}", n.kind, escape(&n.text));
            if !n.detail.is_empty() {
                let _ = write!(out, "  {}", first_line(&n.detail));
            }
        }
        RowBody::TurnEnd(e) => {
            let _ = write!(out, "[end] {}  ", state(e.state));
            if let Some(connection) = &e.missing_key {
                let _ = write!(out, "No API key for connection {connection}");
            } else {
                out.push_str(&e.label);
            }
            let _ = write!(
                out,
                "  {} in / {} out",
                super::tools::tokens(e.input_tokens),
                super::tools::tokens(e.output_tokens)
            );
            if let Some(cost) = e.cost_usd.and_then(super::tools::cost) {
                let _ = write!(out, "  {cost}");
            }
            if let Some(error) = &e.error {
                let _ = write!(out, "  error: {}", escape(error));
            }
            for file in e.edited.iter() {
                let _ = write!(out, "  {} +{} -{}", file.shown, file.added, file.removed);
            }
        }
    }
}
