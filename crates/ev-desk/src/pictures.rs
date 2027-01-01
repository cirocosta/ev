//! Pictures in the feed: where the bytes of an attachment, the tiles of a
//! diagram and the raster of an SVG come from, and how a row learns that
//! one it placed has changed.
//!
//! The painters run on the prepare pool and never wait: they put an image
//! in a chunk by its key and move on. The loaders run on the image
//! store's own workers: a blob is fetched through [`Fetch`] (the data
//! plane's blob loader, which the store's worker waits on, never the UI
//! thread), decoded, shrunk, and handed to the store.
//!
//! **Keys.** An attachment's image is keyed by its blob reference (the
//! hex hash of its bytes), so one image shown in two rows, two tabs or
//! two sessions is one thumbnail. Open previews derive private keys from
//! that identity for their overview and original detail.
//!
//! **Rows that must paint again.** A row that placed a picture whose size
//! it had to guess, or whose load failed, is prepared again when the store
//! reports the key: the painter records the row's id under the key
//! ([`Pictures::note`]), `App::wake` drains the store's changed keys
//! ([`Pictures::changed`]) and the tab bumps the revision of each row. A
//! row whose size was known paints nothing new when its image arrives: its
//! chunk holds the draw, which shows the picture as soon as the renderer
//! finds it ready.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use ev_draw::image::{Demand, ImageKey, ImageRegistration, ImageState, ImageStore, Pixels};
use ev_live::{RequestError, SessionKey};
use ev_raster::diagram::{self, Diagram, Themed};
use ev_raster::{Raster, decode, svg};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;

/// How a blob is fetched: the session it belongs to, its reference, and
/// where the answer goes. It never blocks; the answer comes from another
/// thread.
pub type Fetch = Arc<
    dyn Fn(
            &SessionKey,
            &str,
            tokio_util::sync::CancellationToken,
            Box<dyn FnOnce(Result<Arc<[u8]>, RequestError>) + Send>,
        ) + Send
        + Sync,
>;

/// How long a load waits for a blob before it gives up.
const FETCH_LIMIT: Duration = Duration::from_secs(60);

/// What the thumbnails of the feed show: 80 points tall, at most 240
/// wide, as the product's.
pub const THUMB_HEIGHT: f32 = 80.0;
/// The widest a thumbnail shows.
pub const THUMB_WIDTH: f32 = 240.0;

/// The size a thumbnail of an image of `width` by `height` pixels shows
/// at, in points. An image with no known size is a square.
pub fn thumb_size(width: u32, height: u32) -> (f32, f32) {
    if width == 0 || height == 0 {
        return (THUMB_HEIGHT, THUMB_HEIGHT);
    }
    #[allow(clippy::cast_precision_loss)] // image sides are far below 2^24
    let (width, height) = (width as f32, height as f32);
    let h = THUMB_HEIGHT.min(height);
    let w = (h * width / height).clamp(h.min(24.0), THUMB_WIDTH);
    (w, h)
}

#[cfg(feature = "probe")]
thread_local! {
    static LAYOUT_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

mod preview_raster;
pub(crate) use preview_raster::PreviewRaster;

/// The pictures of every feed of the window.
pub struct Pictures {
    store: ImageStore,
    expanded: Mutex<Weak<crate::diagram::observe::Observer>>,
    pub(crate) refinement: crate::diagram::refine::Admissions,
    #[cfg(feature = "probe")]
    pub(crate) overview_gate: crate::md_preview::Gate,
    fetch: Mutex<(Fetch, Arc<preview_raster::BlobCache>)>,
    /// The rows that placed a key and must paint again when it changes.
    rows: Mutex<FxHashMap<ImageKey, Vec<(SessionKey, u64)>>>,
    /// only loads turned away by the normal queue, never admitted work
    deferred: Mutex<BTreeSet<ImageKey>>,
    failed_thumbnails: Arc<Mutex<FxHashMap<ImageKey, FailedThumbnail>>>,
    retry_seen: AtomicU64,
    svg_ready_seen: AtomicU64,
    dark: AtomicBool,
    document_budget: Arc<Mutex<DocumentBudget>>,
    document_rows: Mutex<FxHashMap<ImageKey, (SessionKey, Arc<DocumentBytes>)>>,
    /// The diagrams laid out so far, by the key of their source.
    layouts: Arc<Mutex<Layouts>>,
    /// A laid-out diagram in the colors of one theme (`true`: dark).
    themed: Mutex<FxHashMap<(ImageKey, bool), Arc<Themed>>>,
}

struct FailedThumbnail {
    session: SessionKey,
    reference: String,
    pixels: Option<(u32, u32)>,
}

#[derive(Default)]
struct DocumentBudget {
    used: usize,
    release: u64,
    // all feeds here share one window waker; rearm only on rejection
    wake: Option<ev_host::Waker>,
}

#[derive(Debug)]
pub(crate) enum DocumentRasterError {
    TooLarge,
    SvgTooLarge,
    Capacity(u64),
}

impl DocumentRasterError {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            Self::TooLarge => "The image exceeds 8 MiB",
            Self::SvgTooLarge => "The SVG exceeds 256 KiB",
            Self::Capacity(_) => "The preview image cache is full",
        }
    }
}

