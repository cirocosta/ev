//! One scroll surface keeps the two sides of a split diff aligned.

use std::{collections::BTreeMap, ops::Range, sync::Arc};

use ev_draw::{
    color::Paint,
    geom::{Point, Rect, Size},
    instance::Instance,
    text::{ShapeCache, TextStyle},
};
use ev_edit::highlight::{Language, highlight_language};
use ev_protocol::git_review::{File, FileStatus, Patch};
use ev_ui::{
    Context, Id, SurfaceView, Ui,
    surface::{Change, Prepare, PrepareCx, Prepared, Row, RowList, Surface},
};

use crate::text::run;
use crate::theme::{Type, role, space};

const GUTTER: f32 = 46.0;
pub(super) const VIEW: Id = Id::new("review-diff");
pub(super) const LINE_HEIGHT: f32 = Type::MONO.line + space::S4;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    number: u64,
    sign: u8,
    language: Option<Language>,
    text: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
    File(Arc<str>),
    Header(Arc<str>),
    Unified(Option<u64>, Option<u64>, Line),
    Split(Option<Line>, Option<Line>),
}

#[derive(Clone)]
pub(super) struct Item {
    id: u64,
    group: Option<usize>,
    content: Content,
}

impl Row for Item {
    fn id(&self) -> u64 {
        self.id
    }

    fn rev(&self) -> u32 {
        1
    }

    fn depth(&self) -> u8 {
        0
    }
}

#[derive(Clone, Default)]
pub(super) struct Rows(Arc<[Item]>);

impl RowList for Rows {
    type Row = Item;

    fn len(&self) -> usize {
        self.0.len()
    }

    fn get(&self, at: usize) -> Option<Item> {
        self.0.get(at).cloned()
    }
}

pub(super) struct Draw(Arc<ShapeCache>);

impl Draw {
    fn ink(
        &self,
        cx: &mut PrepareCx<'_>,
        text: &str,
        color: u8,
        width: Option<f32>,
        x: f32,
    ) -> f32 {
        let style = Type::MONO.style(cx.shaper, color);
        crate::text::put(
            cx,
            &self.0,
            (text, &[run(text, style)]),
            Point::new(x, space::S2),
            width,
        ) + space::S4
    }

    fn number(&self, cx: &mut PrepareCx<'_>, value: Option<u64>, x: f32) {
        if let Some(value) = value {
            self.ink(cx, &format!("{value:>5}"), role::TEXT_2, None, x);
        }
    }

    fn line(&self, cx: &mut PrepareCx<'_>, line: &Line, x: f32, width: f32, group: u8) -> f32 {
        let (sign, color) = match line.sign {
            b'+' => ("+", role::SUCCESS),
            b'-' => ("−", role::DANGER),
            _ => (" ", role::TEXT_2),
        };
        self.ink(cx, sign, color, None, x);
        let style = Type::MONO.style(cx.shaper, role::TEXT);
        let runs = syntax_runs(line, style);
        let height = crate::text::put(
            cx,
            &self.0,
            (&line.text, &runs),
            Point::new(x + space::S12, space::S2),
            Some((width - space::S24).max(space::S8)),
        ) + space::S4;
        cx.builder
            .select_last_text_in(group, 0, Some([x, x + width]));
        height
    }
}

fn syntax_runs(line: &Line, style: TextStyle) -> Vec<ev_draw::text::StyleRun> {
    let text = line.text.as_ref();
    let spans = line
        .language
        .filter(|_| text.len() <= 512)
        .map_or_else(Vec::new, |lang| highlight_language(lang, text));
    let mut runs = Vec::with_capacity(spans.len() * 2 + 1);
    let mut at = 0;
    for span in spans {
        if at < span.range.start {
            runs.push(run(&text[at..span.range.start], style));
        }
        at = span.range.end;
        let ink = TextStyle {
            paint: ev_edit::palette::role_paint(span.role),
            ..style
        };
        runs.push(run(&text[span.range], ink));
    }
    if runs.is_empty() || at < text.len() {
        runs.push(run(&text[at..], style));
    }
    runs
}

