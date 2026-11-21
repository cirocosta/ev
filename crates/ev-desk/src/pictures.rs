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

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use ev_draw::image::{ImageKey, ImageRegistration, ImageStore, Pixels};
use ev_live::{RequestError, SessionKey};
use ev_raster::diagram::{self, Colors, Diagram, Themed};
use ev_raster::{Raster, decode, svg};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;

/// How a blob is fetched: the session it belongs to, its reference, and
/// where the answer goes. It never blocks; the answer comes from another
/// thread.
pub type Fetch = Arc<
    dyn Fn(&SessionKey, &str, Box<dyn FnOnce(Result<Arc<[u8]>, RequestError>) + Send>)
        + Send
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

/// The variants of an image's key.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Variant {
    /// The thumbnail of a message, cropped to its box.
    Thumb,
    /// The whole picture, as large as the preview shows it.
    Full,
}

#[cfg(feature = "probe")]
thread_local! {
    static LAYOUT_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One open raster preview. The store owns uploaded/decoded images; this
/// mailbox holds at most one unuploaded native buffer (16 MiB).
pub(crate) struct PreviewRaster {
    pub(crate) overview: ImageKey,
    pub(crate) fallback: ImageKey,
    detail: ImageKey,
    staged: Arc<Mutex<Option<Pixels>>>,
    requested_detail: bool,
}

impl PreviewRaster {
    pub(crate) fn detail(&mut self, store: &ImageStore) -> Option<ImageKey> {
        if !self.requested_detail {
            if !self.staged.try_lock()?.is_some() {
                return None;
            }
            let staged = Arc::downgrade(&self.staged);
            let _ = store.request_isolated(self.detail, move |_| {
                staged
                    .upgrade()
                    .and_then(|staged| staged.lock().take())
                    .ok_or_else(|| "Original pixels are no longer resident".into())
            });
            self.requested_detail = true;
        }
        // Detail is optional. If it falls out of the store, use the overview
        // rather than compete for the same texture budget on each frame.
        matches!(
            store.peek(self.detail),
            ev_draw::image::ImageState::Ready(_)
        )
        .then_some(self.detail)
    }

    pub(crate) fn remove(self, store: &ImageStore) {
        store.remove(self.overview);
        store.remove(self.detail);
    }
}

fn admits_detail(source: decode::Probe) -> bool {
    const MAX_DETAIL_SIDE: u32 = 4096;
    const MAX_DETAIL_BYTES: u64 = 16 << 20;
    source.width.max(source.height) <= MAX_DETAIL_SIDE
        && u64::from(source.width) * u64::from(source.height) * 4 <= MAX_DETAIL_BYTES
}

/// The pictures of every feed of the window.
pub struct Pictures {
    store: ImageStore,
    expanded: Mutex<Weak<crate::md_preview::expanded::observe::Observer>>,
    pub(crate) refinement: crate::md_preview::expanded::refine::Admissions,
    #[cfg(feature = "probe")]
    pub(crate) overview_gate: crate::md_preview::Gate,
    fetch: Mutex<Fetch>,
    /// The rows that placed a key and must paint again when it changes.
    rows: Mutex<FxHashMap<ImageKey, Vec<(SessionKey, u64)>>>,
    svg_ready_seen: AtomicU64,
    dark: AtomicBool,
    document_bytes: Arc<AtomicUsize>,
    document_rows: Mutex<FxHashMap<ImageKey, (SessionKey, Arc<DocumentBytes>)>>,
    /// The diagrams laid out so far, by the key of their source.
    layouts: Arc<Mutex<Layouts>>,
    /// A laid-out diagram in the colors of one theme (`true`: dark).
    themed: Mutex<FxHashMap<(ImageKey, bool), Arc<Themed>>>,
}

struct DocumentBytes {
    bytes: Arc<[u8]>,
    used: Arc<AtomicUsize>,
}

impl DocumentBytes {
    fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for DocumentBytes {
    fn drop(&mut self) {
        self.used.fetch_sub(self.bytes.len(), Ordering::Relaxed);
    }
}

/// The diagrams laid out so far, by the key of their source.
type Layouts = FxHashMap<ImageKey, Result<Arc<Diagram>, String>>;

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
            refinement: crate::md_preview::expanded::refine::Admissions::default(),
            #[cfg(feature = "probe")]
            overview_gate: crate::md_preview::Gate::default(),
            fetch: Mutex::new(fetch),
            rows: Mutex::new(FxHashMap::default()),
            svg_ready_seen,
            dark: AtomicBool::new(true),
            document_bytes: Arc::default(),
            document_rows: Mutex::default(),
            layouts: Arc::default(),
            themed: Mutex::new(FxHashMap::default()),
        }
    }

    /// Pictures that fetch nothing: for painters that draw no image.
    pub fn none() -> Self {
        Self::new(
            ImageStore::new(),
            Arc::new(|_, _, done| done(Err(RequestError::new("no blobs here")))),
        )
    }

    /// Fetches blobs with `fetch` from now on: the data plane was started
    /// again. Loads under way keep the fetch they began with.
    pub fn set_fetch(&self, fetch: Fetch) {
        *self.fetch.lock() = fetch;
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

    /// The key of the image of blob `reference` in `variant`.
    pub fn key(reference: &str, variant: Variant) -> ImageKey {
        ImageKey::of(reference.as_bytes()).derive(&[match variant {
            Variant::Thumb => 1,
            Variant::Full => 2,
        }])
    }

    /// Declares the image of blob `reference` of `session` in `variant`,
    /// and starts loading it, unless the store knows it already. `size` is
    /// the size the image will have, when the attachment says it.
    pub fn request(
        &self,
        session: &SessionKey,
        reference: &str,
        variant: Variant,
        pixels: Option<(u32, u32)>,
    ) -> ImageKey {
        let key = Self::key(reference, variant);
        let target = match (variant, pixels) {
            (Variant::Thumb, size) => {
                let (w, h) = size.map_or((THUMB_HEIGHT, THUMB_HEIGHT), |(w, h)| thumb_size(w, h));
                // at twice the pixels of the points it shows at
                decode::Target::Cover {
                    width: double(w),
                    height: double(h),
                }
            }
            (Variant::Full, _) => decode::Target::default(),
        };
        let (fetch, session, reference) = (
            Arc::clone(&self.fetch.lock()),
            session.clone(),
            reference.to_owned(),
        );
        self.store.request(key, move |ctx| {
            let bytes = fetch_bytes(&fetch, &session, &reference)?;
            let raster = decode::decode_with_bounds(
                &bytes,
                &decode::Limits::default(),
                target,
                |source, size| {
                    let bounds =
                        (variant == Variant::Full).then_some((source.width, source.height));
                    ctx.set_bounds(size, bounds);
                },
            )?;
            pixels_of(raster)
        });
        key
    }

    /// Produces the preview overview and optional original from a single
    /// decode. The isolated lane serializes this work even across a close
    /// and reopen while an earlier decode/fetch is still running.
    pub(crate) fn open_attachment(&self, session: &SessionKey, reference: &str) -> PreviewRaster {
        let fetch = Arc::clone(&self.fetch.lock());
        let session = session.clone();
        let fallback = Self::key(reference, Variant::Thumb);
        let reference = reference.to_owned();
        self.open_raster(fallback, move || fetch_bytes(&fetch, &session, &reference))
    }

    pub(crate) fn open_document_image(&self, key: ImageKey) -> Option<(PreviewRaster, u64)> {
        let encoded = Arc::clone(&self.document_rows.lock().get(&key)?.1);
        let size = encoded.bytes.len() as u64;
        // share the already admitted bytes, including their budget charge
        Some((
            self.open_raster(key, move || Ok(Arc::clone(&encoded.bytes))),
            size,
        ))
    }

    fn open_raster(
        &self,
        fallback: ImageKey,
        bytes: impl Fn() -> Result<Arc<[u8]>, String> + Send + Sync + 'static,
    ) -> PreviewRaster {
        static NEXT_PREVIEW: AtomicU64 = AtomicU64::new(0);
        let overview = fallback.derive(&[NEXT_PREVIEW.fetch_add(1, Ordering::Relaxed), 5]);
        let detail = overview.derive(&[5]);
        let staged = Arc::new(Mutex::new(None));
        let target = Arc::downgrade(&staged);
        let started = AtomicBool::new(false);
        let _ = self.store.request_isolated(overview, move |ctx| {
            if started.swap(true, Ordering::Relaxed) || target.strong_count() == 0 {
                return Err("Preview pixels are no longer resident".into());
            }
            let bytes = bytes()?;
            if target.strong_count() == 0 {
                return Err("Preview was dismissed".into());
            }
            let (overview, original) = decode::decode_with_detail(
                &bytes,
                &decode::Limits::default(),
                |source, size| ctx.set_bounds(size, Some((source.width, source.height))),
                |source| target.strong_count() != 0 && admits_detail(source),
            )?;
            let overview = pixels_of(overview)?;
            if let Some(original) = original.and_then(|raster| pixels_of(raster).ok())
                && let Some(target) = target.upgrade()
            {
                *target.lock() = Some(original);
            }
            Ok(overview)
        });
        PreviewRaster {
            overview,
            fallback,
            detail,
            staged,
            requested_detail: false,
        }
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
        let fetch = Arc::clone(&self.fetch.lock());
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
    ) -> Result<(), &'static str> {
        // decoded and texture budgets do not include the encoded data
        // a reloadable loader holds.
        const MAX_ENCODED: usize = 32 << 20;
        let len = bytes.len();
        let limits = decode::Limits::default();
        if len > limits.max_bytes {
            return Err("The image exceeds 8 MiB");
        }
        self.document_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (len <= MAX_ENCODED - used).then_some(used + len)
            })
            .map_err(|_| "The preview image cache is full")?;
        let encoded = Arc::new(DocumentBytes {
            bytes,
            used: Arc::clone(&self.document_bytes),
        });
        self.document_rows
            .lock()
            .insert(key, (preview.clone(), Arc::clone(&encoded)));
        self.store.register(key, None, move |_| {
            let raster = decode::decode(
                encoded.bytes(),
                &limits,
                decode::Target::default(),
                |_, _| {},
            )?;
            pixels_of(raster)
        });
        self.store.watch(key);
        self.store.demand(key);
        Ok(())
    }

    pub(crate) fn forget_document_raster(&self, key: ImageKey) {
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
        use ev_draw::image::ImageState;
        let key = Self::layout_key(source);
        let (text, table) = (source.to_owned(), Arc::clone(&self.layouts));
        self.store.request(key, move |_| {
            let made = diagram::layout(&text).map(Arc::new);
            let status = made.as_ref().map(|_| ()).map_err(Clone::clone);
            table.lock().insert(key, made);
            status?;
            // the store holds pixels for a key: this stands for the layout
            Pixels::from_straight(1, 1, vec![0; 4])
        });
        let state = match self.store.get(key) {
            ImageState::Ready(_) => match self.layouts.lock().get(&key) {
                Some(Ok(diagram)) => Layout::Ready(Arc::clone(diagram)),
                Some(Err(reason)) => Layout::Failed(reason.clone()),
                // evicted and being laid out again
                None => Layout::Pending,
            },
            ImageState::Failed(reason) => Layout::Failed(reason.to_string()),
            ImageState::Pending { .. } => Layout::Pending,
        };
        if matches!(state, Layout::Pending) {
            self.store.watch(key);
        }
        (key, state)
    }

    // no source hashing, layout, or destruction under a UI lookup guard.
    #[cfg(feature = "probe")]
    pub(crate) fn with_layout_cache_held(&self, f: impl FnOnce()) {
        let _held = self.layouts.lock();
        f();
    }

    pub(crate) fn ready_layout(&self, key: ImageKey) -> Option<Arc<Diagram>> {
        let layouts = self.layouts.try_lock()?;
        layouts.get(&key)?.as_ref().ok().map(Arc::clone)
    }

    pub(crate) fn attach_expanded(
        &self,
        observer: &Arc<crate::md_preview::expanded::observe::Observer>,
    ) {
        *self.expanded.lock() = Arc::downgrade(observer);
    }

    pub(crate) fn clear_expanded(
        &self,
        observer: &Arc<crate::md_preview::expanded::observe::Observer>,
    ) {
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
        match self.layouts.lock().get(&key) {
            Some(Ok(diagram)) => Some(diagram.size()),
            _ => None,
        }
    }

    /// The diagram `key` laid out, in the colors of `dark`.
    pub fn themed(&self, key: ImageKey, dark: bool) -> Result<Arc<Themed>, String> {
        let diagram = match self.layouts.lock().get(&key) {
            Some(Ok(diagram)) => Arc::clone(diagram),
            Some(Err(reason)) => return Err(reason.clone()),
            None => return Err("the diagram is not laid out".to_owned()),
        };
        Ok(Arc::clone(
            self.themed.lock().entry((key, dark)).or_insert_with(|| {
                diagram.themed(if dark {
                    Colors::dark()
                } else {
                    Colors::light()
                })
            }),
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
        let colors = if dark {
            Colors::dark()
        } else {
            Colors::light()
        };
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
            let themed = pictures.themed(layout, dark)?;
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
                pixels_of(pictures.themed(layout, dark)?.tile(per_unit, col, row)?)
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
        let list = rows.entry(key).or_default();
        if !list.iter().any(|(s, r)| s == session && *r == row) {
            list.push((session.clone(), row));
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

    /// The rows to paint again for the keys that changed since the last
    /// call, by session. `O(changed keys)`; nothing when nothing changed.
    pub fn changed(&self) -> Vec<(SessionKey, u64)> {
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

/// The bytes of a blob, waiting on the data plane's answer.
fn fetch_bytes(fetch: &Fetch, session: &SessionKey, reference: &str) -> Result<Arc<[u8]>, String> {
    let (tx, rx) = mpsc::channel();
    fetch(
        session,
        reference,
        Box::new(move |result| {
            let _ = tx.send(result);
        }),
    );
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
    fn the_two_variants_of_a_blob_have_two_keys_and_one_blob_one_key() {
        let a = Pictures::key("abc", Variant::Thumb);
        assert_eq!(a, Pictures::key("abc", Variant::Thumb));
        assert_ne!(a, Pictures::key("abc", Variant::Full));
        assert_ne!(a, Pictures::key("abd", Variant::Thumb));
    }
}

#[cfg(test)]
#[path = "pictures/expanded_tests.rs"]
mod expanded_tests;