struct DocumentBytes {
    bytes: Arc<[u8]>,
    svg: bool,
    /// The size an SVG shows at, once decoded. Its raster has more pixels,
    /// to stay sharp on a Retina display.
    logical: OnceLock<(f32, f32)>,
    budget: Arc<Mutex<DocumentBudget>>,
}

impl DocumentBytes {
    fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

fn prepare_document_svg(bytes: &[u8]) -> Result<ev_raster::svg::Svg, String> {
    let source = std::str::from_utf8(bytes).map_err(|_| "The SVG is not UTF-8")?;
    ev_raster::svg::prepare(source)
}

impl Drop for DocumentBytes {
    fn drop(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let wake = {
            let mut budget = self.budget.lock();
            budget.used -= self.bytes.len();
            budget.release = budget.release.wrapping_add(1);
            budget.wake.take()
        };
        if let Some(wake) = wake {
            wake.wake();
        }
    }
}

/// How many layouts stay that nothing draws.
const LAYOUT_LIMIT: usize = 32;

type LayoutResult = Result<Arc<Diagram>, String>;

/// The diagrams laid out so far, by the key of their source, with when each
/// was last asked for.
#[derive(Default)]
struct Layouts {
    entries: FxHashMap<ImageKey, (u64, LayoutResult)>,
    used: u64,
}

impl Layouts {
    fn insert(&mut self, key: ImageKey, result: LayoutResult) {
        self.used += 1;
        self.entries.insert(key, (self.used, result));
    }

    fn touch(&mut self, key: ImageKey) -> Option<&LayoutResult> {
        let (used, result) = self.entries.get_mut(&key)?;
        self.used += 1;
        *used = self.used;
        Some(result)
    }
}

/// Where the layout of a diagram stands.
#[derive(Clone)]
pub enum Layout {
    /// A worker lays it out; the row guesses its height and paints again
    /// when it is done.
    Pending,
    /// Laid out: its size and scene are known.
    Ready(Arc<Diagram>),
    /// It does not parse: the words of `ev-mermaid`, with the line.
    Failed(String),
}

impl Pictures {
    /// Pictures that draw from `store` and fetch blobs with `fetch`.
    pub fn new(store: ImageStore, fetch: Fetch) -> Self {
        let svg_ready_seen = AtomicU64::new(store.scoped_ready_generation());
        Self {
            store,
            expanded: Mutex::default(),
            refinement: crate::diagram::refine::Admissions::default(),
            #[cfg(feature = "probe")]
            overview_gate: crate::md_preview::Gate::default(),
            fetch: Mutex::new((fetch, Arc::default())),
            rows: Mutex::new(FxHashMap::default()),
            deferred: Mutex::default(),
            failed_thumbnails: Arc::default(),
            retry_seen: AtomicU64::new(0),
            svg_ready_seen,
            dark: AtomicBool::new(true),
            document_budget: Arc::default(),
            document_rows: Mutex::default(),
            layouts: Arc::default(),
            themed: Mutex::new(FxHashMap::default()),
        }
    }

    /// Pictures that fetch nothing: for painters that draw no image.
    pub fn none() -> Self {
        Self::new(
            ImageStore::new(),
            Arc::new(|_, _, _, done| done(Err(RequestError::new("no blobs here")))),
        )
    }

    /// Fetches blobs with `fetch` from now on: the data plane was started
    /// again. Loads under way keep the fetch they began with.
    pub fn set_fetch(&self, fetch: Fetch) {
        *self.fetch.lock() = (fetch, Arc::default());
    }

    /// The store the renderer draws from.
    pub fn store(&self) -> &ImageStore {
        &self.store
    }

    /// Whether diagrams draw in the dark theme's colors.
    pub fn dark(&self) -> bool {
        self.dark.load(Ordering::Relaxed)
    }

    /// Tells the theme diagrams draw in. Returns whether it changed.
    pub fn set_dark(&self, dark: bool) -> bool {
        self.dark.swap(dark, Ordering::Relaxed) != dark
    }