fn tint(cx: &mut PrepareCx<'_>, line: Option<&Line>, x: f32, w: f32, h: f32) {
    let color = match line.map(|line| line.sign) {
        Some(b'+') => role::ADDED_BG,
        Some(b'-') => role::REMOVED_BG,
        None => role::FILL_1,
        _ => return,
    };
    cx.builder.back(Instance::quad(
        Rect::new(x, 0.0, w, h),
        Paint::indexed(color),
    ));
}

impl Prepare for Draw {
    type Row = Item;

    fn estimate(&self, _: &Item, _: f32) -> f32 {
        Type::MONO.line + space::S4
    }

    fn prepare(&self, row: &Item, cx: &mut PrepareCx<'_>) -> Prepared {
        let width = cx.width;
        let height = match &row.content {
            Content::File(title) => {
                let h = self.ink(
                    cx,
                    title,
                    role::TEXT,
                    Some((width - space::S24).max(space::S8)),
                    space::S12,
                );
                let height = h + space::S8;
                tint(cx, None, 0.0, width, height);
                cx.builder.back(Instance::quad(
                    Rect::new(0.0, height - 1.0, width, 1.0),
                    Paint::indexed(role::LINE),
                ));
                height
            }
            Content::Header(title) => {
                let h = self.ink(
                    cx,
                    title,
                    role::TEXT_2,
                    Some((width - space::S24).max(space::S8)),
                    space::S12,
                );
                tint(cx, None, 0.0, width, h);
                h
            }
            Content::Unified(old, new, line) => {
                self.number(cx, *old, space::S4);
                self.number(cx, *new, GUTTER);
                let start = GUTTER * 2.0;
                let h = self.line(cx, line, start, width - start, 0);
                tint(cx, Some(line), 0.0, width, h);
                h
            }
            Content::Split(old, new) => {
                let half = width * 0.5;
                let mut h = self.estimate(row, width);
                for (side, x, group) in [(old.as_ref(), 0.0, 0), (new.as_ref(), half, 1)] {
                    if let Some(line) = side {
                        self.number(cx, Some(line.number), x + space::S4);
                        h = h.max(self.line(cx, line, x + GUTTER, half - GUTTER, group));
                    }
                }
                tint(cx, old.as_ref(), 0.0, half, h);
                tint(cx, new.as_ref(), half, half, h);
                cx.builder.back(Instance::quad(
                    Rect::new(half, 0.0, 1.0, h),
                    Paint::indexed(role::LINE),
                ));
                h
            }
        };
        Prepared {
            height,
            chunk: cx.builder.finish(Size::new(width, height), cx.arena),
        }
    }
}

fn copy(
    row: &Item,
    previous: Option<&Item>,
    range: Range<u32>,
    group: u8,
    _: bool,
    out: &mut String,
) -> bool {
    let line = match (&row.content, group) {
        (Content::Unified(_, _, line), 0) => Some(line),
        (Content::Split(old, _), 0) => old.as_ref(),
        (Content::Split(_, new), 1) => new.as_ref(),
        _ => None,
    };
    let Some(line) = line else { return false };
    let start = (range.start as usize).min(line.text.len());
    let end = (range.end as usize).min(line.text.len());
    let Some(selected) = line.text.get(start..end) else {
        return false;
    };
    if previous.is_some() {
        out.push('\n');
    }
    out.push_str(selected);
    true
}

/// Prepare both layouts once on the request task. A format switch only
/// arranges these shared rows and lets the surface reflow visible text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedPatch {
    unified: Vec<Content>,
    split: Vec<Content>,
    pub unreadable: bool,
    pub empty: bool,
}

impl PreparedPatch {
    pub(super) fn new(patch: &Patch) -> Self {
        let mut unified = Vec::new();
        let mut split = Vec::new();
        append(&mut unified, patch, false);
        append(&mut split, patch, true);
        Self {
            unified,
            split,
            unreadable: patch.unreadable_text,
            empty: patch.diff.hunks.is_empty() && patch.diff.more == 0,
        }
    }

    fn content(&self, split: bool) -> &[Content] {
        if split { &self.split } else { &self.unified }
    }
}

struct Group {
    items: Vec<Item>,
    ready: bool,
}

pub(super) struct Diff {
    pub view: SurfaceView<Rows, Draw>,
    rows: Rows,
    groups: Vec<Group>,
    serial: u64,
}

