//! One scroll surface keeps the two sides of a split diff aligned.

#[cfg(feature = "perf")]
use std::collections::BTreeMap;
use std::{ops::Range, sync::Arc};

use ev_draw::{
    chunk::{Chunk, ChunkBuilder},
    color::Paint,
    frame::Slot,
    geom::{Point, Rect, Scale, Size},
    instance::Instance,
    text::{ShapeCache, TextStyle},
};
use ev_edit::highlight::{Language, highlight_language};
use ev_live::Tree;
use ev_protocol::git_review::{File, FileStatus, Patch, PatchUnavailable};
#[cfg(feature = "perf")]
use ev_ui::surface::Anchor;
use ev_ui::{
    Context, Id, PaintCx, SurfaceView,
    surface::{Change, Prepare, PrepareCx, Prepared, Row, RowList, Surface},
};

use crate::text::run;
use crate::theme::{Type, role, space};

const GUTTER: f32 = 46.0;
pub(super) const VIEW: Id = Id::new("review-diff");
pub(super) const LINE_HEIGHT: f32 = Type::MONO.line + space::S4;
const FILE_HEIGHT: f32 = LINE_HEIGHT + space::S8;
const SPLIT_LABELS: &str = "Before  →  After";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    number: u64,
    sign: u8,
    language: Option<Language>,
    text: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileTitle {
    path: Arc<str>,
    counts: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
    File(FileTitle),
    Header(Arc<str>),
    Unified(Option<u64>, Option<u64>, Line),
    Split(Option<Line>, Option<Line>),
}

// Source identity is independent of the draw ID and of the destination format.
#[cfg(feature = "perf")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Before,
    After,
}

#[cfg(feature = "perf")]
impl Content {
    fn source_lines(&self) -> [Option<(Side, u64)>; 2] {
        let (before, after) = match self {
            Self::Unified(before, after, _) => (*before, *after),
            Self::Split(before, after) => (
                before.as_ref().map(|line| line.number),
                after.as_ref().map(|line| line.number),
            ),
            _ => (None, None),
        };
        [
            before.map(|n| (Side::Before, n)),
            after.map(|n| (Side::After, n)),
        ]
    }

