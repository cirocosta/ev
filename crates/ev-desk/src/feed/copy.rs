//! Whole-block clipboard actions and ordering for copies in the feed.

use ev_draw::geom::{Point, Rect};
use ev_live::row::model::BlockKind;
use ev_live::{Row, RowBody, RowId, SessionKey, Tree};
use ev_ui::surface::{Prepare, RowList, Surface, SurfaceHit};
use ev_ui::{Align, Id, Sizing, Style, Ui};

use crate::chrome::controls::{IconButton, icon_button};
use crate::feed::hit::Hit;
use crate::icons::{FloatMarks, Icon};
use crate::theme::{height, space};

pub(super) const CODE_ACTION_SIZE: f32 = height::INLINE;
pub(super) const CODE_ACTION_INSET: f32 = space::S4;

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

    pub(crate) fn latest(self) -> Option<(usize, FeedCopy)> {
        self.0
    }
}

struct CodeHeader {
    id: u64,
    index: usize,
    local: Rect,
    action_right: f32,
    declared: Option<Rect>,
}

impl CodeHeader {
    /// The header's float rectangle relative to the surface, when fully visible.
    fn position(&self, row: Rect, area: Rect) -> Option<Rect> {
        let mut x = row.x - area.x + self.action_right - CODE_ACTION_INSET - CODE_ACTION_SIZE;
        if x + CODE_ACTION_SIZE > area.w && row.w > area.w {
            // keep the button inside the live pane when the held header is cut off.
            x -= row.w - area.w;
        }
        let y = row.y - area.y + self.local.y + CODE_ACTION_INSET;
        (x >= 0.0
            && y >= 0.0
            && x + CODE_ACTION_SIZE <= area.w
            && y + CODE_ACTION_SIZE <= area.h
            && row.h >= self.local.y + CODE_ACTION_INSET + CODE_ACTION_SIZE)
            .then_some(Rect::new(x, y, CODE_ACTION_SIZE, CODE_ACTION_SIZE))
    }
}

/// Tracks header positions from the chunks that actually painted.
#[derive(Default)]
pub(crate) struct CodeHeaders(Vec<CodeHeader>);

impl CodeHeaders {
    pub(crate) fn track<L: RowList, P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &Surface<L, P>,
        area: Rect,
    ) -> bool {
        let visible = surface.shown_rows().filter_map(|shown| {
            let chunk = shown.chunk?;
            let local = chunk.hit_rect(CODE_HEADER)?;
            let header = CodeHeader {
                id: shown.id,
                index: shown.index,
                local,
                action_right: chunk
                    .hit_rect(Hit::Source.id())
                    .map_or(local.x + local.w, |r| r.x),
                declared: None,
            };
            let position = header.position(shown.rect, area);
            Some((header, position))
        });
        let mut count = 0;
        let mut changed = false;
        for (mut header, position) in visible {
            if let Some(previous) = self.0.get_mut(count) {
                changed |= previous.id != header.id
                    || previous.local != header.local
                    || previous.action_right.to_bits() != header.action_right.to_bits()
                    || previous.declared != position;
                if previous.id == header.id {
                    header.declared = previous.declared;
                }
                *previous = header;
            } else {
                self.0.push(header);
                changed = true;
            }
            count += 1;
        }
        changed |= self.0.len() != count;
        self.0.truncate(count);
        changed
    }

    pub(crate) fn declare<L: RowList, P: Prepare<Row = L::Row>>(
        &mut self,
        ui: &mut Ui,
        marks: &mut FloatMarks,
        surface: &Surface<L, P>,
        feed: Id,
        is_code: impl Fn(usize, u64) -> bool,
    ) -> Option<(usize, usize)> {
        let area = ui.rect(feed)?;
        let mut copy_at: Option<(usize, usize)> = None;
        for header in &mut self.0 {
            let id = header.id;
            header.declared = None;
            if surface.row_content_top(id).is_none() {
                continue;
            }
            let Some((at, row_rect)) = surface.row_index(id).zip(surface.row_rect(id)) else {
                continue;
            };
            if !is_code(at, id) {
                continue;
            }
            let Some(rect) = header.position(row_rect, area) else {
                continue;
            };
            header.declared = Some(rect);
            let anchor = ev_ui::Anchor::Inside {
                id: feed,
                x: Align::Start,
                y: Align::Start,
                offset: Point::new(rect.x, rect.y),
            };
            let style = Style::row().size(Sizing::Fixed(rect.w), Sizing::Fixed(rect.h));
            let clip = Rect::new(
                row_rect.x + header.local.x,
                row_rect.y + header.local.y,
                header.local.w,
                header.local.h,
            )
            .intersect(area);
            let hover = ui.input().pointer.is_some_and(|point| clip.contains(point));
            let float = Id::new("code-copy").with(id);
            let full = ui.scoped(float);
            ui.floating_control(float, anchor, feed, &style, |ui| {
                let control = Id::new("copy");
                let first_mark = marks.marks().len();
                let clicked = icon_button(
                    ui,
                    marks.marks(),
                    control,
                    "Copy code",
                    Icon::Copy,
                    IconButton::INLINE,
                );
                let keyboard = ui.focus_visible() && ui.focused() == Some(ui.scoped(control));
                if !hover && !keyboard {
                    marks.marks().truncate(first_mark);
                }
                if clicked
                    && let Some(order) = ui.last_click_order(ui.scoped(control))
                    && copy_at.is_none_or(|(last, _)| order > last)
                    && surface.hit_is_current(&SurfaceHit {
                        index: header.index,
                        id,
                        present: true,
                        hit: Some(CODE_HEADER),
                        local: Point::default(),
                    })
                {
                    copy_at = Some((order, at));
                }
            });
            marks.seal(full);
        }
        copy_at
    }
}

/// The reserved position of the live control in a prepared code chunk.
pub(crate) const CODE_HEADER: u64 = 1;

/// The first row of a fenced block eligible for a prepared Copy code action.
pub(crate) fn code_head(body: &RowBody) -> bool {
    matches!(body, RowBody::Text(t)
        if matches!(&t.kind, BlockKind::Code { first_line: 1, .. } | BlockKind::Diagram { .. }))
}

/// The logical code payload, with one LF at each render-chunk seam.
pub(crate) fn code_text(rows: &Tree<Row>, at: usize) -> Option<String> {
    let head = rows.get(at)?;
    if !code_head(&head.body) {
        return None;
    }
    let RowBody::Text(first) = &*head.body else {
        return None;
    };
    if matches!(first.kind, BlockKind::Diagram { .. }) {
        return Some(first.text.to_string());
    }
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
        RowBody::AsyncQuestion(q) => q
            .queries
            .iter()
            .map(|query| query.question.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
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
        RowBody::MemoryFact(fact) => fact.text().to_owned(),
        RowBody::Setup(setup) => match &setup.sources {
            Some(line) => [&*line.text, setup.error.as_deref().unwrap_or(&line.detail)]
                .join("\n")
                .trim_end()
                .to_owned(),
            None => setup.cwd.to_string(),
        },
        RowBody::Originals(_) => "Original observations".to_owned(),
        RowBody::Attachments(row) => row
            .items
            .iter()
            .map(|item| item.name.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
