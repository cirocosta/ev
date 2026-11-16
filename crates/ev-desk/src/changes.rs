//! The Changes view's state: the files a session and its subagents
//! changed (a [`ChangesWatch`] of the data plane builds the list), the
//! file the reader picked, and its net diff or its steps.
//!
//! The list is a surface over the watch's snapshot, painted on the
//! prepare pool; the diff is the feed's own surface and painter over the
//! rows the watch answers with, so a diff here looks as it does in the
//! conversation. The cursor and the pick are one: moving the cursor picks
//! the file, and the pick is kept by its path while the view is open.
//!
//! Net and Steps are asked when the picked file or its revision changes,
//! each with a ticket (the session, the path, the revision); an answer for
//! another ticket is dropped. An answer that arrives while the view is
//! hidden is taken all the same, so it shows when the view does.

use std::sync::Arc;

use ev_draw::chunk::Chunk;
use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::text::{ShapeCache, TextStyle};
use ev_live::changes::{ChangesSnap, File, ListRow};
use ev_live::{ChangesWatch, Hub, NetAnswer, NetFile, SessionKey, StepsAnswer, StepsFile, Tree};
use ev_ui::surface::{Change, Prepare, PrepareCx, Prepared, Row, RowList, Surface};
use ev_ui::{Context, FrameRequest, Id, LINK, SurfaceView};

use crate::feed::FeedPrepare;
use crate::feed::model::{FeedList, Folds};
use crate::text::{ellipsize, run};
use crate::theme::{Styles, Type, height, role, slots, space};

/// The width of the file list beside the diff.
pub const LIST_WIDTH: f32 = 280.0;
/// The content width from which the list and the diff stand side by
/// side; narrower, the list shows alone and a picked file replaces it.
pub const WIDE: f32 = 960.0;
/// Where the list's text starts and its counts end: the chrome inset.
pub const LIST_EDGE: f32 = space::S16;
/// Where the diff's text starts and ends inside its pane.
pub const DIFF_EDGE: f32 = space::S24;
/// The height of a directory header.
pub const HEADER: f32 = height::SMALL;
/// The height of a file row.
pub const FILE_ROW: f32 = height::LIST;

/// What the diff pane shows of the picked file.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The net diff, computed by the server of the session that changed it.
    Net,
    /// Each edit in order.
    Steps,
}

/// A row of the file list: the row `index` of a snapshot's list.
#[derive(Clone)]
pub struct ListItem {
    snap: Arc<ChangesSnap>,
    index: usize,
}

impl ListItem {
    fn row(&self) -> ListRow {
        self.snap.rows[self.index]
    }

    /// The file of a file row.
    pub fn file(&self) -> Option<&File> {
        match self.row() {
            ListRow::File(f) => self.snap.files.get(f as usize),
            ListRow::Dir(_) => None,
        }
    }
}

fn mix(a: u64, b: u64) -> u64 {
    let x = (a ^ b.rotate_left(29)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^ (x >> 31)
}

fn key_of(text: &str) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(text.as_bytes());
    hasher.finish()
}

impl Row for ListItem {
    fn id(&self) -> u64 {
        match self.row() {
            ListRow::Dir(f) => {
                let file = &self.snap.files[f as usize];
                mix(mix(u64::from(file.group), key_of(file.dir())), 1)
            }
            ListRow::File(f) => {
                let file = &self.snap.files[f as usize];
                mix(mix(u64::from(file.group), key_of(&file.path)), 2)
            }
        }
    }

    fn rev(&self) -> u32 {
        // what the row paints, so a row prepares again when it changes
        let value = match self.row() {
            ListRow::Dir(_) => u64::from(self.snap.machines > 1),
            ListRow::File(f) => {
                let file = &self.snap.files[f as usize];
                let label = author(&self.snap, file).map_or(0, key_of);
                mix(mix(file.added, file.removed), label)
            }
        };
        // a revision of 0 reads as a row never prepared
        u32::try_from(value & 0x7fff_ffff).unwrap_or(1).max(1)
    }

    fn depth(&self) -> u8 {
        0
    }
}

