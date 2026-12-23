//! The Markdown preview of a file tab: a read-only rendering of the
//! editor's text as it stands, unsaved edits included, for `.md` and
//! `.markdown` files.
//!
//! The rows are the feed's own: the data plane derives the document
//! ([`ev_live::row::document`]) with the parser that makes an answer's
//! rows, and this view shows them on the feed's surface with the feed's
//! painter, in the reading column, so a README reads as an answer does.
//! Two kinds of rows are the preview's own and are painted here: a field
//! of the front matter (its key in `label` `text_3`, its value in `ui`
//! `text`, no box) and a note under a block, one `caption` line. Both are
//! one line tall, so their estimate is their height.
//!
//! The derivation runs on the hub's runtime, never on the UI thread: a
//! frame that finds the editor's text at a revision the preview has not
//! asked for asks for it, one request at a time, tied to the preview (its
//! generation) and to the revision. The worker fills the entire surface
//! index. A completed candidate waits until paint knows the current
//! preview area; matching geometry and reader state let the UI adopt
//! that index while keeping the anchor and chunks near the view. Stale
//! candidates and displaced indices retire on the runtime, under the
//! same bounded policy as whole-preview teardown.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ev_draw::chunk::Chunk;
use ev_draw::color::Paint;
use ev_draw::geom::{Point, Size};
use ev_draw::text::TextStyle;
use ev_edit::highlight::Span;
use ev_live::row::document::{self, Document, Field, Piece};
use ev_live::row::model::BlockKind;
use ev_live::{Hub, RowBody, SessionKey, Tree};
use ev_ui::surface::{Anchor, Change, Prepare, PrepareCx, Prepared, Row, RowList, Surface};
use ev_ui::{Context, FrameRequest, Id, SurfaceView};
use rustc_hash::FxHashMap;

use crate::feed::FeedPrepare;
use crate::feed::model::{FeedList, FeedRow, Folds};
use crate::feed::search::{Back, Look, Search};
use crate::pictures::Pictures;
use crate::text::{ellipsize, run};
use crate::theme::{Styles, Type, role, space};

pub(crate) mod adopt;
pub(crate) mod expanded;
pub(crate) mod images;
pub use images::{Answer as RasterAnswer, RasterPaint};
mod keys;
mod retire;
#[cfg(feature = "probe")]
pub use adopt::Preparation;
use adopt::{Built, Candidate, FileRevision, Request};
use keys::DiagramKeys;
#[cfg(feature = "probe")]
pub use retire::CloseStats;
pub(crate) use retire::{RetiredTiles, Retirement, TileRetirement};

/// The width of a front-matter key, before its value.
pub const KEY_WIDTH: f32 = 120.0;
/// What the preview leaves above its first row: with the first row's own
/// gap of 16, the text starts 24 below the header.
pub const TOP: f32 = space::S8;
/// The words of a document that is still being read.
pub const PREPARING: &str = "Preparing preview...";
/// The words of a document with nothing to show.
pub const EMPTY: &str = "Empty Markdown document";

/// Whether `path` is a file the preview shows: `.md` or `.markdown`.
pub fn is_markdown(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| {
        ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
    })
}

/// The text of a snapshot of the editor's buffer, chunk by chunk.
pub fn text_of(snapshot: &ev_edit::buffer::Snapshot) -> String {
    let mut out = String::with_capacity(snapshot.len());
    let mut at = 0;
    // the rope may hand its last chunk for the end itself: stop there
    while at < snapshot.len() {
        let Some((chunk, start)) = snapshot.chunk_at(at) else {
            break;
        };
        out.push_str(&chunk[at - start..]);
        at = start + chunk.len();
    }
    out
}

/// A row of the preview's surface.
#[derive(Clone)]
pub enum PreviewRow {
    /// A row of the feed's Markdown, with prepared syntax on a code fence.
    Feed(FeedRow, Option<CodePaint>),
    /// A workspace image of this document.
    Raster(FeedRow, RasterPaint),
    /// A field of the front matter; `first` when no field is above it.
    Field {
        id: u64,
        field: Arc<Field>,
        first: bool,
    },
    /// A note under the block above it.
    Notice { id: u64, text: Arc<str> },
}

impl Row for PreviewRow {
    fn id(&self) -> u64 {
        match self {
            PreviewRow::Feed(row, _) | PreviewRow::Raster(row, _) => row.id(),
            PreviewRow::Field { id, .. } | PreviewRow::Notice { id, .. } => *id,
        }
    }

    fn rev(&self) -> u32 {
        match self {
            PreviewRow::Feed(row, syntax) => {
                // the row's text can stay the same while the fence around it
                // changes how its tokens are colored.
                row.rev() ^ syntax.as_ref().map_or(0, |syntax| syntax.stamp)
            }
            PreviewRow::Raster(row, _) => row.rev() ^ (1 << 30),
            // the id is made from the content; the gap is all that moves
            PreviewRow::Field { first, .. } => 1 + u32::from(*first),
            PreviewRow::Notice { .. } => 1,
        }
    }