    /// The thumbnail key for blob `reference`.
    pub fn thumbnail_key(reference: &str) -> ImageKey {
        ImageKey::of(reference.as_bytes()).derive(&[1])
    }

    /// Declares the thumbnail of blob `reference` of `session`,
    /// and starts loading it, unless the store knows it already. `size` is
    /// the size the image will have, when the attachment says it.
    pub fn request(
        &self,
        session: &SessionKey,
        reference: &str,
        pixels: Option<(u32, u32)>,
    ) -> ImageKey {
        self.request_thumbnail(session, reference, pixels, None)
    }

    pub(crate) fn request_thumbnail(
        &self,
        session: &SessionKey,
        reference: &str,
        pixels: Option<(u32, u32)>,
        row: Option<(&SessionKey, u64)>,
    ) -> ImageKey {
        let key = Self::thumbnail_key(reference);
        let (w, h) = pixels.map_or((THUMB_HEIGHT, THUMB_HEIGHT), |(w, h)| thumb_size(w, h));
        // at twice the pixels of the points it shows at
        let target = decode::Target::Cover {
            width: double(w),
            height: double(h),
        };
        let (fetch, session, reference) = (
            Arc::clone(&self.fetch.lock().0),
            session.clone(),
            reference.to_owned(),
        );
        let failed = Arc::clone(&self.failed_thumbnails);
        self.store.register(key, None, move |ctx| {
            let bytes = fetch_bytes(&fetch, &session, &reference).inspect_err(|_| {
                failed.lock().insert(
                    key,
                    FailedThumbnail {
                        session: session.clone(),
                        reference: reference.clone(),
                        pixels,
                    },
                );
            })?;
            let raster = decode::decode_with_bounds(
                &bytes,
                &decode::Limits::default(),
                target,
                |_, size| ctx.set_bounds(size, None),
            )?;
            pixels_of(raster)
        });
        self.demand_metadata(key, row);
        key
    }

    pub(crate) fn retry_thumbnails(&self, machine: &str) {
        self.failed_thumbnails.lock().retain(|&key, failed| {
            if failed.session.machine.as_ref() != machine {
                return true;
            }
            // a failed normal image must be removed before it can be registered again
            self.store.remove(key);
            self.request(&failed.session, &failed.reference, failed.pixels);
            false
        });
    }

    /// Produces the preview overview and optional original from a single
    /// decode. Closing the preview releases the lane from waiting on its
    /// blob; only an in-flight decode or upload can outlive the close.
    pub(crate) fn open_attachment(&self, session: &SessionKey, reference: &str) -> PreviewRaster {
        let (fetch, cache) = self.fetch.lock().clone();
        let session = session.clone();
        let fallback = Self::thumbnail_key(reference);
        PreviewRaster::open_attachment(
            &self.store,
            fallback,
            fetch,
            session,
            reference.into(),
            cache,
        )
    }

    pub(crate) fn open_document_image(&self, key: ImageKey) -> Option<(PreviewRaster, u64)> {
        let encoded = Arc::clone(&self.document_rows.lock().get(&key)?.1);
        let size = encoded.bytes.len() as u64;
        // share the already admitted bytes, including their budget charge
        Some((
            PreviewRaster::open(&self.store, key, move || {
                if encoded.svg {
                    prepare_document_svg(encoded.bytes())?
                        .render_png()
                        .map(Arc::from)
                } else {
                    Ok(Arc::clone(&encoded.bytes))
                }
            }),
            size,
        ))
    }

    /// Loads the exact session blob for a canvas. The worker keeps the
    /// straight pixels for export and makes the texture from the same decode.
    pub(crate) fn request_local_canvas(
        &self,
        key: ImageKey,
        bytes: Arc<[u8]>,
        source: Arc<OnceLock<Raster>>,
    ) {
        let _ = self.store.request_isolated(key, move |ctx| {
            if let Some(raster) = source.get() {
                return pixels_of(raster.clone());
            }
            let raster = decode::decode_still(
                &bytes,
                &decode::Limits::default(),
                decode::Target::default(),
                |w, h| ctx.set_size(w, h),
            )?;
            let pixels = pixels_of(raster.clone())?;
            let _ = source.set(raster);
            Ok(pixels)
        });
    }

    pub(crate) fn request_canvas_image(
        &self,
        key: ImageKey,
        session: SessionKey,
        reference: Arc<str>,
        source: Arc<OnceLock<Raster>>,
        replacing: bool,
    ) {
        let fetch = Arc::clone(&self.fetch.lock().0);
        let _ = self.store.request_isolated(key, move |ctx| {
            if let Some(raster) = source.get() {
                return pixels_of(raster.clone());
            }
            let bytes = fetch_bytes(&fetch, &session, &reference)?;
            let limits = decode::Limits::default();
            let target = decode::Target::default();
            let size = |w, h| ctx.set_size(w, h);
            let raster = if replacing {
                decode::decode_still(&bytes, &limits, target, size)
            } else {
                decode::decode(&bytes, &limits, target, size)
            }?;
            let pixels = pixels_of(raster.clone())?;
            let _ = source.set(raster);
            Ok(pixels)
        });
    }