    fn same_source(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unified(..), Self::Split(..)) | (Self::Split(..), Self::Unified(..)) => {
                let other = other.source_lines();
                self.source_lines()
                    .into_iter()
                    .flatten()
                    .any(|line| other.contains(&Some(line)))
            }
            _ => self == other,
        }
    }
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
pub(super) struct Rows(Tree<Item>);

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

    fn file_heading(&self, cx: &mut PrepareCx<'_>, title: &FileTitle, split: bool) {
        let width = cx.width;
        let center = (FILE_HEIGHT - Type::MONO.line) * 0.5;
        let text = Type::MONO.style(cx.shaper, role::TEXT);
        let secondary = Type::CAPTION.style(cx.shaper, role::TEXT_2);
        let mut right = width - space::S12;
        if split {
            let runs = [run(SPLIT_LABELS, secondary)];
            right -= self.0.shape(cx.shaper, SPLIT_LABELS, &runs).width();
            crate::text::put(
                cx,
                &self.0,
                (SPLIT_LABELS, &runs),
                Point::new(right, (FILE_HEIGHT - Type::CAPTION.line) * 0.5),
                None,
            );
            right -= space::S12;
        }
        if !title.counts.is_empty() {
            let runs = [run(&title.counts, text)];
            right -= self.0.shape(cx.shaper, &title.counts, &runs).width();
            crate::text::put(
                cx,
                &self.0,
                (&title.counts, &runs),
                Point::new(right, center),
                None,
            );
            right -= space::S12;
        }
        let room = (right - space::S12).max(0.0);
        let bounded = title.path.floor_char_boundary(title.path.len().min(768));
        let path = crate::text::ellipsize(&self.0, cx.shaper, &title.path[..bounded], text, room);
        crate::text::put(
            cx,
            &self.0,
            (&path, &[run(&path, text)]),
            Point::new(space::S12, center),
            None,
        );
        cx.builder.back(Instance::quad(
            Rect::new(0.0, 0.0, width, FILE_HEIGHT),
            Paint::indexed(role::BG),
        ));
        tint(cx, None, 0.0, width, FILE_HEIGHT);
        cx.builder.back(Instance::quad(
            Rect::new(0.0, FILE_HEIGHT - 1.0, width, 1.0),
            Paint::indexed(role::LINE),
        ));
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
        let ink = style.with_paint(ev_edit::palette::role_paint(span.role));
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

    fn estimate(&self, row: &Item, _: f32) -> f32 {
        if matches!(row.content, Content::File(_)) {
            FILE_HEIGHT
        } else {
            LINE_HEIGHT
        }
    }

    fn prepare(&self, row: &Item, cx: &mut PrepareCx<'_>) -> Prepared {
        let width = cx.width;
        let height = match &row.content {
            Content::File(title) => {
                self.file_heading(cx, title, false);
                FILE_HEIGHT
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

pub(super) struct StickyHeader {
    context: Context,
    draw: Draw,
    prepared: Option<(Stamp, Chunk)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    row: u64,
    split: bool,
    width: u32,
    scale: u32,
    atlas: u64,
}

impl StickyHeader {
    pub(super) fn new(context: &Context) -> Self {
        Self {
            context: context.clone(),
            draw: Draw(Arc::clone(&context.shapes)),
            prepared: None,
        }
    }

    #[cfg(feature = "probe")]
    pub(super) fn path(&self) -> Option<&str> {
        let (_, chunk) = self.prepared.as_ref()?;
        chunk.texts().last()?.shaped.source()
    }

    pub(super) fn place(
        &mut self,
        diff: &Diff,
        scale: Scale,
        split: bool,
        reader_top: f32,
    ) -> Option<(Rect, Rect)> {
        let (item, rect, view) = diff.sticky_row(reader_top)?;
        let Content::File(title) = &item.content else {
            return None;
        };
        let context = &self.context;
        let stamp = Stamp {
            row: item.id,
            split,
            width: rect.w.to_bits(),
            scale: scale.0.to_bits(),
            atlas: context.atlas.epoch(),
        };
        if self.prepared.as_ref().is_none_or(|(old, _)| *old != stamp) {
            let mut build = ChunkBuilder::new();
            self.draw.file_heading(
                &mut PrepareCx {
                    builder: &mut build,
                    shaper: &*context.shaper,
                    atlas: &context.atlas,
                    arena: &context.arena,
                    scale,
                    width: rect.w,
                },
                title,
                split,
            );
            self.prepared = Some((
                stamp,
                build.finish(Size::new(rect.w, rect.h), &context.arena),
            ));
        }
        (context.atlas.epoch() == stamp.atlas).then_some((rect, view))
    }

    pub(super) fn paint(&self, cx: &mut PaintCx, rect: Rect, view: Rect) {
        let clip = rect.intersect(view);
        if clip.is_empty() {
            return;
        }
        let Some((stamp, chunk)) = &self.prepared else {
            return;
        };
        let frame = cx.frame();
        let slot = frame.slot(Slot::new(Point::new(rect.x, rect.y), clip, 1.0));
        if self.context.atlas.epoch() == stamp.atlas {
            frame.draw(chunk, slot);
        }
    }
}

pub(super) fn sticky_inset(viewport_height: f32) -> f32 {
    if viewport_height > FILE_HEIGHT + LINE_HEIGHT {
        FILE_HEIGHT
    } else {
        0.0
    }
}

fn sticky_rect(view: Rect, natural: f32, next: Option<f32>, reader_top: f32) -> Option<Rect> {
    if view.is_empty() || view.y > reader_top || natural > view.y || sticky_inset(view.h) == 0.0 {
        return None;
    }
    let y = next.map_or(view.y, |next| view.y.min(next - FILE_HEIGHT));
    let rect = Rect::new(view.x, y, view.w, FILE_HEIGHT);
    (!rect.intersect(view).is_empty()).then_some(rect)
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

/// GitHub sends a bounded unified patch instead of a local Git diff.
pub(crate) struct PullPatch {
    rows: Vec<Content>,
    pub(super) clipped: bool,
}

impl PullPatch {
    pub(crate) fn prepare(file: &ev_protocol::github_pulls::PullFile) -> Option<Self> {
        const ROW_LIMIT: usize = 240;
        let patch = file.patch.as_deref().filter(|patch| {
            !patch.is_empty() && patch.len() <= 32 << 10 && file.patch_state == "available"
        })?;
        let mut lines = patch.lines();
        let mut old = 0..0;
        let mut new = 0..0;
        let language = Language::detect(&file.path, "");
        let rows = lines
            .by_ref()
            .take(ROW_LIMIT)
            .map(|line| {
                if line.starts_with("@@") {
                    (old, new) = hunk_ranges(line).unwrap_or((0..0, 0..0));
                    return Content::Header(line.into());
                }
                let Some(sign @ (b'+' | b'-' | b' ')) = line.as_bytes().first().copied() else {
                    return Content::Header(line.into());
                };
                let before = (sign != b'+').then(|| old.next()).flatten();
                let after = (sign != b'-').then(|| new.next()).flatten();
                Content::Unified(
                    before,
                    after,
                    Line {
                        number: after.or(before).unwrap_or_default(),
                        sign,
                        language,
                        text: line[1..].into(),
                    },
                )
            })
            .collect();
        Some(Self {
            rows,
            clipped: lines.next().is_some(),
        })
    }
}

fn hunk_ranges(line: &str) -> Option<(Range<u64>, Range<u64>)> {
    fn range(word: &str) -> Option<Range<u64>> {
        let (start, count) = word.split_once(',').unwrap_or((word, "1"));
        let start: u64 = start.parse().ok()?;
        let count = count.parse().ok()?;
        Some(start..start.checked_add(count)?)
    }
    let mut fields = line.strip_prefix("@@ ")?.split(' ');
    let old = range(fields.next()?.strip_prefix('-')?)?;
    let new = range(fields.next()?.strip_prefix('+')?)?;
    (fields.next()? == "@@").then_some((old, new))
}

/// Prepare both layouts once on the request task. A format switch only
/// arranges these shared rows and lets the surface reflow visible text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedPatch {
    unified: Vec<Content>,
    split: Vec<Content>,
    pub unreadable: bool,
    pub empty: bool,
    unavailable: Option<Arc<str>>,
}

impl PreparedPatch {
    pub(super) fn new(patch: &Patch) -> Self {
        if let Some(reason) = patch.unavailable {
            return Self::refused(reason);
        }
        let mut unified = Vec::new();
        let mut split = Vec::new();
        append(&mut unified, patch, false);
        append(&mut split, patch, true);
        Self {
            unified,
            split,
            unreadable: patch.unreadable_text,
            empty: patch.diff.hunks.is_empty() && patch.diff.more == 0,
            unavailable: None,
        }
    }

    /// A host refused this one file's preview; its row keeps its place
    /// and the rest of the reader keeps working.
    pub(super) fn refused(reason: PatchUnavailable) -> Self {
        Self::unavailable(match reason {
            PatchUnavailable::Oversized => "This file is too large to preview.",
            PatchUnavailable::Unsupported => "This file cannot be previewed.",
            PatchUnavailable::Gone => "This file changed before its preview was read.",
            PatchUnavailable::Conflicted => "Unresolved conflict. No two-tree diff is available.",
            PatchUnavailable::Unknown => "Preview unavailable.",
        })
    }

    /// The exact words of an older server's file-local refusal.
    pub(super) fn unavailable(message: &str) -> Self {
        Self {
            unified: Vec::new(),
            split: Vec::new(),
            unreadable: false,
            empty: false,
            unavailable: Some(message.into()),
        }
    }

    fn content(&self, split: bool) -> &[Content] {
        if split { &self.split } else { &self.unified }
    }

    #[cfg(feature = "perf")]
    pub(super) fn fixture_text(&self) -> impl Iterator<Item = &Arc<str>> {
        self.unified
            .iter()
            .chain(&self.split)
            .flat_map(|row| match row {
                Content::File(_) => [None, None],
                Content::Header(text) => [Some(text), None],
                Content::Unified(_, _, line) => [Some(&line.text), None],
                Content::Split(left, right) => [
                    left.as_ref().map(|line| &line.text),
                    right.as_ref().map(|line| &line.text),
                ],
            })
            .flatten()
    }

    #[cfg(feature = "perf")]
    pub(super) fn fixture_bytes(&self) -> usize {
        let arc =
            |text: &str| (text.len() + 2 * size_of::<usize>()).next_multiple_of(size_of::<usize>());
        size_of::<Self>()
            + (self.unified.capacity() + self.split.capacity()) * size_of::<Content>()
            + self
                .unified
                .iter()
                .chain(&self.split)
                .map(|row| match row {
                    Content::Header(text) => arc(text),
                    Content::Unified(_, _, line) => arc(&line.text),
                    Content::Split(left, right) => {
                        left.as_ref().map_or(0, |line| arc(&line.text))
                            + right
                                .as_ref()
                                .filter(|line| {
                                    !left
                                        .as_ref()
                                        .is_some_and(|left| Arc::ptr_eq(&line.text, &left.text))
                                })
                                .map_or(0, |line| arc(&line.text))
                    }
                    Content::File(_) => unreachable!("file titles are not in prepared patches"),
                })
                .sum::<usize>()
    }
}

struct Group {
    heading: Item,
    ready: bool,
}

#[cfg(feature = "perf")]
pub(super) struct BuiltStack {
    source: BTreeMap<(usize, Side, u64), u64>,
    surface: Surface<Rows, Draw>,
    rows: Rows,
    groups: Vec<Group>,
    serial: u64,
}

pub(super) struct Diff {
    pub view: SurfaceView<Rows, Draw>,
    rows: Rows,
    groups: Vec<Group>,
    comparison_source: Option<(u64, Content)>,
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
            comparison_source: None,
            serial: 0,
        }
    }

    #[cfg(feature = "perf")]
    pub(super) fn build_stack(
        cx: &Context,
        files: &[File],
        patches: &super::StackPatches,
        split: bool,
        width: f32,
        serial: u64,
    ) -> BuiltStack {
        let mut builder = Self::new(cx);
        // The fixture reserves a disjoint range so adoption cannot carry old chunks.
        builder.serial = serial;
        let rows = builder.stack_rows(files, patches, split);
        let mut surface = Surface::new(Arc::new(Draw(Arc::clone(&cx.shapes))), &cx.pool);
        surface.fill(rows.clone(), [], width);
        let mut source = BTreeMap::new();
        for row in &rows.0 {
            if let Some(file) = row.group {
                for (side, line) in row.content.source_lines().into_iter().flatten() {
                    source.entry((file, side, line)).or_insert(row.id);
                }
            }
        }
        BuiltStack {
            source,
            surface,
            rows,
            groups: builder.groups,
            serial: builder.serial,
        }
    }

    #[cfg(feature = "perf")]
    pub(super) fn adopt_stack(&mut self, mut built: BuiltStack) -> BuiltStack {
        let surface = self.view.surface_mut();
        let destination = match surface.anchor() {
            Anchor::Row { id, .. } => surface
                .row_index(id)
                .and_then(|at| self.rows.0.get(at))
                .and_then(|row| {
                    let file = row.group?;
                    row.content
                        .source_lines()
                        .into_iter()
                        .flatten()
                        .find_map(|(side, line)| built.source.get(&(file, side, line)).copied())
                        .or_else(|| built.groups.get(file).map(|group| group.heading.id))
                }),
            Anchor::Tail => None,
        };
        surface.adopt(
            &mut built.surface,
            &[Change {
                old: 0..self.rows.len(),
                new: 0..built.rows.len(),
            }],
        );
        if let Some(top) = destination.and_then(|id| surface.row_content_top(id)) {
            // the format changes wrapping, so restore the source at row top
            surface.set_external_offset(top);
        }
        std::mem::swap(&mut self.rows, &mut built.rows);
        std::mem::swap(&mut self.groups, &mut built.groups);
        std::mem::swap(&mut self.serial, &mut built.serial);
        built
    }

    fn item(&mut self, group: Option<usize>, content: Content) -> Item {
        self.serial += 1;
        Item {
            id: self.serial,
            group,
            content,
        }
    }

    fn replace_rows(&mut self, rows: Rows) {
        self.view.surface_mut().set_rows(
            rows.clone(),
            &[Change {
                old: 0..self.rows.len(),
                new: 0..rows.len(),
            }],
        );
        self.rows = rows;
    }

    pub(super) fn show_pull_patch(&mut self, patch: Option<&PullPatch>) {
        let rows = patch
            .into_iter()
            .flat_map(|patch| &patch.rows)
            .cloned()
            .map(|content| self.item(None, content))
            .collect();
        self.replace_rows(Rows(rows));
        self.view.surface_mut().scroll_to_top();
    }

    fn file_item(&mut self, file: &File, group: usize) -> Item {
        let counts = if file.added == 0 && file.removed == 0 {
            String::new()
        } else {
            format!("+{} −{}", file.added, file.removed)
        };
        self.item(
            Some(group),
            Content::File(FileTitle {
                path: file.path.as_str().into(),
                counts,
            }),
        )
    }

    #[cfg(feature = "perf")]
    fn visible_anchor(&mut self, anchor: Anchor) -> Anchor {
        let clip = self.view.presented_clip();
        let viewport = self.view.surface().shown_viewport();
        let inset = clip.y - viewport.y;
        if !clip.is_empty()
            && inset > 0.0
            && let Anchor::Row { id, offset } = anchor
            && let Some(top) = self.view.surface().row_content_top(id)
        {
            // navigation first addresses the old layout. Move that position
            // past the same strip that clipped its painted code.
            let surface = self.view.surface_mut();
            surface.set_external_offset(top + f64::from(inset - offset));
            surface.anchor()
        } else {
            anchor
        }
    }

    /// The comparison rail owns file selection. Only index the selected patch.
    #[cfg(feature = "perf")]
    pub(super) fn show_selected(
        &mut self,
        file: &File,
        patch: &PreparedPatch,
        split: bool,
        anchor: Option<Anchor>,
    ) -> Option<Anchor> {
        let source = self.comparison_source.take();
        let previous = match anchor.map(|anchor| self.visible_anchor(anchor)) {
            Some(Anchor::Row { id, .. }) => self
                .view
                .surface()
                .row_index(id)
                .and_then(|at| self.rows.0.get(at))
                .map(|row| {
                    source
                        .filter(|(row, _)| *row == id)
                        .map_or_else(|| row.content.clone(), |(_, source)| source)
                }),
            _ => None,
        };
        let heading = self.file_item(file, 0);
        self.groups.clear();
        self.groups.push(Group {
            heading: heading.clone(),
            ready: true,
        });
        let mut rows = Vec::with_capacity(patch.content(split).len() + 1);
        rows.push(heading);
        rows.extend(
            patch
                .content(split)
                .iter()
                .cloned()
                .map(|content| self.item(Some(0), content)),
        );
        let anchor = previous.and_then(|content| {
            let row = rows.iter().find(|row| content.same_source(&row.content))?;
            // a replacement's Split row names two source lines. Keep the
            // Unified side while the reader still anchors that same row.
            if split && matches!(content, Content::Unified(..)) {
                self.comparison_source = Some((row.id, content));
            }
            Some(Anchor::Row {
                id: row.id,
                // a newly wrapped row can be much shorter. Put the source
                // at the start of a readable line in the destination.
                offset: 0.0,
            })
        });
        self.replace_rows(Rows(rows.into_iter().collect()));
        anchor
    }

    #[cfg(feature = "perf")]
    pub fn show_stack(
        &mut self,
        files: &[File],
        patches: &super::StackPatches,
        split: bool,
        reset: bool,
    ) {
        self.show_stack_observed(files, patches, split, reset, None, || {});
    }

    #[inline]
    pub(super) fn show_stack_observed(
        &mut self,
        files: &[File],
        patches: &super::StackPatches,
        split: bool,
        reset: bool,
        changed: Option<usize>,
        visit: impl FnMut(),
    ) {
        self.comparison_source = None;
        if reset || self.groups.len() != files.len() {
            let rows = self.stack_rows(files, patches, split);
            self.replace_rows(rows);
            if reset {
                self.view.surface_mut().scroll_to_top();
            }
            return;
        }

        if let Some(index) = changed {
            self.splice_stack_groups(
                files,
                split,
                patches.get(&index).map(|patch| (index, patch)),
                visit,
            );
        } else {
            self.splice_stack_groups(
                files,
                split,
                patches.iter().map(|(&index, patch)| (index, patch)),
                visit,
            );
        }
    }

    fn splice_stack_groups<'a>(
        &mut self,
        files: &[File],
        split: bool,
        groups: impl IntoIterator<Item = (usize, &'a PreparedPatch)>,
        mut visit: impl FnMut(),
    ) {
        let mut changes = Vec::new();
        let mut inserted = 0;
        for (index, patch) in groups {
            visit();
            if self.patch_ready(index) {
                continue;
            }
            let Some(file) = files.get(index) else {
                continue;
            };
            let Some(body) = self.stack_body(index, file, Some(patch), split) else {
                continue;
            };
            self.groups[index].ready = true;
            if body.is_empty() {
                continue;
            }
            // file groups stay ordered even when their new rows get later IDs.
            let at = self.rows.0.partition_point(|row| row.group <= Some(index));
            let count = body.len();
            self.rows.0.splice(at..at, body);
            // Surface uses old coordinates for selection and new ones for
            // applying the insertions in order.
            let old_at = at - inserted;
            changes.push(Change {
                old: old_at..old_at,
                new: at..at + count,
            });
            inserted += count;
        }
        if !changes.is_empty() {
            self.view
                .surface_mut()
                .set_rows(self.rows.clone(), &changes);
        }
    }

    pub(super) fn update_stack_patch(
        &mut self,
        index: usize,
        file: &File,
        patch: &PreparedPatch,
        split: bool,
    ) {
        let Some(body) = self.stack_body(index, file, Some(patch), split) else {
            return;
        };
        let start = self.rows.0.partition_point(|row| row.group < Some(index)) + 1;
        let end = self.rows.0.partition_point(|row| row.group <= Some(index));
        if start > end {
            return;
        }
        let count = body.len();
        self.rows.0.splice(start..end, body);
        self.view.surface_mut().set_rows(
            self.rows.clone(),
            &[Change {
                old: start..end,
                new: start..start + count,
            }],
        );
    }

    fn stack_rows(&mut self, files: &[File], patches: &super::StackPatches, split: bool) -> Rows {
        self.groups.clear();
        let mut rows = Vec::new();
        for (index, file) in files.iter().enumerate() {
            let heading = self.file_item(file, index);
            let body = self.stack_body(index, file, patches.get(&index), split);
            rows.push(heading.clone());
            let ready = body.is_some();
            rows.extend(body.into_iter().flatten());
            self.groups.push(Group { heading, ready });
        }
        Rows(rows.into_iter().collect())
    }

    fn stack_body(
        &mut self,
        index: usize,
        file: &File,
        patch: Option<&PreparedPatch>,
        split: bool,
    ) -> Option<Vec<Item>> {
        let mut contents = Vec::new();
        if let Some(mode) = &file.mode {
            contents.push(Content::Header(
                format!("File mode {} → {}", mode.before, mode.after).into(),
            ));
        }
        let conflicted = file.status == FileStatus::Conflicted;
        if conflicted || file.unreadable_path {
            if conflicted {
                contents.push(Content::Header(
                    "Unresolved conflict. No two-tree diff is available.".into(),
                ));
            }
            if file.unreadable_path {
                contents.push(Content::Header(
                    "The filename is not UTF-8. Preview unavailable.".into(),
                ));
            }
        } else if file.binary {
            contents.push(Content::Header("Binary file changed.".into()));
        } else {
            let patch = patch?;
            if let Some(message) = &patch.unavailable {
                contents.push(Content::Header(Arc::clone(message)));
            } else if patch.unreadable {
                contents.push(Content::Header(
                    "The file contents are not UTF-8. Preview unavailable.".into(),
                ));
            } else {
                if patch.empty && file.mode.is_none() {
                    contents.push(Content::Header(empty_message(file).into()));
                }
                contents.extend(patch.content(split).iter().cloned());
            }
        }
        Some(
            contents
                .into_iter()
                .map(|content| self.item(Some(index), content))
                .collect(),
        )
    }

    pub(super) fn heading_id(&self, index: usize) -> Option<u64> {
        Some(self.groups.get(index)?.heading.id)
    }

    pub(super) fn patch_ready(&self, index: usize) -> bool {
        self.groups.get(index).is_some_and(|group| group.ready)
    }

    pub(super) fn visible_files(&self) -> impl Iterator<Item = usize> + '_ {
        let range = self
            .view
            .layout()
            .map_or(0..0, |layout| layout.rows_in_view.clone());
        let range = if range.end <= self.rows.len() {
            range
        } else {
            0..0
        };
        let mut previous = None;
        self.rows.0.range(range).filter_map(move |item| {
            let group = item.group?;
            (previous.replace(group) != Some(group)).then_some(group)
        })
    }

    pub fn waiting(&self) -> Option<usize> {
        self.visible_files()
            .find(|&group| self.groups.get(group).is_some_and(|group| !group.ready))
    }

    fn sticky_row(&self, reader_top: f32) -> Option<(&Item, Rect, Rect)> {
        let group = self.leading_file()?;
        let item = &self.groups.get(group)?.heading;
        let surface = self.view.surface();
        let view = surface.shown_viewport();
        let natural = surface.row_top(item.id)?;
        let next = self
            .heading_id(group + 1)
            .and_then(|id| surface.row_top(id));
        let rect = sticky_rect(view, natural, next, reader_top)?;
        Some((item, rect, view))
    }

    pub fn leading_file(&self) -> Option<usize> {
        let top = self.view.layout()?.rows_in_view.start;
        self.rows.get(top)?.group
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
    fn pull_patch_reads_bounded_source_coordinates_without_guessing() {
        let file = ev_protocol::github_pulls::PullFile {
            path: "src/demo.rs".into(),
            previous_path: None,
            status: "modified".into(),
            additions: 2,
            deletions: 1,
            patch: Some(
                "@@ -8,2 +11,2 @@ function\n-old\n+new\n keep\n@@ unreadable @@\n+unknown".into(),
            ),
            patch_state: "available".into(),
        };
        let patch = PullPatch::prepare(&file).unwrap();
        let coordinates = patch
            .rows
            .iter()
            .filter_map(|row| match row {
                Content::Unified(old, new, _) => Some((*old, *new)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            coordinates,
            [
                (Some(8), None),
                (None, Some(11)),
                (Some(9), Some(12)),
                (None, None)
            ]
        );
        assert!(hunk_ranges("@@ -18446744073709551615,2 +1 @@").is_none());
        assert_eq!(hunk_ranges("@@ -0,0 +1 @@"), Some((0..0, 1..2)));
        assert!(!patch.clipped);
    }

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

#[cfg(test)]
mod sticky_tests {
    use super::*;

    #[test]
    fn next_file_displaces_the_current_sticky_header() {
        let viewport = Rect::new(30.0, 20.0, 750.0, 260.0);
        assert!(sticky_rect(viewport, viewport.y, None, viewport.y - 40.0).is_none());
        assert!(sticky_rect(viewport, viewport.y + 1.0, None, viewport.y).is_none());
        let aligned = sticky_rect(viewport, viewport.y, None, viewport.y).unwrap();
        assert_eq!(aligned.y, viewport.y);
        let top = sticky_rect(viewport, 4.0, Some(140.0), viewport.y).unwrap();
        assert_eq!(top.y, viewport.y);
        let leaving = sticky_rect(
            viewport,
            4.0,
            Some(viewport.y + FILE_HEIGHT * 0.5),
            viewport.y,
        )
        .unwrap();
        assert_eq!(leaving.y + leaving.h, viewport.y + FILE_HEIGHT * 0.5);
        assert!(sticky_rect(viewport, 4.0, Some(viewport.y), viewport.y).is_none());
    }
}