    fn depth(&self) -> u8 {
        match self {
            PreviewRow::Feed(row, _) | PreviewRow::Raster(row, _) => row.depth(),
            _ => 0,
        }
    }
}

impl crate::diagram::pose::PoseRow for PreviewRow {
    fn diagram_rev(&self) -> Option<u32> {
        match self {
            PreviewRow::Feed(row, _) => {
                crate::diagram::pose::PoseRow::diagram_rev(row).map(|_| self.rev())
            }
            _ => None,
        }
    }
}

/// The syntax spans drawn in a code row and their paint revision.
#[derive(Clone)]
pub struct CodePaint {
    spans: Arc<[Span]>,
    stamp: u32,
}

#[derive(Default)]
struct CodeSyntax {
    // a key with no paint is still a row of an admitted fence
    rows: FxHashMap<u64, Option<CodePaint>>,
    // only a fence head with later chunks has an entry
    tails: FxHashMap<u64, Arc<[u64]>>,
}

/// The pieces of a document over the feed's list of its rows.
#[derive(Clone)]
pub struct PreviewList {
    doc: Arc<Document>,
    feed: FeedList,
    syntax: Option<Arc<CodeSyntax>>,
    images: Arc<images::Assets>,
}

impl PreviewList {
    fn new(doc: Arc<Document>, feed: FeedList) -> Self {
        Self {
            doc,
            feed,
            syntax: None,
            images: Arc::default(),
        }
    }

    /// The feed's list of the rows.
    pub fn feed(&self) -> &FeedList {
        &self.feed
    }

    /// The document shown.
    pub fn document(&self) -> &Arc<Document> {
        &self.doc
    }

    /// The feed row index of the piece at `index`, when it is a row.
    pub fn feed_index(&self, index: usize) -> Option<usize> {
        match self.doc.pieces.get(index)? {
            Piece::Row(at) => Some(*at as usize),
            _ => None,
        }
    }

    /// The piece index of the feed row at `row`.
    pub fn piece_of_row(&self, row: usize) -> Option<usize> {
        self.doc
            .pieces
            .iter()
            .position(|p| matches!(p, Piece::Row(at) if *at as usize == row))
    }
}

impl RowList for PreviewList {
    type Row = PreviewRow;

    const READS_ABOVE: bool = true;

    fn len(&self) -> usize {
        self.doc.pieces.len()
    }

    fn get(&self, index: usize) -> Option<PreviewRow> {
        self.get_at(index, index.checked_sub(1))
    }

    fn get_at(&self, index: usize, above: Option<usize>) -> Option<PreviewRow> {
        let id = *self.doc.ids.get(index)?;
        Some(match self.doc.pieces.get(index)? {
            // a preview folds nothing: the row above a row is the one
            // before it in the document
            Piece::Row(at) => {
                let at = *at as usize;
                let row = self.feed.get_at(at, at.checked_sub(1))?;
                if let Some(paint) = self.images.paint(id) {
                    return Some(PreviewRow::Raster(row, paint));
                }
                let syntax = self
                    .syntax
                    .as_ref()
                    .and_then(|syntax| syntax.rows.get(&id))
                    .and_then(Option::as_ref)
                    .cloned();
                PreviewRow::Feed(row, syntax)
            }
            Piece::Field(field) => PreviewRow::Field {
                id,
                field: Arc::clone(field),
                first: !above
                    .and_then(|a| self.doc.pieces.get(a))
                    .is_some_and(|p| matches!(p, Piece::Field(_))),
            },
            Piece::Notice(text) => PreviewRow::Notice {
                id,
                text: Arc::clone(text),
            },
        })
    }
}

/// Paints the preview's rows: the feed's through the feed's painter, the
/// fields and notes here.
pub struct PreviewPrepare {
    pub feed: FeedPrepare,
}

impl PreviewPrepare {
    fn put(&self, cx: &mut PrepareCx<'_>, text: &str, style: TextStyle, at: Point) {
        if text.is_empty() {
            return;
        }
        let shaped = self.feed.shapes.shape(cx.shaper, text, &[run(text, style)]);
        let mut lines = ev_draw::text::Lines::default();
        shaped.wrap(None, &mut lines);
        cx.builder
            .text(at, &shaped, &Arc::new(lines), cx.shaper, cx.atlas, cx.scale);
    }

    fn finish(cx: &mut PrepareCx<'_>, height: f32) -> Prepared {
        let chunk: Chunk = cx.builder.finish(Size::new(cx.width, height), cx.arena);
        Prepared { height, chunk }
    }

    /// The gap above a field: 16 over the first, 4 between fields.
    fn field_gap(first: bool) -> f32 {
        if first { space::S16 } else { space::S4 }
    }
}

impl Prepare for PreviewPrepare {
    type Row = PreviewRow;