    /// Queues decode after the asynchronous workspace read has returned.
    pub(crate) fn document_raster(
        &self,
        key: ImageKey,
        bytes: Arc<[u8]>,
        preview: &SessionKey,
        wake: Option<&ev_host::Waker>,
    ) -> Result<(), DocumentRasterError> {
        self.document_image(key, bytes, preview, wake, false)
    }

    pub(crate) fn document_image(
        &self,
        key: ImageKey,
        bytes: Arc<[u8]>,
        preview: &SessionKey,
        wake: Option<&ev_host::Waker>,
        svg: bool,
    ) -> Result<(), DocumentRasterError> {
        // decoded and texture budgets do not include the encoded data
        // a reloadable loader holds.
        const MAX_ENCODED: usize = 32 << 20;
        let len = bytes.len();
        if svg && len > ev_raster::svg::MAX_SOURCE {
            return Err(DocumentRasterError::SvgTooLarge);
        }
        let limits = decode::Limits::default();
        if len > limits.max_bytes {
            return Err(DocumentRasterError::TooLarge);
        }
        {
            let mut budget = self.document_budget.lock();
            if len > MAX_ENCODED - budget.used {
                // arm in the same critical section as the check so a release cannot be lost
                if let Some(wake) = wake {
                    budget.wake = Some(wake.clone());
                }
                return Err(DocumentRasterError::Capacity(budget.release));
            }
            budget.used += len;
        }
        let encoded = Arc::new(DocumentBytes {
            bytes,
            svg,
            logical: OnceLock::new(),
            budget: Arc::clone(&self.document_budget),
        });
        self.document_rows
            .lock()
            .insert(key, (preview.clone(), Arc::clone(&encoded)));
        self.store.register(key, None, move |_| {
            let raster = if encoded.svg {
                let svg = prepare_document_svg(encoded.bytes())?;
                let _ = encoded.logical.set(svg.logical_size());
                let (width, height) = svg.limit();
                svg.render(width, height)
            } else {
                decode::decode(
                    encoded.bytes(),
                    &limits,
                    decode::Target::default(),
                    |_, _| {},
                )
            }?;
            pixels_of(raster)
        });
        self.demand_metadata(key, None);
        Ok(())
    }

    /// The size a document image of `pixels` shows at, before fitting a column.
    pub(crate) fn document_size(&self, key: ImageKey, pixels: (u32, u32)) -> (f32, f32) {
        let rows = self.document_rows.lock();
        let logical = rows.get(&key).and_then(|(_, row)| row.logical.get());
        #[allow(clippy::cast_precision_loss)] // the decoder bounds both sides
        logical.map_or((pixels.0 as f32, pixels.1 as f32), |size| *size)
    }

    pub(crate) fn document_release(&self) -> u64 {
        self.document_budget.lock().release
    }

    pub(crate) fn forget_document_raster(&self, key: ImageKey) {
        self.deferred.lock().remove(&key);
        self.store.remove(key);
        self.document_rows.lock().remove(&key);
    }

    #[cfg(feature = "probe")]
    pub fn layout_hashes_on_current_thread() -> usize {
        LAYOUT_HASHES.get()
    }

    // previews cache the same source identity on their document worker.
    pub(crate) fn layout_key(source: &str) -> ImageKey {
        #[cfg(feature = "probe")]
        LAYOUT_HASHES.set(LAYOUT_HASHES.get() + 1);
        ImageKey::of(source.as_bytes()).derive(&[3])
    }

    /// Starts laying out the Mermaid `source` unless it is known, and
    /// says where it stands. The key names the layout; a row whose layout
    /// is pending notes it with [`Pictures::note`].
    pub fn layout(&self, source: &str) -> (ImageKey, Layout) {
        self.layout_for(source, None)
    }