/// The label of the subagent that changed `file`, when one did: the first
/// source after the session's own.
pub fn author<'a>(snap: &'a ChangesSnap, file: &File) -> Option<&'a str> {
    snap.sources_of(file)
        .iter()
        .find(|s| **s != 0)
        .and_then(|s| snap.sources.get(*s as usize))
        .map(|s| &*s.label)
}

/// What a directory header says: the machine when files changed on more
/// than one, then the directory, from the session's folder for its own
/// files and whole for the others.
pub fn header(snap: &ChangesSnap, file: &File) -> String {
    let group = snap.groups.get(file.group as usize);
    let dir = if file.short_at > 0 && file.group == 0 && !file.dir().is_empty() {
        file.dir().trim_end_matches('/').to_owned()
    } else if file.short_at > 0 && file.dir().is_empty() {
        group.map_or_else(String::new, |g| g.dir.to_string())
    } else {
        file.path[..file.name_at as usize]
            .trim_end_matches('/')
            .to_owned()
    };
    match group {
        Some(g) if snap.machines > 1 => format!("{} \u{b7} {dir}", g.machine),
        _ => dir,
    }
}

/// The file list of a snapshot, for a surface.
#[derive(Clone)]
pub struct FileList {
    snap: Arc<ChangesSnap>,
}

impl RowList for FileList {
    type Row = ListItem;

    fn len(&self) -> usize {
        self.snap.rows.len()
    }

    fn get(&self, index: usize) -> Option<ListItem> {
        (index < self.snap.rows.len()).then(|| ListItem {
            snap: Arc::clone(&self.snap),
            index,
        })
    }
}

/// Paints the list's rows on the prepare pool: a header in caption
/// `text_3`; a file's name in `ui` `text`, its author in caption `text_3`
/// and its counts in the diff colors, right-aligned on the inset.
pub struct FilePrepare {
    shapes: Arc<ShapeCache>,
    styles: Styles,
}

impl FilePrepare {
    fn put(&self, cx: &mut PrepareCx<'_>, text: &str, style: TextStyle, at: Point) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let shaped = self.shapes.shape(cx.shaper, text, &[run(text, style)]);
        let mut lines = ev_draw::text::Lines::default();
        shaped.wrap(None, &mut lines);
        let lines = Arc::new(lines);
        let width = shaped.width();
        cx.builder
            .text(at, &shaped, &lines, cx.shaper, cx.atlas, cx.scale);
        width
    }

    fn width(&self, cx: &PrepareCx<'_>, text: &str, style: TextStyle) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        self.shapes
            .shape(cx.shaper, text, &[run(text, style)])
            .width()
    }

    fn finish(cx: &mut PrepareCx<'_>, height: f32) -> Prepared {
        let chunk: Chunk = cx.builder.finish(Size::new(cx.width, height), cx.arena);
        Prepared { height, chunk }
    }
}

impl Prepare for FilePrepare {
    type Row = ListItem;

    fn estimate(&self, row: &ListItem, _: f32) -> f32 {
        match row.row() {
            ListRow::Dir(_) => HEADER,
            ListRow::File(_) => FILE_ROW,
        }
    }