impl Diff {
    pub fn new(cx: &Context) -> Self {
        let mut surface = Surface::new(Arc::new(Draw(Arc::clone(&cx.shapes))), &cx.pool);
        surface.set_rows(Rows::default(), &[]);
        let mut view = SurfaceView::new(VIEW, surface);
        view.set_line_height(LINE_HEIGHT);
        view.enable_selection(Paint::indexed(role::FIND), copy);
        Self {
            view,
            rows: Rows::default(),
            groups: Vec::new(),
            serial: 0,
        }
    }

    fn item(&mut self, group: Option<usize>, content: Content) -> Item {
        self.serial += 1;
        Item {
            id: self.serial,
            group,
            content,
        }
    }

    fn set(&mut self, rows: Rows) {
        let old = &self.rows.0;
        let new = &rows.0;
        let prefix = old
            .iter()
            .zip(new.iter())
            .take_while(|(a, b)| a.id == b.id)
            .count();
        let suffix = old[prefix..]
            .iter()
            .rev()
            .zip(new[prefix..].iter().rev())
            .take_while(|(a, b)| a.id == b.id)
            .count();
        self.view.surface_mut().set_rows(
            rows.clone(),
            &[Change {
                old: prefix..old.len() - suffix,
                new: prefix..new.len() - suffix,
            }],
        );
        self.rows = rows;
    }

    pub fn show(&mut self, ui: &mut Ui, patch: &PreparedPatch, split: bool) {
        self.groups.clear();
        let rows = Rows(
            patch
                .content(split)
                .iter()
                .cloned()
                .map(|content| self.item(None, content))
                .collect(),
        );
        self.set(rows);
        self.view.scroll_to_top(ui);
    }

    pub fn show_stack(
        &mut self,
        files: &[File],
        patches: &BTreeMap<usize, PreparedPatch>,
        split: bool,
        reset: bool,
    ) {
        if reset {
            self.groups.clear();
        }
        for (index, file) in files.iter().enumerate() {
            if index == self.groups.len() {
                let symbol = if file.added + file.removed == 0 {
                    String::new()
                } else {
                    format!("   +{} −{}", file.added, file.removed)
                };
                let item = self.item(
                    Some(index),
                    Content::File(format!("{}{symbol}", file.path).into()),
                );
                self.groups.push(Group {
                    items: vec![item],
                    ready: false,
                });
            }
            if self.groups[index].ready {
                continue;
            }
            let mut items = Vec::new();
            if let Some(mode) = &file.mode {
                items.push(Content::Header(
                    format!("File mode {} → {}", mode.before, mode.after).into(),
                ));
            }
            if file.unreadable_path {
                items.push(Content::Header(
                    "The filename is not UTF-8. Preview unavailable.".into(),
                ));
            } else if file.binary {
                items.push(Content::Header("Binary file changed.".into()));
            } else if let Some(patch) = patches.get(&index) {
                if patch.unreadable {
                    items.push(Content::Header(
                        "The file contents are not UTF-8. Preview unavailable.".into(),
                    ));
                } else {
                    if patch.empty && file.mode.is_none() {
                        items.push(Content::Header(empty_message(file).into()));
                    }
                    items.extend(patch.content(split).iter().cloned());
                }
            } else {
                continue;
            }
            let rows: Vec<_> = items
                .into_iter()
                .map(|content| self.item(Some(index), content))
                .collect();
            self.groups[index].items.extend(rows);
            self.groups[index].ready = true;
        }
        self.set(Rows(
            self.groups
                .iter()
                .flat_map(|group| group.items.iter().cloned())
                .collect(),
        ));
        if reset {
            self.view.surface_mut().scroll_to_top();
        }
    }

    pub(super) fn heading_id(&self, index: usize) -> Option<u64> {
        Some(self.groups.get(index)?.items.first()?.id)
    }

    pub fn waiting(&self) -> Option<usize> {
        let range = self.view.layout()?.rows_in_view.clone();
        self.rows
            .0
            .get(range)?
            .iter()
            .filter_map(|item| item.group)
            .find(|&group| self.groups.get(group).is_some_and(|group| !group.ready))
    }