    pub(crate) fn layout_for(
        &self,
        source: &str,
        row: Option<(&SessionKey, u64)>,
    ) -> (ImageKey, Layout) {
        let key = Self::layout_key(source);
        // eviction must not come between the cache miss and arming the row
        let mut layouts = self.layouts.lock();
        if let Some(result) = layouts.touch(key) {
            let layout = match result {
                Ok(diagram) => Layout::Ready(Arc::clone(diagram)),
                Err(reason) => Layout::Failed(reason.clone()),
            };
            return (key, layout);
        }
        let (text, table) = (source.to_owned(), Arc::clone(&self.layouts));
        self.store.register(key, None, move |_| {
            let made = diagram::layout(&text).map(Arc::new);
            let status = made.as_ref().map(|_| ()).map_err(Clone::clone);
            table.lock().insert(key, made);
            status?;
            // the store holds pixels for a key: this stands for the layout
            Pixels::from_straight(1, 1, vec![0; 4])
        });
        let state = self.demand_metadata(key, row);
        drop(layouts);
        let layout = match state {
            ImageState::Failed(reason) => Layout::Failed(reason.to_string()),
            _ => Layout::Pending,
        };
        (key, layout)
    }

    #[cfg(feature = "probe")]
    pub(crate) fn with_layout_cache_held(&self, f: impl FnOnce()) {
        let _held = self.layouts.lock();
        f();
    }

    // Harnesses use the cache as an oracle; input and paint use the prepared chunk.
    #[cfg(any(test, feature = "perf"))]
    pub(crate) fn ready_layout(&self, key: ImageKey) -> Option<Arc<Diagram>> {
        let layouts = self.layouts.try_lock()?;
        layouts.entries.get(&key)?.1.as_ref().ok().map(Arc::clone)
    }

    // An assertion after the fixture observed readiness must distinguish
    // a busy cache from an absent scene. Never use this in frame callbacks.
    #[cfg(any(test, feature = "perf"))]
    pub(crate) fn fixture_ready_layout(&self, key: ImageKey) -> Option<Arc<Diagram>> {
        let layouts = self
            .layouts
            .try_lock_for(Duration::from_secs(1))
            .expect("fixture diagram cache remained busy");
        layouts.entries.get(&key)?.1.as_ref().ok().map(Arc::clone)
    }

    pub(crate) fn attach_expanded(&self, observer: &Arc<crate::diagram::observe::Observer>) {
        *self.expanded.lock() = Arc::downgrade(observer);
    }

    pub(crate) fn clear_expanded(&self, observer: &Arc<crate::diagram::observe::Observer>) {
        let mut current = self.expanded.lock();
        if current.ptr_eq(&Arc::downgrade(observer)) {
            *current = Weak::new();
        }
    }

    pub(crate) fn sample_expanded(&self, waker: &ev_host::Waker) -> Option<u64> {
        let observer = self.expanded.lock().upgrade()?;
        observer.sample(&self.store, waker)
    }

    /// The size of the Mermaid `source` in diagram units, when it is laid
    /// out already: for an estimate, which starts nothing.
    pub fn laid_out_size(&self, source: &str) -> Option<(f32, f32)> {
        let key = Self::layout_key(source);
        match self.layouts.lock().touch(key) {
            Some(Ok(diagram)) => Some(diagram.size()),
            _ => None,
        }
    }

    /// The diagram `key` laid out, in the colors of `dark`.
    pub fn themed(&self, key: ImageKey, dark: bool) -> Result<Arc<Themed>, String> {
        self.theme_for_tile(key, dark, None)
    }

    fn theme_for_tile(
        &self,
        key: ImageKey,
        dark: bool,
        tile: Option<ImageKey>,
    ) -> Result<Arc<Themed>, String> {
        // a diagram held here counts as in use: it is not evicted before its
        // theme is in place
        let diagram = match self.layouts.lock().touch(key) {
            Some(Ok(diagram)) => Arc::clone(diagram),
            Some(Err(reason)) => return Err(reason.clone()),
            None => {
                // discard an orphaned tile's answer so a later registration can load it
                if let Some(tile) = tile {
                    self.store.remove(tile);
                }
                return Err("the diagram is not laid out".to_owned());
            }
        };
        Ok(Arc::clone(
            self.themed
                .lock()
                .entry((key, dark))
                .or_insert_with(|| diagram.themed(crate::theme::mermaid_colors(dark))),
        ))
    }

    /// The key of tile (`col`, `row`) of the diagram `layout` in a theme
    /// at `per_unit` device pixels to a diagram unit.
    pub fn tile_key(
        layout: ImageKey,
        dark: bool,
        per_unit: f32,
        (col, row): (u32, u32),
    ) -> ImageKey {
        let colors = crate::theme::mermaid_colors(dark);
        layout.derive(&[
            colors.id(),
            u64::from(per_unit.to_bits()),
            u64::from(col),
            u64::from(row),
        ])
    }

