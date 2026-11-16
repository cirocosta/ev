//! The text of a row, for copying. Cmd-C with the feed focused copies the
//! hovered row's text; selecting text across rows is a later task.

use ev_live::RowBody;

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