    fn estimate(&self, row: &PreviewRow, width: f32) -> f32 {
        match row {
            PreviewRow::Feed(row, _) => self.feed.estimate(row, width),
            PreviewRow::Raster(_, paint) => {
                let room = self.raster_width(width).1;
                let size = match paint {
                    RasterPaint::Stored(key) => self.feed.pictures.store().size(*key),
                    _ => None,
                };
                2.0 * space::S8
                    + size.map_or(2.0 * Type::UI.line, |size| images::fitted(room, size).1)
            }
            PreviewRow::Field { first, .. } => Self::field_gap(*first) + Type::UI.line,
            PreviewRow::Notice { .. } => space::S4 + Type::CAPTION.line,
        }
    }

    fn allow_inline(&self, row: &PreviewRow) -> bool {
        let PreviewRow::Feed(row, _) = row else {
            return true;
        };
        // a table row measures width candidates from across the table
        !matches!(row.body(), RowBody::Text(block) if matches!(block.kind, BlockKind::TableRow { .. }))
    }

    fn prepare(&self, row: &PreviewRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let (left, w) = self.feed.column(cx.width);
        let shapes = &self.feed.shapes;
        match row {
            PreviewRow::Feed(row, syntax) => {
                let spans = syntax
                    .as_ref()
                    .map_or(&[][..], |syntax| syntax.spans.as_ref());
                self.feed.prepare_with_syntax(row, spans, cx)
            }
            PreviewRow::Raster(row, paint) => self.paint_raster(row, paint, cx),
            PreviewRow::Field { field, first, .. } => {
                let top = Self::field_gap(*first);
                // one line: the key in the label role on the ui role's line,
                // so the two share a line box; the value after the key's
                // column, cut to the column
                let key = TextStyle {
                    line_height: Type::UI.line,
                    ..Type::LABEL.style(cx.shaper, role::TEXT_3)
                };
                let value = Type::UI.style(cx.shaper, role::TEXT);
                let shown = ellipsize(shapes, cx.shaper, &field.key, key, KEY_WIDTH - space::S8);
                self.put(cx, &shown, key, Point::new(left, top));
                let room = (w - KEY_WIDTH).max(0.0);
                let shown = ellipsize(shapes, cx.shaper, &field.value, value, room);
                self.put(cx, &shown, value, Point::new(left + KEY_WIDTH, top));
                Self::finish(cx, top + Type::UI.line)
            }
            PreviewRow::Notice { text, .. } => {
                let style = Type::CAPTION.style(cx.shaper, role::TEXT_3);
                let shown = ellipsize(shapes, cx.shaper, text, style, w);
                self.put(cx, &shown, style, Point::new(left, space::S4));
                Self::finish(cx, space::S4 + Type::CAPTION.line)
            }
        }
    }
}

/// What the runtime answers a preview: the document of the text at a
/// revision, or why there is none.
#[derive(Clone)]
pub struct Answer {
    /// The preview that asked.
    pub generation: u64,
    /// The revision of the editor's text it is of.
    pub revision: u64,
    pub result: Result<Derived, String>,
    /// The policy read for this preview, including a settings error.
    pub limits: Result<document::Limits, String>,
    ticket: u64,
    built: Arc<std::sync::Mutex<Option<Box<Built>>>>,
}

impl Answer {
    fn take_built(&self) -> Option<Box<Built>> {
        self.built
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    pub(crate) fn retire(self, hub: &Hub, retirement: &Retirement) {
        let built = self.take_built();
        self.retire_taken(built, hub, retirement);
    }

    fn retire_taken(self, built: Option<Box<Built>>, hub: &Hub, retirement: &Retirement) {
        if let Some(built) = built {
            retirement.built(hub, built);
        }
        if let Ok(derived) = self.result {
            derived.retire(hub);
        }
    }
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Answer")
            .field("generation", &self.generation)
            .field("revision", &self.revision)
            .field("ticket", &self.ticket)
            .field("limits", &self.limits)
            .field("pieces", &self.result.as_ref().map(|d| d.doc.len()))
            .finish_non_exhaustive()
    }
}

impl PartialEq for Answer {
    /// The same answer: for the same preview and revision, with the same
    /// document.
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.revision == other.revision
            && self.ticket == other.ticket
            && self.limits == other.limits
            && match (&self.result, &other.result) {
                (Ok(a), Ok(b)) => Arc::ptr_eq(&a.doc, &b.doc),
                (Err(a), Err(b)) => a == b,
                _ => false,
            }
    }
}

/// A document and how it differs from the one shown when it was asked.
#[derive(Clone)]
pub struct Derived {
    pub doc: Arc<Document>,
    /// The ids it was compared with, and the region that differs.
    pub base: Arc<[u64]>,
    pub change: Option<(Range<usize>, Range<usize>)>,
}

impl Derived {
    fn retire(self, hub: &Hub) {
        hub.retire((self.doc, self.base));
    }
}

/// Makes the document of `text`: the limits first, then the rows.
pub fn derive(text: &str, base: Arc<[u64]>) -> Result<Derived, String> {
    derive_with_limits(text, base, document::Limits::default())
}

fn derive_with_limits(
    text: &str,
    base: Arc<[u64]>,
    limits: document::Limits,
) -> Result<Derived, String> {
    let doc = document::derive_with_limits(text, limits)?;
    let change = document::changed(&base, &doc.ids);
    Ok(Derived {
        doc: Arc::new(doc),
        base,
        change,
    })
}