    /// Declares a tile of a diagram: it rasterizes when a frame nears it,
    /// not before (`register`, not `request`).
    pub fn register_tile(
        self: &Arc<Self>,
        layout: ImageKey,
        key: ImageKey,
        dark: bool,
        per_unit: f32,
        at: (u32, u32, u32, u32),
    ) {
        // weak: the store keeps this loader for reloads, and the pictures
        // own the store, so a strong capture would keep both alive forever
        let pictures = Arc::downgrade(self);
        let (col, row) = (at.0 / diagram::TILE, at.1 / diagram::TILE);
        self.store.register(key, Some((at.2, at.3)), move |_| {
            let pictures = pictures.upgrade().ok_or("the diagrams are gone")?;
            let themed = pictures.theme_for_tile(layout, dark, Some(key))?;
            pixels_of(themed.tile(per_unit, col, row)?)
        });
    }

    pub(crate) fn register_overview(
        self: &Arc<Self>,
        layout: ImageKey,
        key: ImageKey,
        dark: bool,
        per_unit: f32,
        at: (u32, u32, u32, u32),
    ) {
        #[cfg(not(feature = "probe"))]
        self.register_tile(layout, key, dark, per_unit, at);
        #[cfg(feature = "probe")]
        {
            let pictures = Arc::downgrade(self);
            let gate = self.overview_gate.clone();
            let (col, row) = (at.0 / diagram::TILE, at.1 / diagram::TILE);
            self.store.register(key, Some((at.2, at.3)), move |_| {
                gate.wait();
                let pictures = pictures.upgrade().ok_or("the diagrams are gone")?;
                pixels_of(
                    pictures
                        .theme_for_tile(layout, dark, Some(key))?
                        .tile(per_unit, col, row)?,
                )
            });
        }
    }

    /// Registers the raster of the SVG `source` at `size` pixels. A
    /// prepared row owns its registration for as long as it can draw it.
    pub fn request_svg(
        &self,
        source: &Arc<str>,
        size: (u32, u32),
    ) -> Result<ImageRegistration, &'static str> {
        let key =
            ImageKey::of(source.as_bytes()).derive(&[4, u64::from(size.0), u64::from(size.1)]);
        let text = Arc::clone(source);
        self.store.register_scoped(key, Some(size), move |_| {
            let picture = svg::prepare(&text)?;
            pixels_of(picture.render(size.0, size.1)?)
        })
    }

    /// Notes that `row` of `session` placed `key` and must paint again
    /// when the store reports it.
    pub fn note(&self, key: ImageKey, session: &SessionKey, row: u64) {
        let mut rows = self.rows.lock();
        Self::note_row(rows.entry(key).or_default(), session, row);
    }

    fn note_row(list: &mut Vec<(SessionKey, u64)>, session: &SessionKey, row: u64) {
        if !list.iter().any(|(s, r)| s == session && *r == row) {
            list.push((session.clone(), row));
        }
    }

    // a placeholder without dimensions may have no draw to retry the load.
    // arm its row before starting, even if another painter started it first.
    fn demand_metadata(&self, key: ImageKey, row: Option<(&SessionKey, u64)>) -> ImageState {
        self.store.watch(key);
        let state = {
            let mut rows = self.rows.lock();
            let state = self.store.peek(key);
            if !matches!(state, ImageState::Pending { .. }) {
                return state;
            }
            if let Some((session, row)) = row {
                Self::note_row(rows.entry(key).or_default(), session, row);
            }
            state
        };
        let generation = self.store.generation();
        if self.store.try_demand(key) == Demand::Deferred {
            self.deferred.lock().insert(key);
            // a capacity wake could have run between refusal and insertion.
            if self.store.generation() != generation
                && self.store.try_demand(key) != Demand::Deferred
            {
                self.deferred.lock().remove(&key);
            }
        }
        state
    }

    fn retry_metadata(&self) {
        let generation = self.store.generation();
        if self.retry_seen.swap(generation, Ordering::Relaxed) == generation {
            return;
        }
        let count = self.deferred.lock().len();
        for _ in 0..count {
            let Some(key) = self.deferred.lock().first().copied() else {
                break;
            };
            // a full queue arms the next wake for the rest of the set.
            if self.store.try_demand(key) == Demand::Deferred {
                break;
            }
            self.deferred.lock().remove(&key);
        }
    }

    pub(crate) fn note_pending_svg(
        &self,
        registration: &ImageRegistration,
        session: &SessionKey,
        row: u64,
        expand: bool,
    ) {
        self.note(registration.key(), session, row);
        if expand {
            registration.watch_ready();
        } else {
            registration.watch_failure();
        }
    }

    pub(crate) fn take_svg_redraw(&self) -> bool {
        let generation = self.store.scoped_ready_generation();
        self.svg_ready_seen.swap(generation, Ordering::Relaxed) != generation
    }