    fn prepare(&self, row: &ListItem, cx: &mut PrepareCx<'_>) -> Prepared {
        let shaper = cx.shaper;
        let right = (cx.width - LIST_EDGE).max(LIST_EDGE);
        match row.row() {
            ListRow::Dir(f) => {
                let file = &row.snap.files[f as usize];
                let style = Type::CAPTION.style(shaper, role::TEXT_3);
                let text = header(&row.snap, file);
                let shown = ellipsize(&self.shapes, shaper, &text, style, right - LIST_EDGE);
                let top = (HEADER - Type::CAPTION.line) / 2.0;
                self.put(cx, &shown, style, Point::new(LIST_EDGE, top));
                Self::finish(cx, HEADER)
            }
            ListRow::File(f) => {
                let file = &row.snap.files[f as usize];
                cx.builder
                    .hit(Rect::new(0.0, 0.0, cx.width, FILE_ROW), LINK);
                let counts = Type::LABEL.style(shaper, role::TEXT_3);
                let mut edge = right;
                let line = |kind: Type| (FILE_ROW - kind.line) / 2.0;
                // "+12 -3": one text each, 4 apart, the removals last; a
                // zero is not written and leaves no gap
                let (added, removed) = crate::feed::paint::fmt::counts(file.added, file.removed);
                if !removed.is_empty() {
                    let w = self.width(cx, &removed, counts);
                    self.put(
                        cx,
                        &removed,
                        tinted(counts, slots::FAILED),
                        Point::new(edge - w, line(Type::LABEL)),
                    );
                    edge -= w + if added.is_empty() {
                        space::S8
                    } else {
                        space::S4
                    };
                }
                if !added.is_empty() {
                    let w = self.width(cx, &added, counts);
                    self.put(
                        cx,
                        &added,
                        tinted(counts, slots::RUNNING),
                        Point::new(edge - w, line(Type::LABEL)),
                    );
                    edge -= w + space::S8;
                }
                if let Some(label) = author(&row.snap, file) {
                    let style = Type::CAPTION.style(shaper, role::TEXT_3);
                    let room = ((edge - LIST_EDGE) / 2.0).max(0.0);
                    let shown = ellipsize(&self.shapes, shaper, label, style, room);
                    let w = self.width(cx, &shown, style);
                    self.put(cx, &shown, style, Point::new(edge - w, line(Type::CAPTION)));
                    edge -= w + space::S8;
                }
                let name = Type::UI.style(shaper, role::TEXT);
                let shown = ellipsize(&self.shapes, shaper, file.name(), name, edge - LIST_EDGE);
                self.put(cx, &shown, name, Point::new(LIST_EDGE, line(Type::UI)));
                let _ = &self.styles;
                Self::finish(cx, FILE_ROW)
            }
        }
    }
}

fn tinted(style: TextStyle, slot: u8) -> TextStyle {
    TextStyle {
        paint: Paint::indexed(slot),
        ..style
    }
}

/// What an answer is for: a file of a session, at a revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub session: SessionKey,
    pub path: Arc<str>,
    pub revision: u64,
}

/// What the pane knows of one kind of answer for the picked file.
pub enum Fetch<T> {
    /// Nothing asked.
    None,
    /// Asked; what an earlier answer for the same file said shows
    /// meanwhile.
    Asking(Ticket, Option<Arc<T>>),
    /// The answer.
    Ready(Ticket, Arc<T>),
    /// Why there is none, as the pane says it.
    Failed(Ticket, Arc<str>),
}

impl<T> Fetch<T> {
    fn ticket(&self) -> Option<&Ticket> {
        match self {
            Fetch::None => None,
            Fetch::Asking(t, _) | Fetch::Ready(t, _) | Fetch::Failed(t, _) => Some(t),
        }
    }

    /// What shows: the answer, or the one before it while a newer
    /// revision of the same file is asked.
    pub fn shown(&self) -> Option<&Arc<T>> {
        match self {
            Fetch::Ready(_, it) | Fetch::Asking(_, Some(it)) => Some(it),
            _ => None,
        }
    }
}

/// The feed's surface over a diff's rows.
pub struct DiffPane {
    list: FeedList,
    pub(crate) view: SurfaceView<FeedList, FeedPrepare>,
    /// The tree the surface holds, to set it again only when it changed.
    holds: Option<Tree<ev_live::Row>>,
}

impl DiffPane {
    fn new(cx: &Context, styles: &Styles) -> Self {
        let prepare = Arc::new(FeedPrepare {
            edge: Some(DIFF_EDGE),
            ..FeedPrepare::new(*styles, Arc::clone(&cx.shapes))
        });
        let list = FeedList::new(Tree::new(), Arc::new(Folds::default()));
        let mut surface = Surface::new(prepare, &cx.pool);
        surface.set_rows(list.clone(), &[]);
        let mut view = SurfaceView::new(Id::new("changes-diff"), surface);
        view.set_line_height(40.0);
        Self {
            list,
            view,
            holds: None,
        }
    }

