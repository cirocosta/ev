//! The text of a row, for copying. Cmd-C with the feed focused copies the
//! hovered row's text; selecting text across rows is a later task.

use ev_live::row::model::BlockKind;
use ev_live::{Row, RowBody, RowId, SessionKey, Tree};

pub(crate) enum FeedCopy {
    Text(String),
    Shell { key: SessionKey, row: RowId },
}

/// The latest clipboard request across the feeds in this frame.
#[derive(Default)]
pub(crate) struct FeedClipboard(Option<(usize, FeedCopy)>);

impl FeedClipboard {
    pub(crate) fn offer(&mut self, order: usize, copy: FeedCopy) {
        if self.0.as_ref().is_none_or(|(latest, _)| order > *latest) {
            self.0 = Some((order, copy));
        }
    }

    pub(crate) fn latest(self) -> Option<FeedCopy> {
        self.0.map(|(_, copy)| copy)
    }
}

/// The reserved position of the live control in a prepared code chunk.
pub(super) const CODE_HEADER: u64 = 1;

/// The first row of a fenced code block that uses the ordinary code painter.
pub(super) fn code_head(body: &RowBody) -> bool {
    matches!(body, RowBody::Text(t)
        if matches!(&t.kind, BlockKind::Code { lang, first_line: 1 }
            if !lang.eq_ignore_ascii_case("svg")))
}

/// The logical code payload, with one LF at each render-chunk seam.
pub(super) fn code_text(rows: &Tree<Row>, at: usize) -> Option<String> {
    let head = rows.get(at)?;
    if !code_head(&head.body) {
        return None;
    }
    let RowBody::Text(first) = &*head.body else {
        return None;
    };
    let BlockKind::Code { lang, .. } = &first.kind else {
        return None;
    };
    let mut text = first.text.to_string();
    for row in rows.range(at + 1..rows.len()) {
        let RowBody::Text(next) = &*row.body else {
            break;
        };
        if next.role != first.role
            || next.indent != first.indent
            || row.depth != head.depth
            || !matches!(&next.kind, BlockKind::Code { lang: next_lang, first_line }
                if *first_line > 1 && next_lang == lang)
        {
            break;
        }
        text.push('\n');
        text.push_str(&next.text);
    }
    Some(text)
}

/// What copying `body` puts on the clipboard: the Markdown source of a
/// block, the command or output of a call, the lines of a diff.
pub fn row_text(body: &RowBody) -> String {
    match body {
        RowBody::Text(block) => block.text.to_string(),
        RowBody::Tool(line) => format!("{} {}", line.verb, line.hint),
        RowBody::Output(chunk) => chunk.text().to_owned(),
        RowBody::Diff(chunk) => chunk
            .lines
            .iter()
            .map(|line| chunk.line_text(line))
            .collect::<Vec<_>>()
            .join("\n"),
        RowBody::Turn(head) => head.prompt.to_string(),
        RowBody::TurnEnd(end) => end.missing_key.as_deref().map_or_else(
            || end.label.to_string(),
            |connection| format!("No API key for connection {connection}"),
        ),
        RowBody::Group(head) => head.label.to_string(),
        RowBody::Note(note) => {
            if note.detail.is_empty() {
                note.text.to_string()
            } else {
                format!("{}\n{}", note.text, note.detail)
            }
        }
        RowBody::Thinking(head) => head.label.to_string(),
        RowBody::Child(child) => child.task.to_string(),
        RowBody::Approval(a) => format!("{}: {}", a.tool, a.effect),
        RowBody::Question(q) => q
            .queries
            .iter()
            .map(|query| query.question.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        RowBody::Plan(plan) => plan
            .steps
            .iter()
            .map(|step| step.text.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        RowBody::Tests(head) => head.label.to_string(),
        RowBody::TestFile(file) => file.name.to_string(),
        RowBody::TestCase(case) => case.name.to_string(),
        RowBody::Memory(memory) => memory.label.to_string(),
        RowBody::Setup(setup) => setup.cwd.to_string(),
        RowBody::Originals(_) => "Original observations".to_owned(),
        RowBody::Attachments(row) => row
            .items
            .iter()
            .map(|item| item.name.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