    #[cfg(test)]
    pub(crate) fn noted_rows(&self) -> usize {
        self.rows.lock().values().map(Vec::len).sum()
    }

    fn trim_layouts(&self) {
        // a frame does not wait for the cache: the next one trims
        let (Some(mut layouts), Some(mut themed)) =
            (self.layouts.try_lock(), self.themed.try_lock())
        else {
            return;
        };
        let excess = layouts.entries.len().saturating_sub(LAYOUT_LIMIT);
        if excess == 0 {
            return;
        }
        let waiting = self.rows.lock();
        let mut unused = Vec::new();
        for (&key, (used, result)) in &layouts.entries {
            // a waiting row needs the store's completion before it can hold a layout
            if waiting.contains_key(&key) {
                continue;
            }
            let internal_refs = 1
                + usize::from(themed.contains_key(&(key, false)))
                + usize::from(themed.contains_key(&(key, true)));
            // prepared chunks and expanded diagrams own their layout while they can draw it
            if !result
                .as_ref()
                .is_ok_and(|diagram| Arc::strong_count(diagram) > internal_refs)
            {
                unused.push((*used, key));
            }
        }
        unused.sort_unstable_by_key(|&(used, _)| used);
        for (_, key) in unused.into_iter().take(excess) {
            themed.remove(&(key, false));
            themed.remove(&(key, true));
            layouts.entries.remove(&key);
            // without its layout, a ready completion marker would prevent another load
            self.store.remove(key);
        }
    }

    /// The rows to paint again for the keys that changed since the last
    /// call, by session. a capacity wake only retries deferred metadata.
    pub fn changed(&self) -> Vec<(SessionKey, u64)> {
        self.trim_layouts();
        self.retry_metadata();
        let mut keys = Vec::new();
        if self.store.drain_changed(&mut keys) == 0 {
            return Vec::new();
        }
        let mut rows = self.rows.lock();
        let document_rows = self.document_rows.lock();
        let mut out = Vec::new();
        for key in keys {
            if let Some((preview, _)) = document_rows.get(&key) {
                // document rasters remain reloadable after a successful decode.
                self.store.watch(key);
                out.push((preview.clone(), key.0));
            } else if let Some(watched) = rows.remove(&key)
                && self.store.contains(key)
            {
                out.extend(watched);
            }
        }
        out.sort_unstable_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        out.dedup();
        out
    }
}

/// `points` at twice the pixels, at least one.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // thumbnail sides
fn double(points: f32) -> u32 {
    ((points * 2.0).round() as u32).max(1)
}

type BlobReply = Result<Arc<[u8]>, RequestError>;

/// The bytes of a blob, waiting on the data plane's answer.
fn fetch_bytes(fetch: &Fetch, session: &SessionKey, reference: &str) -> Result<Arc<[u8]>, String> {
    let (tx, rx) = mpsc::channel();
    fetch(
        session,
        reference,
        tokio_util::sync::CancellationToken::new(),
        Box::new(move |result| {
            let _ = tx.send(result);
        }),
    );
    wait_for_blob(&rx)
}

fn wait_for_blob(rx: &mpsc::Receiver<BlobReply>) -> Result<Arc<[u8]>, String> {
    match rx.recv_timeout(FETCH_LIMIT) {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(error)) => Err(error.to_string()),
        Err(mpsc::RecvTimeoutError::Timeout) => Err("The image did not arrive".to_owned()),
        // the data plane dropped the load: it shut down
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("The image could not be loaded".to_owned())
        }
    }
}

