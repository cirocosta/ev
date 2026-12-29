//! One scroll surface keeps the two sides of a split diff aligned.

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
use ev_live::{Tree, row::changed_words};
use ev_protocol::git_review::{File, FileStatus, Patch, PatchUnavailable};
use ev_ui::{
    Context, Id, PaintCx, SurfaceView,
    surface::{Anchor, Change, Pool, Prepare, PrepareCx, Prepared, Row, RowList, Surface},
};

use crate::feed::paint::shade;
use crate::text::run;
use crate::theme::{Type, role, space};

#[cfg(feature = "perf")]
mod worker_stack;

const GUTTER: f32 = 46.0;
pub(super) const VIEW: Id = Id::new("review-diff");
pub(super) const LINE_HEIGHT: f32 = Type::MONO.line + space::S4;
const FILE_HEIGHT: f32 = space::S24 + space::S12;
const GAP_HEIGHT: f32 = space::S24 + space::S4;
/// A longer line is neither highlighted nor compared word by word, which
/// keeps minified sources cheap.
const RICH_LINE: usize = 512;
const SMALL_STACK_ROWS: usize = 32;
const SPLIT_LABELS: &str = "Before  →  After";

/// One line as it is drawn, read out of its patch.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line<'a> {
    number: u64,
    sign: u8,
    language: Option<Language>,
    text: &'a str,
    /// the bytes of `text` its other side does not have; empty when unpaired
    mark: Range<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileTitle {
    path: Arc<str>,
    added: u64,
    removed: u64,
    /// a file below another one needs an edge above it too
    ruled: bool,
}

impl FileTitle {
    fn new(file: &File, index: usize) -> Self {
        Self {
            path: file.path.as_str().into(),
            added: file.added,
            removed: file.removed,
            ruled: index > 0,
        }
    }