    /// Shows `rows`, at the top when `top` (another file or view).
    fn show(&mut self, rows: &Tree<ev_live::Row>, top: bool, cx: &mut impl FrameRequest) {
        if self.holds.as_ref().is_some_and(|held| held.ptr_eq(rows)) {
            return;
        }
        let old = self.list.rows().len();
        let folds = if top {
            Arc::new(Folds::default())
        } else {
            self.list.folds().clone()
        };
        self.list = FeedList::new(rows.clone(), folds);
        let new = rows.len();
        self.view.surface_mut().set_rows(
            self.list.clone(),
            &[Change {
                old: 0..old,
                new: 0..new,
            }],
        );
        self.mirror(0..new);
        self.holds = Some(rows.clone());
        if top {
            self.view.scroll_to_top(cx);
        } else {
            cx.request_frame();
        }
    }

    fn clear(&mut self) {
        if self.holds.is_none() && self.list.rows().is_empty() {
            return;
        }
        let old = self.list.rows().len();
        self.list = FeedList::new(Tree::new(), Arc::new(Folds::default()));
        self.view.surface_mut().set_rows(
            self.list.clone(),
            &[Change {
                old: 0..old,
                new: 0..0,
            }],
        );
        self.holds = None;
    }

    /// Hands the surface each row's fold, as the feed does: a long diff's
    /// first chunk folds the rest under its preview.
    fn mirror(&mut self, range: std::ops::Range<usize>) {
        for index in range {
            let Some(fold) = self.list.fold_at(index) else {
                continue;
            };
            let surface = self.view.surface_mut();
            if surface.is_folded(fold.id) == fold.open {
                surface.set_folded(fold.id, !fold.open);
            }
        }
    }

    /// The first chunk of the diff the row at `index` is a later chunk
    /// of, or the row itself.
    pub fn head_of_chunks(&self, index: usize) -> usize {
        let rows = self.list.rows();
        let mut at = index;
        while at > 0
            && rows
                .get(at)
                .is_some_and(|r| matches!(&*r.body, ev_live::RowBody::Diff(d) if d.more))
        {
            at -= 1;
        }
        at
    }

    /// Opens or closes the row at `index` ("Show N more lines", a call's
    /// line in the steps).
    pub fn toggle(&mut self, index: usize) {
        let Some(fold) = self.list.fold_at(index) else {
            return;
        };
        let open = !fold.open;
        let Some(folds) = self.list.folds().with(fold.key, fold.default, open) else {
            return;
        };
        self.list = self.list.with_folds(folds);
        let span = self.list.span_at(index);
        let surface = self.view.surface_mut();
        surface.set_rows(
            self.list.clone(),
            &[Change {
                old: span.clone(),
                new: span,
            }],
        );
        surface.toggle_folded(fold.id, !open);
    }

    /// The row at `index` of the rows shown.
    pub fn row(&self, index: usize) -> Option<&ev_live::Row> {
        self.list.rows().get(index)
    }

    /// How many rows the pane holds.
    pub fn len(&self) -> usize {
        self.list.rows().len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.list.rows().is_empty()
    }
}

/// One open Changes view.
#[allow(clippy::struct_excessive_bools)] // independent switches of the view
pub struct ChangesView {
    /// The session whose changes it shows.
    pub session: SessionKey,
    watch: ChangesWatch,
    snap: Arc<ChangesSnap>,
    seen: u64,
    watched: bool,
    pub(crate) list: SurfaceView<FileList, FilePrepare>,
    /// The picked file, by its index in the snapshot; the keyboard's row.
    pub cursor: Option<usize>,
    /// The picked file by its group and path, which a newer snapshot finds
    /// again.
    picked: Option<(u32, Arc<str>)>,
    pub mode: Mode,
    /// A narrow window shows the picked file's diff instead of the list.
    pub detail: bool,
    pub(crate) diff: DiffPane,
    /// The file and the mode whose rows the pane holds.
    shown_path: Option<Arc<str>>,
    shown_mode: Mode,
    pub net: Fetch<NetFile>,
    pub steps: Fetch<StepsFile>,
    /// The tab's counts, made again only when the totals change.
    counts: (String, String),
    counted: Option<(u64, u64)>,
    /// What "‹ N files" says, made again when the count changes.
    back: (usize, Arc<str>),
    /// The keyboard goes to the view at its next frame.
    pub(crate) grab: bool,
    /// The last file is picked when the list arrives (a pose).
    pub(crate) pick_last: bool,
}