/// The store's pixels of a decoded or rasterized picture.
pub fn pixels_of(raster: Raster) -> Result<Pixels, String> {
    if raster.premultiplied {
        Pixels::from_premultiplied(raster.width, raster.height, raster.rgba)
    } else {
        Pixels::from_straight(raster.width, raster.height, raster.rgba)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thumbnail_is_80_points_tall_and_at_most_240_wide_like_the_products() {
        assert_eq!(thumb_size(640, 480), (80.0 * 640.0 / 480.0, 80.0));
        // a wide picture is cropped to 240
        assert_eq!(thumb_size(3000, 100), (240.0, 80.0));
        // a small one keeps its own height
        assert_eq!(thumb_size(40, 40), (40.0, 40.0));
        // an unknown size is a square
        assert_eq!(thumb_size(0, 0), (80.0, 80.0));
        // a very narrow one is not thinner than 24 points
        assert_eq!(thumb_size(5, 200).0, 24.0);
    }

    #[test]
    fn mermaid_tile_canvas_matches_the_desk_background_in_both_themes() {
        let pictures = Pictures::none();
        let source = "flowchart LR\nA -->|edge label| B";
        let key = Pictures::layout_key(source);
        pictures
            .layouts
            .lock()
            .insert(key, Ok(Arc::new(diagram::layout(source).unwrap())));
        for dark in [false, true] {
            let bg = crate::theme::palette(dark)
                .get(ev_draw::color::PaletteIndex(crate::theme::role::BG));
            let themed = pictures.themed(key, dark).unwrap();
            let tile = themed.tile(1.0, 0, 0).unwrap();
            assert_eq!(&tile.rgba[..4], &[bg.r, bg.g, bg.b, 255], "dark={dark}");
        }
        assert_ne!(
            Pictures::tile_key(key, false, 1.0, (0, 0)),
            Pictures::tile_key(key, true, 1.0, (0, 0)),
        );
    }

    #[test]
    fn mermaid_cache_evicts_the_oldest_unused_layout_and_its_themes() {
        let pictures = Arc::new(Pictures::none());
        let load = |n| {
            let source = format!("flowchart LR\nA --> B{n}");
            let (key, _) = pictures.layout(&source);
            assert!(pictures.store.wait_idle(Duration::from_secs(10)));
            let (_, Layout::Ready(diagram)) = pictures.layout(&source) else {
                panic!("diagram {n} did not lay out");
            };
            (key, diagram)
        };
        let (visible, _painted) = load(0);
        let (recent, _) = load(1);
        let (old, _) = load(2);
        let tile = Pictures::tile_key(old, false, 1.0, (0, 0));
        pictures.register_tile(old, tile, false, 1.0, (0, 0, 64, 64));
        for dark in [false, true] {
            pictures.themed(old, dark).unwrap();
        }
        for n in 3..LAYOUT_LIMIT {
            load(n);
        }
        load(1);
        load(LAYOUT_LIMIT);
        pictures.changed();
        assert!(
            pictures.ready_layout(old).is_none(),
            "the least recently used unpinned layout should be gone"
        );
        assert!(pictures.ready_layout(visible).is_some());
        assert!(pictures.ready_layout(recent).is_some());
        assert!(pictures.themed.lock().is_empty());
        assert!(!matches!(pictures.store.peek(old), ImageState::Ready(_)));
        pictures.store.demand(tile);
        assert!(pictures.store.wait_idle(Duration::from_secs(10)));
        load(2);
        pictures.register_tile(old, tile, false, 1.0, (0, 0, 64, 64));
        pictures.store.demand(tile);
        assert!(pictures.store.wait_idle(Duration::from_secs(10)));
        assert!(matches!(pictures.store.peek(tile), ImageState::Ready(_)));
    }

    #[test]
    fn a_registered_tile_does_not_keep_the_pictures_alive() {
        // a private store, and a tile that no frame ever asks for: the
        // store keeps the tile's loader, and the loader must not own the
        // pictures that own the store
        let pictures = Arc::new(Pictures::none());
        let layout = ImageKey::of(b"layout");
        let key = Pictures::tile_key(layout, false, 1.0, (0, 0));
        pictures.register_tile(layout, key, false, 1.0, (0, 0, 64, 64));
        let weak = Arc::downgrade(&pictures);
        drop(pictures);
        assert!(weak.upgrade().is_none(), "the loader kept the pictures");
    }

    #[test]
    fn recording_a_pending_svg_row_replays_a_failure_that_already_finished() {
        for initially_watched in [false, true] {
            let pictures = Pictures::none();
            let store = pictures.store();
            let key = ImageKey::of(b"failed scope");
            let registration = store
                .register_scoped(key, Some((32, 16)), |_| Err("bad SVG".into()))
                .unwrap();
            if initially_watched {
                store.watch(key);
            }
            store.demand(key);
            assert!(store.wait_idle(Duration::from_secs(10)));
            assert!(pictures.changed().is_empty(), "no row was recorded yet");

            let session = SessionKey::new("local", "feed");
            pictures.note_pending_svg(&registration, &session, 7, false);
            assert_eq!(pictures.changed(), [(session, 7)]);
            assert_eq!(pictures.changed(), Vec::<(SessionKey, u64)>::new());
            assert!(
                !pictures.take_svg_redraw(),
                "the failure used the row watch"
            );
        }
    }

    #[test]
    fn thumbnail_keys_are_stable_and_distinct_by_blob() {
        let a = Pictures::thumbnail_key("abc");
        assert_eq!(a, Pictures::thumbnail_key("abc"));
        assert_ne!(a, Pictures::thumbnail_key("abd"));
    }
}

#[cfg(test)]
#[path = "pictures/expanded_tests.rs"]
mod expanded_tests;

#[cfg(test)]
mod admission;