    /// Whether this is the title of `file` at `index` of a stack.
    fn heads(&self, file: &File, index: usize) -> bool {
        *self.path == *file.path
            && (self.added, self.removed) == (file.added, file.removed)
            && self.ruled == (index > 0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Content<'a> {
    File(&'a FileTitle),
    Header(&'a str),
    /// unchanged lines the patch skips
    Gap(&'a str),
    Unified(Option<u64>, Option<u64>, Line<'a>),
    Split(Option<Line<'a>>, Option<Line<'a>>),
}

/// A row as the surface asks for it: a patch and a place in it, so that
/// a list of rows holds no line and no text.
#[derive(Clone)]
pub(super) struct Item {
    id: u64,
    rev: u32,
    source: Source,
}

#[derive(Clone)]
enum Source {
    File(Arc<FileTitle>),
    Header(Arc<str>),
    Patch {
        patch: Arc<PreparedPatch>,
        at: usize,
        split: bool,
    },
}

impl Item {
    fn shares_split_line(&self) -> bool {
        match &self.source {
            Source::Patch {
                patch,
                at,
                split: true,
            } => {
                let pair = &patch.split[*at];
                pair.old.is_some() && pair.old == pair.new
            }
            _ => false,
        }
    }

    fn content(&self) -> Content<'_> {
        match &self.source {
            Source::File(title) => Content::File(title),
            Source::Header(text) => Content::Header(text),
            Source::Patch { patch, at, split } => patch.content(*at, *split),
        }
    }
}

impl Row for Item {
    fn id(&self) -> u64 {
        self.id
    }

    fn rev(&self) -> u32 {
        self.rev
    }

    fn depth(&self) -> u8 {
        0
    }
}

/// The rows of one file: its heading, then what stands below it.
#[derive(Clone)]
struct FileRows {
    title: Arc<FileTitle>,
    heading: u64,
    rev: u32,
    /// The id of the first row below the heading; the others follow it.
    first: u64,
    notes: Vec<Arc<str>>,
    patch: Option<Arc<PreparedPatch>>,
    split: bool,
    /// False while its patch is not read yet.
    ready: bool,
}

impl FileRows {
    /// The rows below the heading.
    fn body(&self) -> usize {
        let patch = self.patch.as_ref();
        self.notes.len() + patch.map_or(0, |patch| patch.len(self.split))
    }

    fn get(&self, at: usize) -> Option<Item> {
        let Some(below) = at.checked_sub(1) else {
            return Some(Item {
                id: self.heading,
                rev: self.rev,
                source: Source::File(Arc::clone(&self.title)),
            });
        };
        let source = match below.checked_sub(self.notes.len()) {
            None => Source::Header(Arc::clone(&self.notes[below])),
            Some(at) => Source::Patch {
                patch: Arc::clone(self.patch.as_ref()?),
                at,
                split: self.split,
            },
        };
        Some(Item {
            id: self.first + below as u64,
            rev: 1,
            source,
        })
    }
}

/// The rows of every file. It holds one entry a file and reads the rows
/// out of the patches, so another format or a patch that arrives costs the
/// files, not their lines.
#[derive(Clone, Default)]
pub(super) struct Rows {
    files: Tree<FileRows>,
    /// The first row of each file, then the number of rows.
    starts: Arc<[usize]>,
}

impl Rows {
    fn new(files: Vec<FileRows>) -> Self {
        let mut starts = Vec::with_capacity(files.len() + 1);
        let mut end = 0;
        starts.push(0);
        for file in &files {
            end += 1 + file.body();
            starts.push(end);
        }
        Self {
            files: files.into_iter().collect(),
            starts: starts.into(),
        }
    }

    /// The file that has the row `at`.
    fn file_at(&self, at: usize) -> Option<usize> {
        (at < self.len()).then(|| self.starts.partition_point(|&start| start <= at) - 1)
    }

    /// The rows of a file, its heading first.
    fn span(&self, file: usize) -> Range<usize> {
        self.starts[file]..self.starts[file + 1]
    }

    /// Puts other rows below the headings of some files, in ascending
    /// order, and returns the changes. The starts move once for all.
    fn replace(&mut self, files: Vec<(usize, FileRows)>) -> Vec<Change> {
        let mut changes = Vec::with_capacity(files.len());
        let (mut moved, mut added, mut cut) = (0, 0, 0);
        for (file, rows) in files {
            let old = self.starts[file] + 1..self.starts[file + 1];
            // share the offsets until a replacement moves a later file.
            if added != cut {
                for start in &mut Arc::make_mut(&mut self.starts)[moved..=file] {
                    *start = *start + added - cut;
                }
            }
            moved = file + 1;
            let start = self.starts[file] + 1;
            let new = start..start + rows.body();
            added += new.len();
            cut += old.len();
            self.files.set(file, rows);
            if !(old.is_empty() && new.is_empty()) {
                changes.push(Change { old, new });
            }
        }
        if added != cut {
            for start in &mut Arc::make_mut(&mut self.starts)[moved..] {
                *start = *start + added - cut;
            }
        }
        changes
    }
}

impl RowList for Rows {
    type Row = Item;

    fn len(&self) -> usize {
        self.starts.last().copied().unwrap_or_default()
    }

    fn get(&self, at: usize) -> Option<Item> {
        let file = self.file_at(at)?;
        self.files.get(file)?.get(at - self.starts[file])
    }

    fn walk(&self, range: Range<usize>) -> impl Iterator<Item = Item> {
        let from = self.file_at(range.start).unwrap_or(self.files.len());
        let to = self.starts.partition_point(|&start| start < range.end);
        let to = to.clamp(from, self.files.len());
        let files = (from..to).zip(self.files.range(from..to));
        files.flat_map(move |(at, file)| {
            let span = self.span(at);
            let rows = span.start.max(range.start)..span.end.min(range.end);
            rows.filter_map(move |row| file.get(row - span.start))
        })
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
        let mut right = width - space::S16;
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
        // laid from the right edge, so the removals go first
        for (count, sign, ink) in [
            (title.removed, "−", role::DANGER),
            (title.added, "+", role::SUCCESS),
        ] {
            if count == 0 {
                continue;
            }
            let count = format!("{sign}{count}");
            let runs = [run(&count, Type::MONO.style(cx.shaper, ink))];
            right -= self.0.shape(cx.shaper, &count, &runs).width();
            crate::text::put(
                cx,
                &self.0,
                (&count, &runs),
                Point::new(right, center),
                None,
            );
            right -= space::S8;
        }
        let room = (right - space::S4 - space::S16).max(0.0);
        let bounded = &title.path[..title.path.floor_char_boundary(title.path.len().min(768))];
        let (folder, name) = bounded.split_at(bounded.rfind('/').map_or(0, |at| at + 1));
        // the folder gives way first: the name says which file this is
        let name_width = self.0.shape(cx.shaper, name, &[run(name, text)]).width();
        let folder = crate::text::ellipsize(&self.0, cx.shaper, folder, text, room - name_width);
        let taken = self
            .0
            .shape(cx.shaper, &folder, &[run(&folder, text)])
            .width();
        let name = crate::text::ellipsize(&self.0, cx.shaper, name, text, room - taken);
        let path = format!("{folder}{name}");
        let quiet = Type::MONO.style(cx.shaper, role::TEXT_2);
        crate::text::put(
            cx,
            &self.0,
            (&path, &[run(&folder, quiet), run(&name, text)]),
            Point::new(space::S16, center),
            None,
        );
        cx.builder.back(Instance::quad(
            Rect::new(0.0, 0.0, width, FILE_HEIGHT),
            Paint::indexed(role::BG),
        ));
        let top = title.ruled.then_some(0.0);
        for y in top.into_iter().chain([FILE_HEIGHT - 1.0]) {
            cx.builder.back(Instance::quad(
                Rect::new(0.0, y, width, 1.0),
                Paint::indexed(role::LINE),
            ));
        }
    }

    fn gap(&self, cx: &mut PrepareCx<'_>, label: &str) {
        let width = cx.width;
        let style = Type::LABEL.style(cx.shaper, role::TEXT_2);
        let label = crate::text::ellipsize(
            &self.0,
            cx.shaper,
            label,
            style,
            (width - space::S16 * 2.0).max(0.0),
        );
        crate::text::put(
            cx,
            &self.0,
            (&label, &[run(&label, style)]),
            Point::new(space::S16, (GAP_HEIGHT - Type::LABEL.line) * 0.5),
            None,
        );
        tint(cx, None, 0.0, width, GAP_HEIGHT);
    }

    fn number(&self, cx: &mut PrepareCx<'_>, value: Option<u64>, x: f32) {
        if let Some(value) = value {
            self.ink(cx, &format!("{value:>5}"), role::TEXT_2, None, x);
        }
    }

    fn line(
        &self,
        cx: &mut PrepareCx<'_>,
        line: &Line<'_>,
        x: f32,
        width: f32,
        group: u8,
        shared: Option<&[ev_draw::text::StyleRun]>,
    ) -> f32 {
        let (sign, color) = match line.sign {
            b'+' => ("+", role::SUCCESS),
            b'-' => ("−", role::DANGER),
            _ => (" ", role::TEXT_2),
        };
        self.ink(cx, sign, color, None, x);
        let owned;
        let runs = if let Some(runs) = shared {
            runs
        } else {
            owned = line_runs(line, Type::MONO.style(cx.shaper, role::TEXT));
            &owned
        };
        let height = crate::text::put(
            cx,
            &self.0,
            (line.text, runs),
            Point::new(x + space::S12, space::S2),
            Some((width - space::S24).max(space::S8)),
        ) + space::S4;
        cx.builder
            .select_last_text_in(group, 0, Some([x, x + width]));
        height
    }
}

fn line_runs(line: &Line<'_>, style: TextStyle) -> Vec<ev_draw::text::StyleRun> {
    let runs = syntax_runs(line, style);
    if line.mark.is_empty() {
        runs
    } else {
        let slot = if line.sign == b'+' {
            role::ADDED_WORD
        } else {
            role::REMOVED_WORD
        };
        shade(runs, 0, &[(line.mark.clone(), slot)])
    }
}

fn syntax_runs(line: &Line<'_>, style: TextStyle) -> Vec<ev_draw::text::StyleRun> {
    let text = line.text;
    let spans = line
        .language
        .filter(|_| text.len() <= RICH_LINE)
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

fn tint(cx: &mut PrepareCx<'_>, line: Option<&Line<'_>>, x: f32, w: f32, h: f32) {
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
        match row.content() {
            Content::File(_) => FILE_HEIGHT,
            Content::Gap(_) => GAP_HEIGHT,
            _ => LINE_HEIGHT,
        }
    }

    fn prepare(&self, row: &Item, cx: &mut PrepareCx<'_>) -> Prepared {
        let width = cx.width;
        let height = match row.content() {
            Content::File(title) => {
                self.file_heading(cx, title, false);
                FILE_HEIGHT
            }
            Content::Gap(label) => {
                self.gap(cx, label);
                GAP_HEIGHT
            }
            Content::Header(title) => {
                let h = self.ink(
                    cx,
                    title,
                    role::TEXT_2,
                    Some((width - space::S24).max(space::S8)),
                    space::S16,
                );
                tint(cx, None, 0.0, width, h);
                h
            }
            Content::Unified(old, new, line) => {
                self.number(cx, old, space::S4);
                self.number(cx, new, GUTTER);
                let start = GUTTER * 2.0;
                let h = self.line(cx, &line, start, width - start, 0, None);
                tint(cx, Some(&line), 0.0, width, h);
                h
            }
            Content::Split(old, new) => {
                let half = width * 0.5;
                let mut h = self.estimate(row, width);
                // A context row is one source line, even when the split view
                // places it on both sides with different line numbers.
                let shared = old
                    .as_ref()
                    .filter(|_| row.shares_split_line())
                    .map(|line| line_runs(line, Type::MONO.style(cx.shaper, role::TEXT)));
                for (side, x, group) in [(old.as_ref(), 0.0, 0), (new.as_ref(), half, 1)] {
                    if let Some(line) = side {
                        self.number(cx, Some(line.number), x + space::S4);
                        h = h.max(self.line(
                            cx,
                            line,
                            x + GUTTER,
                            half - GUTTER,
                            group,
                            shared.as_deref(),
                        ));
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
    rev: u32,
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
    pub(super) fn chunk(&self) -> Option<&Chunk> {
        self.prepared.as_ref().map(|(_, chunk)| chunk)
    }

    pub(super) fn place(
        &mut self,
        diff: &Diff,
        scale: Scale,
        split: bool,
        reader_top: f32,
    ) -> Option<(Rect, Rect)> {
        let (file, rect, view) = diff.sticky_row(reader_top)?;
        let context = &self.context;
        let stamp = Stamp {
            row: file.heading,
            rev: file.rev,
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
                &file.title,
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
    let line = match (row.content(), group) {
        (Content::Unified(_, _, line), 0) => Some(line),
        (Content::Split(old, _), 0) => old,
        (Content::Split(_, new), 1) => new,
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
    rows: Arc<PreparedPatch>,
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
        let mut next = 1;
        let mut rows = PatchRows::new(&file.path);
        for line in lines.by_ref().take(ROW_LIMIT) {
            if let Some(rest) = line.strip_prefix("@@") {
                let Some(ranges) = hunk_ranges(line) else {
                    (old, new) = (0..0, 0..0);
                    rows.header(line);
                    continue;
                };
                (old, new) = ranges;
                let section = rest.split_once("@@").map_or("", |(_, section)| section);
                let gap = skipped(&mut next, new.start, new.end - new.start);
                rows.gap(gap, section.trim());
                continue;
            }
            let Some(sign @ (b'+' | b'-' | b' ')) = line.as_bytes().first().copied() else {
                rows.header(line);
                continue;
            };
            let before = (sign != b'+').then(|| old.next()).flatten();
            let after = (sign != b'-').then(|| new.next()).flatten();
            rows.line(before, after, sign, &line[1..], 0..0);
        }
        rows.mark();
        Some(Self {
            rows: Arc::new(PreparedPatch::of(rows)),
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

/// A line of a patch: its text and mark are places in the patch's text.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PatchLine {
    old: Option<u64>,
    new: Option<u64>,
    sign: u8,
    text: Range<u32>,
    /// from the start of the line, see [`Line::mark`]
    mark: Range<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PatchRow {
    Header(Range<u32>),
    Gap(Range<u32>),
    Line(PatchLine),
}

/// The unified rows of one file and the one text they all point into: a
/// patch is a few allocations however many lines it has.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PatchRows {
    text: String,
    rows: Vec<PatchRow>,
    language: Option<Language>,
}

impl PatchRows {
    fn new(path: &str) -> Self {
        Self {
            text: String::new(),
            rows: Vec::new(),
            language: Language::detect(path, ""),
        }
    }

    /// Adds `text` and returns its place, or an empty one past 4 GiB.
    fn put(&mut self, text: &str) -> Range<u32> {
        let start = self.text.len();
        let place = u32::try_from(start)
            .ok()
            .zip(u32::try_from(start + text.len()).ok());
        place.map_or(0..0, |(start, end)| {
            self.text.push_str(text);
            start..end
        })
    }

    fn header(&mut self, text: &str) {
        let text = self.put(text);
        self.rows.push(PatchRow::Header(text));
    }

    /// Nothing when nothing was skipped.
    fn gap(&mut self, lines: u64, section: &str) {
        let mut label = match lines {
            0 => return,
            1 => "1 unmodified line".to_owned(),
            _ => format!("{lines} unmodified lines"),
        };
        if !section.is_empty() {
            label.push_str(" · ");
            label.push_str(section);
        }
        let label = self.put(&label);
        self.rows.push(PatchRow::Gap(label));
    }

    fn line(&mut self, old: Option<u64>, new: Option<u64>, sign: u8, text: &str, mark: Range<u32>) {
        let text = self.put(text);
        self.rows.push(PatchRow::Line(PatchLine {
            old,
            new,
            sign,
            text,
            mark,
        }));
    }

    fn mark(&mut self) {
        mark_rows(&self.text, &mut self.rows);
    }

    fn text(&self, place: &Range<u32>) -> &str {
        text_at(&self.text, place)
    }

    fn read(&self, line: &PatchLine, number: Option<u64>) -> Line<'_> {
        Line {
            number: number.unwrap_or_default(),
            sign: line.sign,
            language: self.language,
            text: self.text(&line.text),
            mark: line.mark.clone(),
        }
    }
}

fn text_at<'a>(text: &'a str, place: &Range<u32>) -> &'a str {
    &text[place.start as usize..place.end as usize]
}

/// A row of the split format: the unified rows on its two sides. Both are
/// the same one for a row that is not a change.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pair {
    old: Option<u32>,
    new: Option<u32>,
}

/// Prepare both layouts once on the request task. A format switch only
/// arranges these shared rows and lets the surface reflow visible text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedPatch {
    unified: PatchRows,
    split: Vec<Pair>,
    pub unreadable: bool,
    pub empty: bool,
    unavailable: Option<Arc<str>>,
}

impl PreparedPatch {
    pub(super) fn new(patch: &Patch) -> Self {
        if let Some(reason) = patch.unavailable {
            return Self::refused(reason);
        }
        let unified = unified_rows(patch);
        Self {
            split: split_rows(&unified.rows),
            unreadable: patch.unreadable_text,
            empty: patch.diff.hunks.is_empty() && patch.diff.more == 0,
            ..Self::of(unified)
        }
    }

    /// Rows that only show unified.
    fn of(unified: PatchRows) -> Self {
        Self {
            unified,
            split: Vec::new(),
            unreadable: false,
            empty: false,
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

    fn unavailable(message: &str) -> Self {
        Self {
            unavailable: Some(message.into()),
            ..Self::of(PatchRows::new(""))
        }
    }

    fn len(&self, split: bool) -> usize {
        if split {
            self.split.len()
        } else {
            self.unified.rows.len()
        }
    }

    fn content(&self, at: usize, split: bool) -> Content<'_> {
        let rows = &self.unified;
        let sides = split.then(|| &self.split[at]);
        let side = |at: Option<u32>| at.map(|at| &rows.rows[at as usize]);
        let row = sides.map_or_else(|| rows.rows.get(at), |pair| side(pair.old.or(pair.new)));
        match (row, sides) {
            (Some(PatchRow::Header(text)), _) => Content::Header(rows.text(text)),
            (Some(PatchRow::Gap(text)), _) => Content::Gap(rows.text(text)),
            (Some(PatchRow::Line(line)), None) => {
                Content::Unified(line.old, line.new, rows.read(line, line.old.or(line.new)))
            }
            (_, Some(pair)) => {
                let line = |at| match side(at) {
                    Some(PatchRow::Line(line)) => Some(line),
                    _ => None,
                };
                Content::Split(
                    line(pair.old).map(|line| rows.read(line, line.old)),
                    line(pair.new).map(|line| rows.read(line, line.new)),
                )
            }
            (None, None) => Content::Header(""),
        }
    }
}

pub(super) struct Diff {
    pub view: SurfaceView<Rows, Draw>,
    draw: Arc<Draw>,
    pool: Arc<Pool>,
    rows: Rows,
    serial: u64,
}

impl Diff {
    pub fn new(cx: &Context) -> Self {
        let draw = Arc::new(Draw(Arc::clone(&cx.shapes)));
        let mut surface = Surface::new(Arc::clone(&draw), &cx.pool);
        surface.set_rows(Rows::default(), &[]);
        let mut view = SurfaceView::new(VIEW, surface);
        view.set_line_height(LINE_HEIGHT);
        view.enable_selection(Paint::indexed(role::FIND), copy);
        Self {
            view,
            draw,
            pool: Arc::clone(&cx.pool),
            rows: Rows::default(),
            serial: 0,
        }
    }

    /// Takes `count` ids and returns the first.
    fn ids(&mut self, count: usize) -> u64 {
        let first = self.serial + 1;
        self.serial += count as u64;
        first
    }

    /// The rows of a file: a heading, `notes`, then `patch`.
    fn file_rows(
        &mut self,
        title: Arc<FileTitle>,
        notes: Vec<Arc<str>>,
        patch: Option<Arc<PreparedPatch>>,
        split: bool,
    ) -> FileRows {
        let mut rows = FileRows {
            title,
            heading: self.ids(1),
            rev: 1,
            first: 0,
            notes,
            patch,
            split,
            ready: true,
        };
        rows.first = self.ids(rows.body());
        rows
    }

    /// A large replacement is cheaper as one insert on a new surface.
    /// For small previews, looking up a few rows costs less than a new
    /// surface's retirement buffers.
    fn replace_rows(&mut self, rows: Rows) {
        let change = Change {
            old: 0..self.rows.len(),
            new: 0..rows.len(),
        };
        let surface = self.view.surface_mut();
        if rows.len() <= SMALL_STACK_ROWS && self.rows.len() <= SMALL_STACK_ROWS {
            surface.set_rows(rows.clone(), &[change]);
        } else {
            let mut built = Surface::new(Arc::clone(&self.draw), &self.pool);
            built.fill(rows.clone(), [], surface.estimate_width());
            surface.adopt(&mut built, &[change]);
        }
        self.rows = rows;
    }

    /// One file of a pull request, headed as the reader heads its files.
    pub(super) fn show_pull_patch(&mut self, file: &File, patch: Option<&PullPatch>) {
        let title = Arc::new(FileTitle::new(file, 0));
        let patch = patch.map(|patch| Arc::clone(&patch.rows));
        let rows = self.file_rows(title, Vec::new(), patch, false);
        self.replace_rows(Rows::new(vec![rows]));
        self.view.surface_mut().scroll_to_top();
    }

    /// Display recorded per-call patches without a Git source or a refresh.
    pub(super) fn show_recorded(&mut self, files: &[ev_live::row::RecordedFile]) {
        use ev_live::row::DiffKind;
        const NONE: &str = "No patch recorded";
        let mut all = Vec::with_capacity(files.len());
        for (index, file) in files.iter().enumerate() {
            let title = FileTitle {
                path: Arc::clone(&file.file.path),
                added: file.file.added,
                removed: file.file.removed,
                ruled: index > 0,
            };
            let mut rows = PatchRows::new(&file.file.path);
            if file.patches.is_empty() {
                rows.header(NONE);
            }
            for (at, patch) in file.patches.iter().enumerate() {
                if file.patches.len() > 1 {
                    rows.header(&format!("Edit {} of {}", at + 1, file.patches.len()));
                }
                if !patch
                    .iter()
                    .any(|chunk| !chunk.lines.is_empty() || chunk.omitted != 0)
                {
                    rows.header(NONE);
                }
                for chunk in patch {
                    for (at, line) in chunk.lines.iter().enumerate() {
                        let text = chunk.line_text(line);
                        let sign = match line.kind {
                            DiffKind::Hunk => {
                                rows.header(text);
                                continue;
                            }
                            DiffKind::Context => b' ',
                            DiffKind::Added => b'+',
                            DiffKind::Removed => b'-',
                        };
                        let old = (line.old != 0).then_some(u64::from(line.old));
                        let new = (line.new != 0).then_some(u64::from(line.new));
                        let mark = chunk.mark_of(at).cloned().unwrap_or_default();
                        rows.line(old, new, sign, text, mark);
                    }
                    if chunk.omitted > 0 {
                        rows.header(&format!("{} patch lines were not recorded", chunk.omitted));
                    }
                }
            }
            let patch = Arc::new(PreparedPatch::of(rows));
            all.push(self.file_rows(Arc::new(title), Vec::new(), Some(patch), false));
        }
        self.replace_rows(Rows::new(all));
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
        if reset || self.rows.files.len() != files.len() {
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

    /// Rebuilds the format while keeping the source row at the top.
    pub(super) fn reformat_stack(
        &mut self,
        files: &[File],
        patches: &super::StackPatches,
        split: bool,
    ) {
        let rows = self.stack_rows(files, patches, split);
        let surface = self.view.surface();
        let destination = match surface.anchor() {
            Anchor::Row { id, .. } => surface
                .row_index(id)
                .and_then(|at| self.format_row(at, &rows)),
            Anchor::Tail => None,
        };
        self.replace_rows(rows);
        let surface = self.view.surface_mut();
        if let Some(top) = destination.and_then(|id| surface.row_content_top(id)) {
            surface.set_external_offset(top);
        } else {
            surface.scroll_to_top();
        }
    }

    fn format_row(&self, at: usize, rows: &Rows) -> Option<u64> {
        let file = self.rows.file_at(at)?;
        let old = self.rows.files.get(file)?;
        let new = rows.files.get(file)?;
        let row = || {
            let patch = old.patch.as_ref()?;
            if !Arc::ptr_eq(patch, new.patch.as_ref()?) {
                return None;
            }
            let at = (at - self.rows.starts[file]).checked_sub(1 + old.notes.len())?;
            // Both formats share the unified rows. Prefer the before side
            // when a split row has two different lines, like worker adoption.
            let at = if old.split {
                let pair = patch.split.get(at)?;
                pair.old.or(pair.new)? as usize
            } else {
                let at = u32::try_from(at).ok()?;
                patch
                    .split
                    .iter()
                    .position(|pair| pair.old == Some(at) || pair.new == Some(at))?
            };
            Some(new.first + (new.notes.len() + at) as u64)
        };
        Some(row().unwrap_or(new.heading))
    }

    /// Shows another list of files, where `from` names the group each one
    /// had, in ascending order, or none for a new one. The rows of a kept
    /// file stay, and so does the reader. False when other files show.
    pub(super) fn relist(&mut self, files: &[File], from: &[Option<usize>], split: bool) -> bool {
        let old = self.rows.clone();
        if from.iter().flatten().any(|&was| was >= old.files.len()) {
            return false;
        }
        let mut rows: Vec<FileRows> = Vec::with_capacity(files.len());
        let mut changes = Vec::new();
        // the old rows up to here are kept or in a change
        let mut read = 0;
        // the new rows so far
        let mut at = 0;
        for (index, file) in files.iter().enumerate() {
            let Some(kept) = from[index].and_then(|was| Some((was, old.files.get(was)?))) else {
                let fresh = self.stack_file(index, file, None, split);
                let end = at + 1 + fresh.body();
                rows.push(fresh);
                changes.push(Change {
                    old: read..read,
                    new: at..end,
                });
                at = end;
                continue;
            };
            let (was, before) = kept;
            let span = old.span(was);
            let mut kept = before.clone();
            let mut first = span.start;
            let mut fresh = at;
            if !before.title.heads(file, index) {
                kept.title = Arc::new(FileTitle::new(file, index));
                kept.rev += 1;
                first += 1;
                fresh += 1;
            }
            if read != first || fresh != at {
                changes.push(Change {
                    old: read..first,
                    new: at..fresh,
                });
            }
            at += span.len();
            read = span.end;
            rows.push(kept);
        }
        if read != old.len() {
            changes.push(Change {
                old: read..old.len(),
                new: at..at,
            });
        }
        self.rows = Rows::new(rows);
        self.view
            .surface_mut()
            .set_rows(self.rows.clone(), &changes);
        true
    }

    fn splice_stack_groups<'a>(
        &mut self,
        files: &[File],
        split: bool,
        groups: impl IntoIterator<Item = (usize, &'a Arc<PreparedPatch>)>,
        mut visit: impl FnMut(),
    ) {
        let mut arrived = Vec::new();
        for (index, patch) in groups {
            visit();
            if self.patch_ready(index) {
                continue;
            }
            let Some((file, rows)) = files.get(index).zip(self.rows.files.get(index)) else {
                continue;
            };
            let rows = rows.clone();
            arrived.push((index, self.with_patch(rows, file, patch, split)));
        }
        if arrived.is_empty() {
            return;
        }
        let changes = self.rows.replace(arrived);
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
        patch: &Arc<PreparedPatch>,
        split: bool,
    ) {
        let Some(rows) = self.rows.files.get(index).cloned() else {
            return;
        };
        let rows = self.with_patch(rows, file, patch, split);
        let changes = self.rows.replace(vec![(index, rows)]);
        self.view
            .surface_mut()
            .set_rows(self.rows.clone(), &changes);
    }

    fn stack_rows(&mut self, files: &[File], patches: &super::StackPatches, split: bool) -> Rows {
        let rows = files
            .iter()
            .enumerate()
            .map(|(index, file)| self.stack_file(index, file, patches.get(&index), split))
            .collect();
        Rows::new(rows)
    }

    fn stack_file(
        &mut self,
        index: usize,
        file: &File,
        patch: Option<&Arc<PreparedPatch>>,
        split: bool,
    ) -> FileRows {
        let body = stack_body(file, patch);
        let ready = body.is_some();
        let (notes, patch) = body.unwrap_or_default();
        // another format heads the same files
        let shown = self.rows.files.get(index).map(|shown| &shown.title);
        let title = match shown {
            Some(title) if title.heads(file, index) => Arc::clone(title),
            _ => Arc::new(FileTitle::new(file, index)),
        };
        FileRows {
            ready,
            ..self.file_rows(title, notes, patch, split)
        }
    }

    /// `rows` with new rows for `patch` below the same heading.
    fn with_patch(
        &mut self,
        rows: FileRows,
        file: &File,
        patch: &Arc<PreparedPatch>,
        split: bool,
    ) -> FileRows {
        let (notes, patch) = stack_body(file, Some(patch)).unwrap_or_default();
        let mut rows = FileRows {
            notes,
            patch,
            split,
            ready: true,
            ..rows
        };
        rows.first = self.ids(rows.body());
        rows
    }

    pub(super) fn heading_id(&self, index: usize) -> Option<u64> {
        Some(self.rows.files.get(index)?.heading)
    }

    /// Whether the row the page is held at is in file `index`.
    pub(super) fn anchored_in(&self, index: usize) -> bool {
        let surface = self.view.surface();
        let Anchor::Row { id, .. } = surface.anchor() else {
            return false;
        };
        let file = surface.row_index(id).and_then(|at| self.rows.file_at(at));
        file == Some(index)
    }

    pub(super) fn patch_ready(&self, index: usize) -> bool {
        self.rows.files.get(index).is_some_and(|file| file.ready)
    }

    pub(super) fn visible_files(&self) -> Range<usize> {
        let layout = self.view.layout();
        let rows = layout.map_or(0..0, |layout| layout.rows_in_view.clone());
        let last = rows.end.checked_sub(1).filter(|&last| last >= rows.start);
        last.and_then(|last| Some(self.rows.file_at(rows.start)?..self.rows.file_at(last)? + 1))
            .unwrap_or_default()
    }

    pub fn waiting(&self) -> Option<usize> {
        self.visible_files().find(|&file| !self.patch_ready(file))
    }

    fn sticky_row(&self, reader_top: f32) -> Option<(&FileRows, Rect, Rect)> {
        let index = self.leading_file()?;
        let file = self.rows.files.get(index)?;
        let surface = self.view.surface();
        let view = surface.shown_viewport();
        let natural = surface.row_top(file.heading)?;
        let next = self
            .heading_id(index + 1)
            .and_then(|id| surface.row_top(id));
        let rect = sticky_rect(view, natural, next, reader_top)?;
        Some((file, rect, view))
    }

    fn leading_file(&self) -> Option<usize> {
        self.rows.file_at(self.view.layout()?.rows_in_view.start)
    }
}

/// What stands below a file's heading. None until its patch is read.
type Body = (Vec<Arc<str>>, Option<Arc<PreparedPatch>>);

fn stack_body(file: &File, patch: Option<&Arc<PreparedPatch>>) -> Option<Body> {
    let mut notes: Vec<Arc<str>> = Vec::new();
    if let Some(mode) = &file.mode {
        notes.push(format!("File mode {} → {}", mode.before, mode.after).into());
    }
    let conflicted = file.status == FileStatus::Conflicted;
    if conflicted || file.unreadable_path {
        if conflicted {
            notes.push("Unresolved conflict. No two-tree diff is available.".into());
        }
        if file.unreadable_path {
            notes.push("The filename is not UTF-8. Preview unavailable.".into());
        }
    } else if file.binary {
        notes.push("Binary file changed.".into());
    } else {
        let patch = patch?;
        if let Some(message) = &patch.unavailable {
            notes.push(Arc::clone(message));
        } else if patch.unreadable {
            notes.push("The file contents are not UTF-8. Preview unavailable.".into());
        } else {
            if patch.empty && file.mode.is_none() {
                notes.push(empty_message(file).into());
            }
            return Some((notes, Some(Arc::clone(patch))));
        }
    }
    Some((notes, None))
}

pub(super) fn empty_message(file: &File) -> &'static str {
    match file.status {
        FileStatus::Added => "Empty file added.",
        FileStatus::Deleted => "Empty file deleted.",
        _ => "No text changes.",
    }
}

/// How many lines the patch leaves out before a hunk, by the new side.
fn skipped(next: &mut u64, start: u64, count: u64) -> u64 {
    // a hunk that adds no line is placed after the line it names
    let first = start.saturating_add(u64::from(count == 0));
    let gap = first.saturating_sub(*next);
    *next = first.saturating_add(count);
    gap
}

/// Pairs the removed and added lines of each change in order.
fn mark_rows(text: &str, rows: &mut [PatchRow]) {
    let sign = |row: &PatchRow| match row {
        PatchRow::Line(line) => line.sign,
        _ => 0,
    };
    let mut at = 0;
    while at < rows.len() {
        let removed = rows[at..]
            .iter()
            .take_while(|row| sign(row) == b'-')
            .count();
        let added = rows[at + removed..]
            .iter()
            .take_while(|row| sign(row) == b'+')
            .count();
        let (old, new) = rows[at..at + removed + added].split_at_mut(removed);
        for pair in old.iter_mut().zip(new) {
            if let (PatchRow::Line(old), PatchRow::Line(new)) = pair {
                mark_pair(text, old, new);
            }
        }
        at += (removed + added).max(1);
    }
}

fn mark_pair(text: &str, old: &mut PatchLine, new: &mut PatchLine) {
    let (before, after) = (text_at(text, &old.text), text_at(text, &new.text));
    if before.len() > RICH_LINE || after.len() > RICH_LINE {
        return;
    }
    // shared indentation is no likeness: compare what follows it
    let indent = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b && matches!(a, b' ' | b'\t'))
        .count();
    let (before, after) = (&before[indent..], &after[indent..]);
    let Some((a, b)) = changed_words(before, after) else {
        return;
    };
    let (a, b) = whole_words(before, after, a, b);
    let shift = |range: Range<usize>| {
        u32::try_from(indent + range.start).unwrap_or(0)
            ..u32::try_from(indent + range.end).unwrap_or(0)
    };
    old.mark = shift(a);
    new.mark = shift(b);
}

/// Widens the changed middle so that it does not begin or end inside a word.
fn whole_words(
    old: &str,
    new: &str,
    a: Range<usize>,
    b: Range<usize>,
) -> (Range<usize>, Range<usize>) {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let opens = |text: &str, start| text[start..].chars().next().is_some_and(word);
    let closes = |text: &str, end| text[..end].chars().next_back().is_some_and(word);
    // the compared prefix and suffix can have different raw lengths
    // on each side: a tab compared equal to four spaces.
    let widen_start = opens(old, a.start) || opens(new, b.start);
    let widen_end = closes(old, a.end) || closes(new, b.end);
    let widen = |text: &str, mut range: Range<usize>| {
        if widen_start {
            range.start = text[..range.start].trim_end_matches(word).len();
        }
        if widen_end {
            range.end = text.len() - text[range.end..].trim_start_matches(word).len();
        }
        range
    };
    (widen(old, a), widen(new, b))
}

fn unified_rows(patch: &Patch) -> PatchRows {
    const FINAL_NEWLINE: [&str; 3] = [
        "No final newline before this change.",
        "No final newline after this change.",
        "No final newline on either side.",
    ];
    const LABEL: usize = "18446744073709551615 unmodified lines · ".len();
    let mut items = PatchRows::new(&patch.diff.path);
    // room for the labels too: a text that outgrows its size doubles, and
    // stays so for as long as the review lasts
    let hunks = &patch.diff.hunks;
    if hunks.is_empty()
        && patch.diff.more == 0
        && !patch.no_newline_before
        && !patch.no_newline_after
    {
        return items;
    }
    let lines = || hunks.iter().flat_map(|hunk| &hunk.lines);
    let sections: usize = hunks.iter().map(|hunk| hunk.section.len() + LABEL).sum();
    items.rows.reserve(lines().count() + hunks.len() + 2);
    items
        .text
        .reserve(lines().map(String::len).sum::<usize>() + sections + 2 * LABEL);
    if patch.no_newline_before || patch.no_newline_after {
        let index =
            usize::from(patch.no_newline_before) + 2 * usize::from(patch.no_newline_after) - 1;
        items.header(FINAL_NEWLINE[index]);
    }
    let mut next = 1;
    for hunk in &patch.diff.hunks {
        let gap = skipped(&mut next, hunk.new_start, hunk.new_lines);
        items.gap(gap, hunk.section.trim());
        let (mut old, mut new) = (hunk.old_start, hunk.new_start);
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
            items.line(before, after, sign.as_bytes()[0], text, 0..0);
        }
    }
    if patch.diff.more != 0 {
        items.header(&format!("{} more lines omitted", patch.diff.more));
    }
    items.mark();
    items
}

fn split_rows(unified: &[PatchRow]) -> Vec<Pair> {
    let mut items = Vec::new();
    // a change is its removed lines, then its added ones
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    for (at, row) in (0_u32..).zip(unified) {
        match row {
            PatchRow::Line(PatchLine {
                old: Some(_),
                new: None,
                ..
            }) => removed.push(at),
            PatchRow::Line(PatchLine {
                old: None,
                new: Some(_),
                ..
            }) => added.push(at),
            _ => {
                flush(&mut items, &mut removed, &mut added);
                items.push(Pair {
                    old: Some(at),
                    new: Some(at),
                });
            }
        }
    }
    flush(&mut items, &mut removed, &mut added);
    items
}

fn flush(items: &mut Vec<Pair>, old: &mut Vec<u32>, new: &mut Vec<u32>) {
    let len = old.len().max(new.len());
    let (mut old, mut new) = (old.drain(..), new.drain(..));
    items.extend((0..len).map(|_| Pair {
        old: old.next(),
        new: new.next(),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contents(patch: &PreparedPatch) -> impl Iterator<Item = Content<'_>> {
        (0..patch.len(false)).map(|at| patch.content(at, false))
    }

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
        let coordinates = contents(&patch.rows)
            .filter_map(|row| match row {
                Content::Unified(old, new, _) => Some((old, new)),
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
        assert!(matches!(
            patch.rows.content(0, false),
            Content::Gap("10 unmodified lines · function")
        ));
    }

    fn hunk(new_start: u64, new_lines: u64, section: &str, lines: &[&str]) -> ev_protocol::Hunk {
        ev_protocol::Hunk {
            old_start: new_start,
            old_lines: new_lines,
            new_start,
            new_lines,
            section: section.into(),
            lines: lines.iter().map(ToString::to_string).collect(),
        }
    }

    fn rows_of(hunks: Vec<ev_protocol::Hunk>) -> PreparedPatch {
        PreparedPatch::new(&Patch {
            diff: ev_protocol::DiffFacts {
                path: "a.py".into(),
                hunks,
                more: 0,
            },
            ..Patch::default()
        })
    }

    #[test]
    fn a_walk_yields_the_rows_that_get_yields() {
        let patch = Arc::new(rows_of(vec![
            hunk(1, 2, "", &[" a", "-b", "+c"]),
            hunk(9, 2, "", &["-x", "-y", "+z"]),
        ]));
        let file = |at: u64, notes: usize, patch: Option<&Arc<PreparedPatch>>| FileRows {
            title: Arc::new(FileTitle {
                path: "a.py".into(),
                added: 1,
                removed: 1,
                ruled: false,
            }),
            heading: at * 100,
            rev: 1,
            first: at * 100 + 1,
            notes: vec!["note".into(); notes],
            patch: patch.cloned(),
            split: at.is_multiple_of(2),
            ready: true,
        };
        let rows = Rows::new(vec![
            file(1, 0, None),
            file(2, 0, Some(&patch)),
            file(3, 1, None),
            file(4, 2, Some(&patch)),
            file(5, 1, Some(&patch)),
            file(6, 0, None),
        ]);
        let split = |item: &Item| matches!(item.source, Source::Patch { split: true, .. });
        assert!((0..rows.len()).any(|at| split(&rows.get(at).unwrap())));
        assert!(
            (0..rows.len())
                .any(|at| { matches!(rows.get(at).unwrap().content(), Content::Unified(..)) })
        );
        for rows in [&rows, &Rows::default()] {
            for start in 0..rows.len() + 2 {
                for end in start..rows.len() + 3 {
                    let walked: Vec<_> = rows.walk(start..end).collect();
                    let got: Vec<_> = (start..end).filter_map(|at| rows.get(at)).collect();
                    assert_eq!(walked.len(), got.len(), "{start}..{end}");
                    for (walked, got) in walked.iter().zip(&got) {
                        assert_eq!((walked.id(), walked.rev()), (got.id(), got.rev()));
                        assert_eq!(walked.depth(), got.depth());
                        assert_eq!(walked.content(), got.content());
                        assert_eq!(walked.shares_split_line(), got.shares_split_line());
                    }
                }
            }
        }
    }

    #[test]
    fn hunks_say_how_many_lines_they_skip_and_nothing_when_none() {
        let rows = rows_of(vec![
            hunk(1, 2, "", &[" a", " b"]),
            hunk(4, 1, "def main():", &[" d"]),
            // a pure removal names the line before it
            hunk(9, 0, "", &["-x"]),
        ]);
        let gaps: Vec<_> = contents(&rows)
            .filter_map(|row| match row {
                Content::Gap(label) => Some(label),
                _ => None,
            })
            .collect();
        assert_eq!(
            gaps,
            ["1 unmodified line · def main():", "5 unmodified lines"]
        );
        assert!(matches!(rows.content(0, false), Content::Unified(..)));
    }

    fn marked(removed: &str, added: &str) -> (String, String) {
        let rows = rows_of(vec![hunk(
            1,
            1,
            "",
            &[&format!("-{removed}"), &format!("+{added}")],
        )]);
        let words: Vec<_> = contents(&rows)
            .filter_map(|row| match row {
                Content::Unified(_, _, line) => {
                    Some(line.text[line.mark.start as usize..line.mark.end as usize].to_owned())
                }
                _ => None,
            })
            .collect();
        (words[0].clone(), words[1].clone())
    }

    #[test]
    fn replaced_lines_mark_whole_words_and_unlike_lines_mark_none() {
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(
            marked("import sys", "import argparse"),
            pair("sys", "argparse")
        );
        assert_eq!(
            marked("    for word in text:", "    for token in text:"),
            pair("word", "token")
        );
        assert_eq!(marked("x.get(a)", "x.gets(a)"), pair("get", "gets"));
        assert_eq!(marked("call(a)", "call(a, b)"), pair("", ", b"));
        assert_eq!(
            marked("        counts = {}", "        return total"),
            pair("", "")
        );
        let long = "x".repeat(RICH_LINE);
        assert_eq!(
            marked(&format!("{long}a"), &format!("{long}b")),
            pair("", "")
        );
        assert_eq!(marked("é = 1", "é = 22"), pair("1", "22"));
    }

    #[test]
    fn diff_marks_keep_each_sides_utf8_offsets() {
        assert_eq!(marked("x\téé-", "x    éé+"), ("-".into(), "+".into()));
        assert_eq!(
            marked("x\tcafé()", "x    cafès()"),
            ("café".into(), "cafès".into())
        );
    }

    #[test]
    fn split_context_shares_runs_but_keeps_the_two_selection_groups() {
        use ev_draw::{
            arena::{Arena, HeapBlocks},
            atlas::Atlas,
            text::FixedShaper,
        };

        let patch = Arc::new(rows_of(vec![hunk(
            1,
            3,
            "",
            &["-same", "+same", "+extra", " value = 'café'"],
        )]));
        let make = |at, split| Item {
            id: at as u64 + 1,
            rev: 1,
            source: Source::Patch {
                patch: Arc::clone(&patch),
                at,
                split,
            },
        };
        assert!(!make(0, true).shares_split_line());
        assert!(!make(1, true).shares_split_line());
        assert!(!make(2, false).shares_split_line());
        let context = make(2, true);
        assert!(context.shares_split_line());
        let Content::Split(Some(old), Some(new)) = context.content() else {
            panic!("context must appear on both sides");
        };
        assert_eq!((old.number, new.number), (2, 3));
        let style = Type::MONO.style(&FixedShaper, role::TEXT);
        assert_eq!(line_runs(&old, style), line_runs(&new, style));

        let atlas = Atlas::default();
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 16);
        let draw = Draw(Arc::new(ShapeCache::new(1 << 20)));
        let mut builder = ChunkBuilder::new();
        let mut cx = PrepareCx {
            builder: &mut builder,
            shaper: &FixedShaper,
            atlas: &atlas,
            arena: &arena,
            scale: Scale(1.0),
            width: 500.0,
        };
        let prepared = draw.prepare(&context, &mut cx);
        let selectable: Vec<_> = prepared
            .chunk
            .texts()
            .iter()
            .filter(|text| text.selection_start.is_some())
            .collect();
        assert_eq!(selectable.len(), 2);
        assert_eq!(
            (selectable[0].selection_group, selectable[1].selection_group),
            (0, 1)
        );
        assert_ne!(
            selectable[0].selection_bounds,
            selectable[1].selection_bounds
        );
        assert_eq!(selectable[0].shaped.source(), selectable[1].shaped.source());
        for side in [0, 1] {
            let mut copied = String::new();
            assert!(copy(&context, None, 0..u32::MAX, side, false, &mut copied));
            assert_eq!(copied, "value = 'café'");
        }
    }

    #[test]
    fn split_copy_keeps_each_side_and_its_blank_lines() {
        let patch = Arc::new(rows_of(vec![hunk(
            1,
            2,
            "",
            &["-", "-before", "+right", "+after"],
        )]));
        let [first, next] = [0, 1].map(|at| Item {
            id: at as u64 + 1,
            rev: 1,
            source: Source::Patch {
                patch: Arc::clone(&patch),
                at,
                split: true,
            },
        });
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

#[cfg(test)]
mod steps_tests;

#[cfg(test)]
mod relist_tests {
    use super::*;
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::text::{FixedShaper, Shaper};
    use ev_ui::surface::Pool;

    pub(super) fn diff() -> Diff {
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let atlas = Atlas::default();
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 14);
        Diff::new(&Context {
            pool: Arc::new(Pool::inline(
                Arc::clone(&shaper),
                atlas.clone(),
                arena.clone(),
            )),
            shaper,
            shapes: Arc::new(ShapeCache::new(0)),
            atlas,
            arena,
            scale: 1.0,
            waker: ev_host::Waker::new(Arc::default(), Arc::new(|| {})),
            appearance: ev_host::Appearance::Dark,
        })
    }

    fn file(name: usize, added: u64) -> File {
        File {
            path: format!("{name}.txt"),
            status: FileStatus::Modified,
            added,
            removed: 0,
            binary: name == 2,
            unreadable_path: false,
            mode: None,
        }
    }

    #[test]
    fn a_heading_at_the_top_stays_there_with_new_counts() {
        let patch = Arc::new(PreparedPatch::unavailable("the patch"));
        let read = (0..2).map(|at| (at, Arc::clone(&patch))).collect();
        let mut diff = diff();
        diff.show_stack_observed(&[file(0, 1), file(1, 1)], &read, false, true, None, || {});
        let heading = |diff: &Diff| Anchor::Row {
            id: diff.heading_id(1).unwrap(),
            offset: 0.0,
        };
        let at = heading(&diff);
        diff.view.surface_mut().scroll_to(at);
        assert!(diff.relist(&[file(0, 1), file(1, 2)], &[Some(0), Some(1)], false));
        assert_eq!(diff.view.surface().anchor(), heading(&diff));
    }

    /// Every list of four files to every other one, where the first of the
    /// new list has new counts: the rows are those of a list made afresh.
    #[test]
    fn a_new_list_has_the_rows_of_one_made_afresh() {
        let list = |set: usize| (0..4).filter(move |name| set & (1 << name) != 0);
        for (old, new) in (0..16).flat_map(|old| (0..16).map(move |new| (old, new))) {
            let patch = Arc::new(PreparedPatch::unavailable("the patch"));
            let before: Vec<File> = list(old).map(|name| file(name, 1)).collect();
            let after: Vec<File> = list(new)
                .enumerate()
                .map(|(at, name)| file(name, if at == 0 { 2 } else { 1 }))
                .collect();
            let from: Vec<Option<usize>> = list(new)
                .map(|name| list(old).position(|was| was == name))
                .collect();
            let read = (0..before.len())
                .map(|at| (at, Arc::clone(&patch)))
                .collect();
            let kept = (0..after.len())
                .filter(|&at| from[at].is_some())
                .map(|at| (at, Arc::clone(&patch)))
                .collect();

            let mut moved = diff();
            moved.show_stack_observed(&before, &read, false, true, None, || {});
            assert!(moved.relist(&after, &from, false));
            let mut fresh = diff();
            fresh.show_stack_observed(&after, &kept, false, true, None, || {});
            let rows = |diff: &Diff| -> Vec<String> {
                let rows = &diff.rows;
                (0..rows.len())
                    .map(|at| {
                        let row = rows.get(at).unwrap();
                        format!("{:?} {:?}", rows.file_at(at), row.content())
                    })
                    .collect()
            };
            assert_eq!(rows(&moved), rows(&fresh), "{old:04b} to {new:04b}");
            let ready = |diff: &Diff| -> Vec<bool> {
                diff.rows.files.iter().map(|file| file.ready).collect()
            };
            assert_eq!(ready(&moved), ready(&fresh), "{old:04b} to {new:04b}");
            for at in 0..moved.rows.len() {
                let row = moved.rows.get(at).unwrap();
                assert_eq!(moved.view.surface().row_index(row.id), Some(at));
            }
        }
    }
}