    pub fn leading_file(&self) -> Option<usize> {
        let top = self.view.layout()?.rows_in_view.start;
        self.rows.get(top)?.group
    }

    pub fn reveal(&mut self, ui: &mut Ui, index: usize) -> bool {
        if let Some(group) = self.groups.get(index)
            && group.ready
            && let Some(first) = group.items.first()
        {
            self.view.scroll_to(
                ui,
                ev_ui::surface::Anchor::Row {
                    id: first.id,
                    offset: 0.0,
                },
            );
            true
        } else {
            false
        }
    }
}

pub(super) fn empty_message(file: &File) -> &'static str {
    match file.status {
        FileStatus::Added => "Empty file added.",
        FileStatus::Deleted => "Empty file deleted.",
        _ => "No text changes.",
    }
}

fn append(items: &mut Vec<Content>, patch: &Patch, split: bool) {
    const FINAL_NEWLINE: [&str; 3] = [
        "No final newline before this change.",
        "No final newline after this change.",
        "No final newline on either side.",
    ];
    if patch.no_newline_before || patch.no_newline_after {
        let index =
            usize::from(patch.no_newline_before) + 2 * usize::from(patch.no_newline_after) - 1;
        items.push(Content::Header(FINAL_NEWLINE[index].into()));
    }
    let language = Language::detect(&patch.diff.path, "");
    for hunk in &patch.diff.hunks {
        items.push(Content::Header(
            format!(
                "@@ −{},{} +{},{} @@ {}",
                hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines, hunk.section,
            )
            .trim_end()
            .into(),
        ));
        let (mut old, mut new) = (hunk.old_start, hunk.new_start);
        let (mut removed, mut added) = (Vec::new(), Vec::new());
        for source in &hunk.lines {
            let Some((sign, text)) = source.split_at_checked(1) else {
                continue;
            };
            let (before, after) = match sign {
                "-" => (Some(old), None),
                "+" => (None, Some(new)),
                " " => (Some(old), Some(new)),
                _ => continue,
            };
            old += u64::from(before.is_some());
            new += u64::from(after.is_some());
            let line = Line {
                sign: sign.as_bytes()[0],
                language,
                number: before.or(after).unwrap_or_default(),
                text: text.into(),
            };
            if split {
                match (before, after) {
                    (Some(_), None) => removed.push(line),
                    (None, Some(_)) => added.push(line),
                    (Some(_), Some(number)) => {
                        flush(items, &mut removed, &mut added);
                        let after = Line {
                            number,
                            ..line.clone()
                        };
                        items.push(Content::Split(Some(line), Some(after)));
                    }
                    _ => unreachable!(),
                }
            } else {
                items.push(Content::Unified(before, after, line));
            }
        }
        flush(items, &mut removed, &mut added);
    }
    if patch.diff.more != 0 {
        items.push(Content::Header(
            format!("{} more lines omitted", patch.diff.more).into(),
        ));
    }
}

fn flush(items: &mut Vec<Content>, old: &mut Vec<Line>, new: &mut Vec<Line>) {
    let len = old.len().max(new.len());
    let (mut old, mut new) = (old.drain(..), new.drain(..));
    for _ in 0..len {
        items.push(Content::Split(old.next(), new.next()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_copy_keeps_each_side_and_its_blank_lines() {
        let line = |text: &str| Line {
            number: 1,
            sign: b' ',
            language: None,
            text: text.into(),
        };
        let first = Item {
            id: 1,
            group: None,
            content: Content::Split(Some(line("")), Some(line("right"))),
        };
        let next = Item {
            id: 2,
            group: None,
            content: Content::Split(Some(line("before")), Some(line("after"))),
        };
        let mut left = String::new();
        assert!(copy(&first, None, 0..u32::MAX, 0, false, &mut left));
        assert!(copy(&next, Some(&first), 0..u32::MAX, 0, false, &mut left));
        assert_eq!(left, "\nbefore");
        let mut right = String::new();
        assert!(copy(&first, None, 0..u32::MAX, 1, false, &mut right));
        assert!(copy(&next, Some(&first), 0..3, 1, false, &mut right));
        assert_eq!(right, "right\naft");
    }
}
