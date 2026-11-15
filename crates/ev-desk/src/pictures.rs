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
//! two sessions is one texture. The thumbnail and the full picture of the
//! preview are two variants of that key.
//!
//! **Rows that must paint again.** A row that placed a picture whose size
//! it had to guess, or whose load failed, is prepared again when the store
//! reports the key: the painter records the row's id under the key
//! ([`Pictures::note`]), `App::wake` drains the store's changed keys
//! ([`Pictures::changed`]) and the tab bumps the revision of each row. A
//! row whose size was known paints nothing new when its image arrives: its
//! chunk holds the draw, which shows the picture as soon as the renderer
//! finds it ready.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use ev_draw::image::{ImageKey, ImageStore, LoadCtx, Loaded, Pixels};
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

/// The pictures of every feed of the window.
pub struct Pictures {
    store: ImageStore,
    fetch: Mutex<Fetch>,
    /// The rows that placed a key and must paint again when it changes.
    rows: Mutex<FxHashMap<ImageKey, Vec<(SessionKey, u64)>>>,
    dark: AtomicBool,
    /// The diagrams laid out so far, by the key of their source.
    layouts: Arc<Mutex<Layouts>>,
    /// A laid-out diagram in the colors of one theme (`true`: dark).
    themed: Mutex<FxHashMap<(ImageKey, bool), Arc<Themed>>>,
    /// Draws diagram tiles on the GPU; `None` on a machine whose GPU
    /// cannot. Made by the first tile, on a worker: it compiles shaders.
    #[cfg(target_os = "macos")]
    canvas: std::sync::OnceLock<Option<ev_canvas::Renderer>>,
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
        Self {
            store,
            fetch: Mutex::new(fetch),
            rows: Mutex::new(FxHashMap::default()),
            dark: AtomicBool::new(true),
            layouts: Arc::default(),
            themed: Mutex::new(FxHashMap::default()),
            #[cfg(target_os = "macos")]
            canvas: std::sync::OnceLock::new(),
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
            let raster = decode::decode(&bytes, &decode::Limits::default(), target, |w, h| {
                ctx.set_size(w, h);
            })?;
            pixels_of(raster)
        });
        key
    }

    /// Starts laying out the Mermaid `source` unless it is known, and
    /// says where it stands. The key names the layout; a row whose layout
    /// is pending notes it with [`Pictures::note`].
    pub fn layout(&self, source: &str) -> (ImageKey, Layout) {
        use ev_draw::image::ImageState;
        let key = ImageKey::of(source.as_bytes()).derive(&[3]);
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

    /// The size of the Mermaid `source` in diagram units, when it is laid
    /// out already: for an estimate, which starts nothing.
    pub fn laid_out_size(&self, source: &str) -> Option<(f32, f32)> {
        let key = ImageKey::of(source.as_bytes()).derive(&[3]);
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
        self.store
            .register_loaded(key, Some((at.2, at.3)), move |ctx| {
                let pictures = pictures.upgrade().ok_or("the diagrams are gone")?;
                let themed = pictures.themed(layout, dark)?;
                #[cfg(target_os = "macos")]
                if let Some(tile) = pictures.drawn_tile(ctx, &themed, per_unit, at) {
                    return Ok(tile);
                }
                pixels_of(themed.tile(per_unit, col, row)?).map(Loaded::from)
            });
    }

    /// The tile at `at` (x, y, width, height in the diagram's pixels)
    /// drawn on the GPU, as a texture the store takes as it is: about a
    /// tenth of the CPU time of rasterizing it, and no pixels to upload
    /// or keep (`make canvas-perf`). `None` when the store draws without
    /// a GPU, the GPU cannot do it, or anything fails: the CPU rasterizes
    /// the tile then.
    #[cfg(target_os = "macos")]
    fn drawn_tile(
        &self,
        ctx: &LoadCtx<'_>,
        themed: &Themed,
        per_unit: f32,
        (x, y, width, height): (u32, u32, u32, u32),
    ) -> Option<Loaded> {
        if !ctx.has_textures() {
            return None;
        }
        let canvas = self
            .canvas
            .get_or_init(|| ev_canvas::Renderer::system().ok())
            .as_ref()?;
        let tree = themed.tree().ok()?;
        let mut scene = ev_canvas::Scene::new(width, height, ev_canvas::Color::TRANSPARENT);
        #[allow(clippy::cast_precision_loss)] // tile origins are far below 2^24
        let ts =
            ev_canvas::Transform::from_row(per_unit, 0.0, 0.0, per_unit, -(x as f32), -(y as f32));
        ev_canvas::svg::draw(&mut scene, tree, ts).ok()?;
        // the wait is this worker's: the texture is complete when the
        // store, and so a frame, first sees it
        let (texture, _) = canvas.render(&scene).ok()?.finish().ok()?;
        ctx.adopt(Box::new(ev_draw::metal::Drawn(texture))).ok()
    }

    /// Declares the raster of the SVG `source` at `size` pixels, loaded
    /// now. The key holds the size, so a scale or a column that changes
    /// it makes a new picture and the old one stays until the new is
    /// ready.
    pub fn request_svg(&self, source: &str, size: (u32, u32)) -> ImageKey {
        let key =
            ImageKey::of(source.as_bytes()).derive(&[4, u64::from(size.0), u64::from(size.1)]);
        let text = source.to_owned();
        self.store.register(key, Some(size), move |_| {
            let picture = svg::prepare(&text)?;
            pixels_of(picture.render(size.0, size.1)?)
        });
        key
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

    /// The rows to paint again for the keys that changed since the last
    /// call, by session. `O(changed keys)`; nothing when nothing changed.
    pub fn changed(&self) -> Vec<(SessionKey, u64)> {
        let mut keys = Vec::new();
        if self.store.drain_changed(&mut keys) == 0 {
            return Vec::new();
        }
        let mut rows = self.rows.lock();
        let mut out: Vec<(SessionKey, u64)> = keys
            .iter()
            .flat_map(|key| rows.remove(key).unwrap_or_default())
            .collect();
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

    /// A diagram's first tile, loaded through `pictures`.
    fn first_tile(pictures: &Arc<Pictures>) -> ev_draw::image::ImageState {
        let wait = Duration::from_secs(10);
        let source = "flowchart TD\n  a[Write] --> b[Render]";
        let (layout, _) = pictures.layout(source);
        assert!(pictures.store().wait_idle(wait));
        let Layout::Ready(diagram) = pictures.layout(source).1 else {
            panic!("not laid out");
        };
        let at = diagram.grid(2.0).tile(0, 0).unwrap();
        let key = Pictures::tile_key(layout, true, 2.0, (0, 0));
        pictures.register_tile(layout, key, true, 2.0, at);
        pictures.store().demand(key);
        assert!(pictures.store().wait_idle(wait));
        pictures.store().peek(key)
    }

    #[test]
    fn a_tile_is_rasterized_where_the_store_has_no_gpu() {
        let pictures = Arc::new(Pictures::none());
        let ev_draw::image::ImageState::Ready(tile) = first_tile(&pictures) else {
            panic!("the tile is not ready");
        };
        assert!(tile.pixels().is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_tile_is_drawn_on_the_gpu_where_the_store_has_one() {
        use ev_draw::arena::Arena;
        use ev_draw::atlas::Atlas;
        use ev_draw::metal::{MetalBlocks, MetalRenderer};

        let Some(device) = MetalRenderer::system_device() else {
            return;
        };
        let blocks = Arc::new(MetalBlocks::new(device.clone()));
        let arena = Arena::new(blocks.clone(), 1 << 16);
        let mut renderer = MetalRenderer::new(device, arena, blocks, Atlas::default()).unwrap();
        let pictures = Arc::new(Pictures::none());
        renderer.set_images(pictures.store());
        let ev_draw::image::ImageState::Ready(tile) = first_tile(&pictures) else {
            panic!("the tile is not ready");
        };
        // a texture and nothing else: no pixels crossed the CPU, and the
        // store keeps none (the layout's stand-in pixel is the 4 bytes)
        assert!(tile.pixels().is_none());
        assert_eq!(pictures.store().stats().decoded_bytes, 4);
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
    fn the_two_variants_of_a_blob_have_two_keys_and_one_blob_one_key() {
        let a = Pictures::key("abc", Variant::Thumb);
        assert_eq!(a, Pictures::key("abc", Variant::Thumb));
        assert_ne!(a, Pictures::key("abc", Variant::Full));
        assert_ne!(a, Pictures::key("abd", Variant::Thumb));
    }
}