impl ChangesView {
    /// A view of `session`'s changes: the watch starts at once.
    pub fn new(hub: &Hub, cx: &Context, styles: Styles, session: &SessionKey) -> Self {
        let watch = hub.watch_changes(session);
        let (snap, seen) = watch.slot().load_with_generation();
        let mut surface = Surface::new(
            Arc::new(FilePrepare {
                shapes: Arc::clone(&cx.shapes),
                styles,
            }),
            &cx.pool,
        );
        let list = FileList {
            snap: Arc::clone(&snap),
        };
        let rows = list.len();
        surface.set_rows(
            list,
            &[Change {
                old: 0..0,
                new: 0..rows,
            }],
        );
        let mut view = SurfaceView::new(Id::new("changes-list"), surface);
        view.set_line_height(FILE_ROW);
        Self {
            session: session.clone(),
            watch,
            snap,
            seen,
            watched: false,
            list: view,
            cursor: None,
            picked: None,
            mode: Mode::Net,
            detail: false,
            diff: DiffPane::new(cx, &styles),
            shown_path: None,
            shown_mode: Mode::Net,
            net: Fetch::None,
            steps: Fetch::None,
            counts: (String::new(), String::new()),
            counted: None,
            back: (usize::MAX, Arc::from("")),
            grab: true,
            pick_last: false,
        }
    }

    /// The id of the list's row `row`.
    pub fn row_id(&self, row: usize) -> Option<u64> {
        FileList {
            snap: Arc::clone(&self.snap),
        }
        .get(row)
        .map(|r| r.id())
    }

    /// The kind of each row the diff pane holds (`Diff`, `Tool`, ...), for
    /// a test.
    pub fn diff_rows(&self) -> Vec<String> {
        (0..self.diff.len())
            .filter_map(|at| self.diff.row(at))
            .map(|row| {
                let debug = format!("{:?}", row.body);
                debug.chars().take_while(|c| c.is_alphanumeric()).collect()
            })
            .collect()
    }

    /// The path of the file whose rows the diff pane holds.
    pub fn diff_path(&self) -> Option<String> {
        self.diff
            .holds
            .as_ref()
            .and(self.shown_path.as_ref())
            .map(ToString::to_string)
    }

    /// The surface of the file list, for a test to read what it painted.
    pub fn list_view(&self) -> &SurfaceView<FileList, FilePrepare> {
        &self.list
    }

    /// Whether the list's rows in view are prepared.
    pub fn list_drawn(&self) -> bool {
        self.list
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    }

    /// Whether the diff's rows in view are prepared.
    pub fn diff_drawn(&self) -> bool {
        self.diff
            .view
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    }

    /// Whether the diff pane holds no row.
    pub fn diff_is_empty(&self) -> bool {
        self.diff.is_empty()
    }

    /// Opens the preview of the diff shown ("Show N more lines"), for a
    /// test or a pose.
    pub fn open_preview(&mut self) {
        if !self.diff.is_empty() {
            self.diff.toggle(0);
        }
    }

    /// Scrolls the diff by `dy` points, for a test or a perf case.
    pub fn scroll_diff(&mut self, dy: f32) {
        self.diff.view.surface_mut().scroll_by(dy);
    }

    /// The list shown.
    pub fn snapshot(&self) -> &Arc<ChangesSnap> {
        &self.snap
    }

    /// The picked file.
    pub fn picked(&self) -> Option<&File> {
        self.snap.files.get(self.cursor?)
    }

    /// Whether the watch's slot wakes the window: only while the view is
    /// on screen.
    pub(crate) fn set_watched(&mut self, on: bool) {
        if self.watched != on {
            self.watched = on;
            self.watch.slot().watch(on);
        }
    }

    /// Whether the slot holds a newer list than the one shown.
    pub fn stale(&self) -> bool {
        self.watch.slot().generation() != self.seen
    }