/// A gate a test closes to hold the derivations of a window's previews
/// on the runtime, and lets through one at a time: answers then arrive in
/// the order the test needs, with no sleep.
#[cfg(feature = "probe")]
#[derive(Clone, Default)]
pub struct Gate {
    permits: Arc<(std::sync::Mutex<Option<usize>>, std::sync::Condvar)>,
    last: Arc<std::sync::Mutex<Option<std::sync::Weak<Document>>>>,
    posted: Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>,
    entered: Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>,
    drops: Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<std::thread::ThreadId>>>>,
    build_last: Arc<std::sync::Mutex<Option<std::sync::Weak<()>>>>,
    build_drops: Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<std::thread::ThreadId>>>>,
}

#[cfg(feature = "probe")]
impl Gate {
    /// Observes destruction after a built surface's index and lists.
    pub fn build_drops(&self) -> std::sync::mpsc::Receiver<std::thread::ThreadId> {
        let (sender, receiver) = std::sync::mpsc::channel();
        *self
            .build_drops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sender);
        receiver
    }

    /// The last filled surface's lifetime, without retaining it.
    pub fn last_build(&self) -> Option<std::sync::Weak<()>> {
        self.build_last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Watches document destruction after all its data fields dropped.
    pub fn document_drops(&self) -> std::sync::mpsc::Receiver<std::thread::ThreadId> {
        let (sender, receiver) = std::sync::mpsc::channel();
        *self
            .drops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sender);
        receiver
    }

    /// Answers whose post callback returned, including its captures.
    pub fn posted(&self) -> u64 {
        *self
            .posted
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Waits for a post after `before` without pumping a UI frame.
    pub fn wait_posted(&self, before: u64) {
        let (count, wake) = &*self.posted;
        let count = count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (count, _) = wake
            .wait_timeout_while(count, std::time::Duration::from_secs(20), |count| {
                *count <= before
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(*count > before, "the preview post callback did not return");
    }

    /// Worker calls that reached this gate, before deriving their rows.
    pub fn entered(&self) -> u64 {
        *self
            .entered
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Waits for a worker to enter without pumping a UI frame.
    pub fn wait_entered(&self, before: u64) {
        let (count, wake) = &*self.entered;
        let count = count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (count, _) = wake
            .wait_timeout_while(count, std::time::Duration::from_secs(20), |count| {
                *count <= before
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(*count > before, "the preview worker did not enter");
    }

    fn did_post(&self) {
        let (count, wake) = &*self.posted;
        *count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        wake.notify_all();
    }

    /// The last document derived by this window, without retaining it:
    /// a test observes its lifetime across the UI's answer handling.
    pub fn last_document(&self) -> Option<std::sync::Weak<Document>> {
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn record(&self, result: &mut Result<Derived, String>) {
        if let Ok(derived) = result
            && let Some(sender) = self
                .drops
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        {
            Arc::get_mut(&mut derived.doc)
                .expect("the derived document is not shared before posting")
                .track_drop(sender);
        }
        *self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            result.as_ref().ok().map(|d| Arc::downgrade(&d.doc));
    }

    /// Closes (`true`) or opens the gate.
    pub fn hold(&self, on: bool) {
        self.set(|permits| *permits = on.then_some(0));
    }

    /// Lets `n` more derivations through a closed gate.
    pub fn pass(&self, n: usize) {
        self.set(|permits| {
            if let Some(k) = permits {
                *k += n;
            }
        });
    }

    fn set(&self, change: impl FnOnce(&mut Option<usize>)) {
        let (permits, wake) = &*self.permits;
        change(
            &mut permits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        wake.notify_all();
    }

    pub(crate) fn wait(&self) {
        {
            let (count, wake) = &*self.entered;
            *count
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
            wake.notify_all();
        }
        let (permits, wake) = &*self.permits;
        let mut permits = permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            match &mut *permits {
                None => return,
                Some(k) if *k > 0 => {
                    *k -= 1;
                    return;
                }
                Some(_) => {
                    permits = wake
                        .wait(permits)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            }
        }
    }
}

/// Every preview's generation is its own.
static GENERATION: AtomicU64 = AtomicU64::new(1);

/// A requested source position in a pending preview.
#[derive(Clone, Copy)]
struct WantLine {
    line: u32,
    /// The editor revision of a sampled handoff. Explicit links are unbound.
    revision: Option<FileRevision>,
}

/// One file tab's preview.
pub struct MdPreview {
    pub view: SurfaceView<PreviewList, PreviewPrepare>,
    list: PreviewList,
    code_headers: crate::feed::copy::CodeHeaders,
    /// The ready diagrams' poses and headers.
    poses: crate::diagram::pose::Poses,
    /// The last paint presented the poses; a preview off screen lets
    /// their detail go.
    poses_painted: bool,
    waker: ev_host::Waker,
    diagram_keys: Arc<DiagramKeys>,
    pub(crate) expanded: Option<Box<expanded::Expanded>>,
    pub(crate) presented_node: Option<Id>,
    /// Names this preview's requests.
    generation: u64,
    /// Invalidates an outstanding parse when its source is replaced.
    source_epoch: u64,
    image_source: Option<images::Source>,
    image_ticket: u64,
    /// The file load and revision of the editor text these rows show.
    shown: Option<FileRevision>,
    /// The sole request, through its candidate's post-layout resolution.
    asked: Option<Request>,
    ticket: u64,
    candidate: Option<Candidate>,
    prepare: Arc<PreviewPrepare>,
    pool: Arc<ev_ui::surface::Pool>,
    area: Option<Id>,
    declared_content: bool,
    deferred: Option<adopt::Geometry>,
    theme_epoch: u64,
    /// `Preview unavailable: <reason>. Use Edit.`, when the text cannot be
    /// previewed.
    failed: Option<Arc<str>>,
    /// Loaded on the worker once per preview, retained across edits.
    limits: Option<Result<document::Limits, String>>,
    /// The line of the file to show at the top once rows arrive.
    want_line: Option<WantLine>,
    /// The key its rows' pictures are noted under.
    pub(crate) key: SessionKey,
    /// Cmd-F's search over its rows, while the find bar shows.
    search: Option<Search>,
    /// The window's gate, which a derivation waits on.
    #[cfg(feature = "probe")]
    pub(crate) gate: Gate,
}

impl MdPreview {
    /// A preview whose rows' pictures come from `pictures`, noted under
    /// `key`; it shows `line` at the top when its rows arrive.
    pub fn new(
        cx: &Context,
        styles: &Styles,
        pictures: &Arc<Pictures>,
        key: SessionKey,
        line: u32,
    ) -> Self {
        let prepare = Arc::new(PreviewPrepare {
            feed: FeedPrepare {
                document: true,
                pictures: Arc::clone(pictures),
                session: key.clone(),
                ..FeedPrepare::new(*styles, Arc::clone(&cx.shapes))
            },
        });
        let doc = Arc::new(Document::default());
        let list = PreviewList::new(
            Arc::clone(&doc),
            FeedList::new(Tree::new(), Arc::new(Folds::default())),
        );
        let mut surface = Surface::new(Arc::clone(&prepare), &cx.pool);
        surface.set_rows(list.clone(), &[]);
        let mut view = SurfaceView::new(Id::new("md-preview"), surface);
        view.enable_selection(
            Paint::indexed(ev_edit::palette::slot::SELECTION),
            |row, previous, range, _, displayed, out| match row {
                PreviewRow::Feed(row, _) => {
                    let previous = match previous {
                        Some(PreviewRow::Feed(row, _)) => Some(row),
                        _ => None,
                    };
                    crate::feed::paint::text::append_selected(
                        row, previous, range, displayed, true, out,
                    )
                }
                _ => false,
            },
        );
        view.set_line_height(40.0);
        Self {
            view,
            list,
            code_headers: crate::feed::copy::CodeHeaders::default(),
            poses: crate::diagram::pose::Poses::default(),
            poses_painted: false,
            waker: cx.waker.clone(),
            diagram_keys: Arc::default(),
            expanded: None,
            presented_node: None,
            generation: GENERATION.fetch_add(1, Ordering::Relaxed),
            source_epoch: 0,
            image_source: None,
            image_ticket: 0,
            shown: None,
            asked: None,
            ticket: 0,
            candidate: None,
            prepare,
            pool: Arc::clone(&cx.pool),
            area: None,
            declared_content: false,
            deferred: None,
            theme_epoch: 0,
            failed: None,
            limits: None,
            want_line: Some(WantLine {
                line,
                revision: None,
            }),
            key,
            search: None,
            #[cfg(feature = "probe")]
            gate: Gate::default(),
        }
    }

    /// The document shown.
    pub fn document(&self) -> &Arc<Document> {
        self.list.document()
    }

    /// The list the surface shows.
    pub fn list(&self) -> &PreviewList {
        &self.list
    }

    pub(crate) fn copy_code_controls(
        &mut self,
        ui: &mut ev_ui::Ui,
        marks: &mut crate::icons::FloatMarks,
        view: Id,
    ) -> Option<(usize, String)> {
        let rows = self.list.feed().rows();
        let (order, at) =
            self.code_headers
                .declare(ui, marks, self.view.surface(), view, |at, id| {
                    self.list.document().ids.get(at) == Some(&id)
                        && self
                            .list
                            .feed_index(at)
                            .and_then(|at| rows.get(at))
                            .is_some_and(|row| crate::feed::copy::code_head(&row.body))
                })?;
        let doc = self.list.document();
        let code = doc
            .full_code_source(*doc.ids.get(at)?)
            .map(str::to_owned)
            .or_else(|| crate::feed::copy::code_text(rows, self.list.feed_index(at)?))?;
        Some((order, code))
    }

    /// The buffer revision of the installed rows, within their file load.
    pub fn shown(&self) -> Option<u64> {
        self.shown.map(|revision| revision.number)
    }

    /// Whether a derivation is out.
    pub fn asking(&self) -> bool {
        self.asked.is_some()
    }

    /// Why the text is not previewed, as the page says it.
    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Whether the rows in view are prepared.
    pub fn drawn(&self) -> bool {
        self.view
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    }

    pub(crate) fn navigate_line(&mut self, line: u32, revision: Option<FileRevision>) {
        self.navigate(
            WantLine {
                line,
                revision: None,
            },
            revision,
        );
    }

    pub(crate) fn navigate_editor_line(&mut self, line: u32, revision: FileRevision) {
        self.navigate(
            WantLine {
                line,
                revision: Some(revision),
            },
            Some(revision),
        );
    }

    fn navigate(&mut self, wanted: WantLine, revision: Option<FileRevision>) {
        if self.shows_revision(revision) && self.words().is_none() {
            self.want_line = None;
            self.show_line(wanted.line);
        } else {
            self.want_line = Some(wanted);
        }
    }

    /// A switch back before a requested handoff is built must not copy
    /// the position of the older document into the editor.
    pub(crate) fn handoff_line(&self, editor: Option<FileRevision>) -> Option<u32> {
        self.want_line
            .filter(|wanted| {
                wanted
                    .revision
                    .zip(editor)
                    .is_some_and(|(wanted, editor)| wanted.same_load(editor))
            })
            .map(|wanted| wanted.line)
            .or_else(|| self.top_line())
    }

    /// Puts the piece that holds `line` of the file at the top.
    pub fn show_line(&mut self, line: u32) {
        let doc = Arc::clone(self.document());
        if doc.is_empty() {
            return;
        }
        let at = doc.piece_at_line(line);
        let surface = self.view.surface_mut();
        if at == 0 {
            surface.scroll_to_top();
        } else {
            surface.scroll_to(Anchor::Row {
                id: doc.ids[at],
                offset: 0.0,
            });
        }
    }

    /// The line of the file at the top of the view: the piece the view is
    /// anchored on.
    pub fn top_line(&self) -> Option<u32> {
        let doc = self.document();
        let surface = self.view.surface();
        match surface.anchor() {
            Anchor::Row { id, .. } => surface
                .row_index(id)
                .and_then(|at| doc.lines.get(at).copied()),
            Anchor::Tail => doc.lines.last().copied(),
        }
    }

    /// The destination of the link at span `span` of the piece at
    /// `index`, when it has one (the derivation left only the links that
    /// respond).
    pub fn link_at(&self, index: usize, span: usize) -> Option<Arc<str>> {
        let row = self.list.feed().rows().get(self.list.feed_index(index)?)?;
        let ev_live::RowBody::Text(block) = &*row.body else {
            return None;
        };
        block.spans.get(span)?.link.clone()
    }

    /// Scrolls the heading a link's fragment names (`#install`) to the
    /// top; `#` alone is the top of the document. A fragment no heading
    /// has does nothing. Returns whether it scrolled.
    pub fn go_to_anchor(&mut self, link: &str) -> bool {
        let doc = Arc::clone(self.document());
        let Some(at) = doc.anchor(link) else {
            return false;
        };
        let surface = self.view.surface_mut();
        if at == 0 {
            surface.scroll_to_top();
        } else {
            surface.scroll_to(Anchor::Row {
                id: doc.ids[at],
                offset: 0.0,
            });
        }
        true
    }

    /// Switches the diagram of the piece at `index` between its drawing
    /// and its source.
    pub(crate) fn toggle_source(&mut self, index: usize) {
        let Some(row) = self
            .list
            .feed_index(index)
            .and_then(|at| self.list.feed().rows().get(at))
        else {
            return;
        };
        let id = row.id.0;
        let mut sources = (**self.list.feed().sources()).clone();
        if !sources.remove(&id) {
            sources.insert(id);
        }
        let feed = self.list.feed().with_sources(Arc::new(sources));
        self.refresh(feed, &[index]);
    }

    /// Declares the quiet headers of the ready drawings on screen; returns
    /// the piece and action the reader pressed.
    pub(crate) fn diagram_header_controls(
        &mut self,
        ui: &mut ev_ui::Ui,
        styles: &Styles,
    ) -> Option<(usize, crate::diagram::pose::Action)> {
        // the expanded drawing covers the page and owns its own actions
        if self.expanded.is_some() {
            self.poses.unkey();
            return None;
        }
        let (row, action) =
            self.poses
                .declare_headers(ui, styles, (&self.view, Id::new("md-preview")), None)?;
        Some((self.view.surface().row_index(row)?, action))
    }

    /// How many drawings have a pose, and how many of those are on screen.
    #[cfg(feature = "probe")]
    pub fn diagram_pose_counts(&self) -> (usize, usize) {
        self.poses.counts()
    }

    /// The ready drawing whose body is under `point`.
    pub(crate) fn diagram_at(&self, point: Point) -> Option<crate::diagram::pose::Scene> {
        crate::diagram::pose::Poses::diagram_at(&self.view, point)
    }

    /// The drawing under `point` when it is wider than its body now.
    pub(crate) fn pan_at(&self, point: Point) -> Option<crate::diagram::pose::Scene> {
        self.poses.pan_at(&self.view, point)
    }

    /// Whether `scene` is still the presented drawing of its row.
    pub(crate) fn scene_current(&self, scene: crate::diagram::pose::Scene) -> bool {
        crate::diagram::pose::scene(&self.view, scene.row) == Some(scene)
    }

    /// Moves a ready drawing sideways under its body; returns whether it moved.
    pub(crate) fn pan_scene_by(
        &mut self,
        scene: crate::diagram::pose::Scene,
        by: f32,
        retirement: TileRetirement<'_>,
    ) -> bool {
        self.poses.pan_by(&self.view, scene, (by, 0.0), retirement)
    }

    /// Whether the keyboard is on a header action of a drawing here.
    pub(crate) fn diagram_keyed(&self, focused: Id) -> bool {
        self.poses.keyed(focused)
    }

    /// The row whose drawing's Expand button has keyboard focus `focused`.
    pub(crate) fn diagram_keyed_expand(&self, focused: Id) -> Option<u64> {
        self.poses.keyed_expand(focused)
    }

    /// Pans the drawing whose header action has keyboard focus; returns
    /// whether it moved.
    pub(crate) fn key_pan(
        &mut self,
        focused: Id,
        by: (f32, f32),
        retirement: TileRetirement<'_>,
    ) -> bool {
        self.poses.key_pan(&self.view, focused, by, retirement)
    }

    /// Zooms a ready drawing about `point`; returns whether it changed.
    pub(crate) fn magnify_scene(
        &mut self,
        scene: crate::diagram::pose::Scene,
        amount: f32,
        point: Point,
        retirement: TileRetirement<'_>,
    ) -> bool {
        self.poses
            .magnify(&self.view, scene, amount, point, retirement)
    }

    /// Restores the overview of the drawing in the piece at `index`.
    pub(crate) fn fit_diagram(&mut self, index: usize, retirement: TileRetirement<'_>) {
        if let Some(&id) = self.document().ids.get(index) {
            self.poses.fit(&self.view, id, retirement);
        }
    }

    /// Lets go of detail tiles while the preview is not on screen. A
    /// preview that painted since the last call keeps them.
    pub(crate) fn reconcile_refinement(&mut self, retirement: TileRetirement<'_>) {
        if !std::mem::take(&mut self.poses_painted) {
            self.poses.retire(retirement);
        }
    }

    /// Lets go of every pose's detail tiles before the preview goes away.
    pub(crate) fn retire_poses(&mut self, retirement: TileRetirement<'_>) {
        self.poses.retire(retirement);
    }

    /// Whether a tile the last paint presented, or a detail tile, changed.
    pub(crate) fn refinement_changed(&mut self) -> bool {
        self.poses_painted && self.poses.changed(&self.prepare.feed.pictures)
    }

    /// The store reported pictures of rows: the preview's rows among them
    /// prepare again. Returns whether any did.
    pub(crate) fn pictures_changed(&mut self, reported: &[(SessionKey, u64)]) -> bool {
        let mut ids = Vec::new();
        for (session, id) in reported {
            if *session == self.key {
                ids.extend_from_slice(
                    self.raster_changed(ev_draw::image::ImageKey(*id))
                        .unwrap_or(std::slice::from_ref(id)),
                );
            }
        }
        self.bump(&ids)
    }

    /// Prepares every diagram again, in the theme now shown.
    pub(crate) fn theme_changed(&mut self) {
        self.theme_epoch = self.theme_epoch.wrapping_add(1);
        let ids: Vec<u64> = self
            .list
            .feed()
            .rows()
            .iter()
            .filter(|row| crate::feed::view::paints_theme(&row.body))
            .map(|row| row.id.0)
            .collect();
        self.bump(&ids);
    }

    fn bump(&mut self, ids: &[u64]) -> bool {
        let surface = self.view.surface();
        let indices: Vec<usize> = ids.iter().filter_map(|id| surface.row_index(*id)).collect();
        if indices.is_empty() {
            return false;
        }
        let feed = self.list.feed().with_bumped(ids);
        self.refresh(feed, &indices);
        true
    }

    /// Shows the same pieces over `feed`, with the pieces at `indices`
    /// prepared again.
    fn refresh(&mut self, feed: FeedList, indices: &[usize]) {
        self.list.feed = feed;
        let mut sorted = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        // runs of neighbours make one change each
        let mut changes: Vec<Change> = Vec::new();
        for at in sorted {
            match changes.last_mut() {
                Some(last) if last.old.end == at => {
                    last.old.end = at + 1;
                    last.new.end = at + 1;
                }
                _ => changes.push(Change {
                    old: at..at + 1,
                    new: at..at + 1,
                }),
            }
        }
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &changes);
    }

    /// What the page says in place of rows, when it says something: why
    /// the text is not previewed, that it is being read, or that it is
    /// empty.
    pub fn words(&self) -> Option<&str> {
        if let Some(failed) = &self.failed {
            return Some(failed);
        }
        match self.shown {
            None => Some(PREPARING),
            Some(_) if self.document().is_empty() => Some(EMPTY),
            Some(_) => None,
        }
    }

    /// Begins a search of the rows (Cmd-F), or selects the query of the
    /// one that shows. The find bar is the feed's, over the preview.
    pub fn start_search(&mut self, waker: &ev_host::Waker) {
        if let Some(search) = &mut self.search {
            search.refocus();
            return;
        }
        let anchor = self.view.surface().anchor();
        // the bar closes back to the preview itself, not through `Back`
        self.search = Some(Search::new(waker.clone(), anchor, Back::Composer));
        self.view
            .surface_mut()
            .set_reveal_inset(crate::chrome::search::REVEAL_INSET);
    }

    /// The search, while the find bar shows.
    pub fn search(&mut self) -> Option<&mut Search> {
        self.search.as_mut()
    }

    /// Whether a finished scan waits for the next frame.
    pub fn search_ready(&self) -> bool {
        // the status page has no rows and does not poll Find
        self.words().is_none() && self.search.as_ref().is_some_and(Search::ready)
    }

    /// The query changed: scan the rows for it (cut at 4 KiB).
    pub(crate) fn search_changed(&mut self) {
        let Some(search) = &mut self.search else {
            return;
        };
        let query = search.take_query();
        search.start(self.list.feed().rows().clone(), &query);
        self.show_look();
    }

    /// Takes a finished scan's matches, and goes to the first one from
    /// the reader's place; scans again when the text moved under them.
    pub(crate) fn frame_search(&mut self, cx: &mut impl FrameRequest) {
        let Some(search) = &mut self.search else {
            return;
        };
        if search.poll().is_some() {
            let jump = search.take_jump();
            self.show_look();
            cx.request_frame();
            let top = self.view.layout().map_or(0, |l| l.rows_in_view.start);
            // search indices omit fields and notices; every feed row's
            // stable ID names its piece in the installed surface
            let top = self.list.feed().rows().partition_point(|row| {
                self.view
                    .surface()
                    .row_index(row.id.0)
                    .is_some_and(|piece| piece < top)
            });
            if jump
                && let Some(search) = &mut self.search
                && let Some(first) = search.set().first_from(top).or(Some(0))
                && let Some(found) = search.go_to(first).cloned()
            {
                self.show_look();
                SurfaceView::reveal(&mut self.view, cx, found.row);
            }
        }
        if let Some(search) = &mut self.search
            && search.is_stale()
            && !search.scanning()
        {
            let query = search.query().to_owned();
            search.start(self.list.feed().rows().clone(), &query);
        }
    }

    /// Moves to the next or the previous match and shows it.
    pub(crate) fn search_step(&mut self, forward: bool, cx: &mut impl FrameRequest) {
        let Some(found) = self.search.as_mut().and_then(|s| s.step(forward).cloned()) else {
            return;
        };
        self.show_look();
        SurfaceView::reveal(&mut self.view, cx, found.row);
        cx.request_frame();
    }

    /// Closes the search: the matches stop painting; with no current
    /// match the view goes back to where it was.
    pub(crate) fn leave_search(&mut self, cx: &mut impl FrameRequest) {
        let Some(search) = self.search.take() else {
            return;
        };
        self.view.surface_mut().set_reveal_inset(0.0);
        let back = search.current().is_none().then(|| search.saved());
        let feed = self.list.feed().with_look(None);
        let near = self.near();
        self.refresh(feed, &near);
        if let Some(saved) = back {
            self.view.scroll_to(cx, saved);
        }
    }

    /// The matches as the rows paint them, and the rows near the view
    /// prepared again with them.
    fn show_look(&mut self) {
        let Some(search) = &self.search else {
            return;
        };
        let look = Look {
            set: Arc::clone(search.set()),
            current: search.current(),
        };
        let feed = self.list.feed().with_look(Some(look));
        let near = self.near();
        self.refresh(feed, &near);
    }

    /// The pieces within 400 of the view: what a new set of matches
    /// prepares again (the rest read it when they are prepared).
    fn near(&self) -> Vec<usize> {
        const WINDOW: usize = 400;
        let len = self.list.len();
        let view = self.view.layout().map_or(0..0, |l| l.rows_in_view.clone());
        let from = view.start.saturating_sub(WINDOW);
        let to = (view.end + WINDOW).min(len);
        (from..to).collect()
    }

    /// Scrolls by `dy` points, for a test or a perf case.
    pub fn scroll_by(&mut self, dy: f32) {
        self.view.surface_mut().scroll_by(dy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_md_and_markdown_files_preview() {
        for yes in ["README.md", "docs/a.MD", "x.markdown", "a.b.Markdown"] {
            assert!(is_markdown(yes), "{yes}");
        }
        for no in ["README", "a.mdx", "md", "notes.txt", "a.md.txt"] {
            assert!(!is_markdown(no), "{no}");
        }
    }

    #[test]
    fn a_snapshot_reads_back_as_its_text() {
        let text = "# a\n".repeat(5000);
        let snap = ev_edit::buffer::Snapshot::from_text(&text);
        assert_eq!(text_of(&snap), text);
        assert_eq!(text_of(&ev_edit::buffer::Snapshot::from_text("")), "");
    }
}