    /// Takes the newest list, keeping the picked file by its path; the
    /// first file is picked when none is.
    pub(crate) fn sync(&mut self, cx: &mut impl FrameRequest) {
        if !self.stale() {
            return;
        }
        let (snap, seen) = self.watch.slot().load_with_generation();
        let (old, new) = (self.snap.rows.len(), snap.rows.len());
        self.snap = snap;
        self.seen = seen;
        self.list.surface_mut().set_rows(
            FileList {
                snap: Arc::clone(&self.snap),
            },
            &[Change {
                old: 0..old,
                new: 0..new,
            }],
        );
        self.cursor = match &self.picked {
            Some((group, path)) => self.snap.find(*group, path),
            None => None,
        }
        .or_else(|| (!self.snap.files.is_empty()).then_some(0));
        // a list with no file has no diff to show; one still on its way
        // keeps what was asked for it
        if self.cursor.is_none() && self.snap.ready {
            self.detail = false;
        }
        self.remember_pick();
        // a pose's pick: the last file a subagent changed, once it is listed
        let last = self
            .snap
            .files
            .iter()
            .rposition(|f| author(&self.snap, f).is_some());
        if self.pick_last
            && let Some(last) = last
        {
            self.pick_last = false;
            self.pick(last, cx);
        }
        cx.request_frame();
    }

    fn remember_pick(&mut self) {
        self.picked = self.picked().map(|f| (f.group, Arc::clone(&f.path)));
    }

    /// Picks the file at index `file` of the list's files.
    pub(crate) fn pick(&mut self, file: usize, cx: &mut impl FrameRequest) {
        if file >= self.snap.files.len() {
            return;
        }
        self.cursor = Some(file);
        self.remember_pick();
        if let Some(row) = self.snap.row_of(file) {
            let id = FileList {
                snap: Arc::clone(&self.snap),
            }
            .get(row)
            .map(|r| r.id());
            if let Some(id) = id {
                self.list.reveal(cx, id);
            }
        }
        cx.request_frame();
    }

    /// Moves the pick by `by` files, within the list.
    pub(crate) fn step(&mut self, by: isize, cx: &mut impl FrameRequest) {
        let last = self.snap.files.len().saturating_sub(1);
        let next = self
            .cursor
            .map_or(0, |at| at.saturating_add_signed(by).min(last));
        self.pick(next, cx);
    }

    /// Switches between Net and Steps.
    pub(crate) fn switch(&mut self, mode: Mode, cx: &mut impl FrameRequest) {
        if self.mode != mode {
            self.mode = mode;
            cx.request_frame();
        }
    }

    /// The ticket of what the pane needs for the picked file now.
    fn wanted(&self) -> Option<Ticket> {
        let file = self.picked()?;
        let session = match self.mode {
            Mode::Net => self
                .snap
                .sources_of(file)
                .first()
                .and_then(|s| self.snap.sources.get(*s as usize))
                .map(|s| (s.key.clone(), file.revision))?,
            Mode::Steps => (self.session.clone(), file.revision),
        };
        Some(Ticket {
            session: session.0,
            path: Arc::clone(&file.path),
            revision: session.1,
        })
    }

    /// Asks what the picked file needs when it is not asked yet, and shows
    /// what is known. `ask` posts the answers to the window.
    pub(crate) fn fetch(
        &mut self,
        net_done: impl FnOnce(NetAnswer) + Send + 'static,
        steps_done: impl FnOnce(StepsAnswer) + Send + 'static,
        cx: &mut impl FrameRequest,
    ) {
        let Some(wanted) = self.wanted() else {
            self.diff.clear();
            return;
        };
        let file = self.cursor.unwrap_or(0);
        match self.mode {
            Mode::Net => {
                if self.net.ticket() != Some(&wanted) {
                    // the same file at a newer revision keeps what shows
                    let keep = self
                        .net
                        .shown()
                        .filter(|_| self.net.ticket().is_some_and(|t| t.path == wanted.path))
                        .cloned();
                    self.watch.net(&self.snap, file, net_done);
                    self.net = Fetch::Asking(wanted, keep);
                }
            }
            Mode::Steps => {
                if self.steps.ticket() != Some(&wanted) {
                    let keep = self
                        .steps
                        .shown()
                        .filter(|_| self.steps.ticket().is_some_and(|t| t.path == wanted.path))
                        .cloned();
                    self.watch.steps(&self.snap, file, steps_done);
                    self.steps = Fetch::Asking(wanted, keep);
                }
            }
        }
        self.show_rows(cx);
    }

    /// Puts the rows of what the mode shows in the diff pane.
    fn show_rows(&mut self, cx: &mut impl FrameRequest) {
        let (rows, path) = match self.mode {
            Mode::Net => (
                self.net.shown().map(|n| n.rows.clone()),
                self.net.ticket().map(|t| Arc::clone(&t.path)),
            ),
            Mode::Steps => (
                self.steps.shown().map(|s| s.rows.clone()),
                self.steps.ticket().map(|t| Arc::clone(&t.path)),
            ),
        };
        if let Some(rows) = rows {
            let top = self.diff.holds.is_none()
                || self.shown_path.as_ref() != path.as_ref()
                || self.shown_mode != self.mode;
            self.shown_path = path;
            self.shown_mode = self.mode;
            self.diff.show(&rows, top, cx);
        } else {
            self.diff.clear();
            self.shown_path = None;
        }
    }

    /// Takes a net answer; one for another ticket is dropped.
    pub(crate) fn net_answer(&mut self, answer: NetAnswer, cx: &mut impl FrameRequest) {
        let ticket = Ticket {
            session: answer.session,
            path: answer.path,
            revision: answer.revision,
        };
        if self.net.ticket() != Some(&ticket) || !matches!(self.net, Fetch::Asking(..)) {
            return;
        }
        self.net = match answer.file {
            Ok(file) => Fetch::Ready(ticket, file),
            Err(error) => Fetch::Failed(ticket, format!("No net diff: {error}").into()),
        };
        if self.mode == Mode::Net {
            self.show_rows(cx);
        }
        cx.request_frame();
    }

    /// Takes a steps answer; one for another ticket is dropped.
    pub(crate) fn steps_answer(&mut self, answer: StepsAnswer, cx: &mut impl FrameRequest) {
        let Some(ticket) = self.steps.ticket().cloned() else {
            return;
        };
        if ticket.path != answer.path
            || ticket.revision != answer.revision
            || !matches!(self.steps, Fetch::Asking(..))
        {
            return;
        }
        self.steps = match answer.file {
            Ok(file) => Fetch::Ready(ticket, file),
            Err(error) => Fetch::Failed(
                ticket,
                format!("The steps could not be read: {error}").into(),
            ),
        };
        if self.mode == Mode::Steps {
            self.show_rows(cx);
        }
        cx.request_frame();
    }

    /// Asks again after a failure: Retry.
    pub(crate) fn retry(&mut self) {
        match self.mode {
            Mode::Net => self.net = Fetch::None,
            Mode::Steps => self.steps = Fetch::None,
        }
    }

    /// The tab's `+N` and `-N`, made again only when the totals changed;
    /// a count of zero is empty and not drawn.
    pub fn counts(&mut self) -> (&str, &str) {
        let totals = (self.snap.added, self.snap.removed);
        if self.counted != Some(totals) {
            self.counted = Some(totals);
            self.counts = crate::feed::paint::fmt::counts(totals.0, totals.1);
        }
        (&self.counts.0, &self.counts.1)
    }

    /// The tab's counts as made last, for a frame that cannot make them;
    /// a count of zero is empty.
    pub fn counts_made(&self) -> Option<(&str, &str)> {
        self.counted
            .filter(|(a, r)| *a > 0 || *r > 0)
            .map(|_| (self.counts.0.as_str(), self.counts.1.as_str()))
    }

    /// What the narrow view's back row says: "‹ N files".
    pub fn back_label(&mut self) -> Arc<str> {
        let n = self.snap.files.len();
        if self.back.0 != n {
            let s = if n == 1 { "" } else { "s" };
            self.back = (n, format!("\u{2039} {n} file{s}").into());
        }
        Arc::clone(&self.back.1)
    }
}
