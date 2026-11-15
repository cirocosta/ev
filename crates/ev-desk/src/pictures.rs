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

use ev_draw::image::{ImageKey, ImageStore, Pixels};
use ev_live::{RequestError, SessionKey};
use ev_raster::{Raster, decode};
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
}

impl Pictures {
    /// Pictures that draw from `store` and fetch blobs with `fetch`.
    pub fn new(store: ImageStore, fetch: Fetch) -> Self {
        Self {
            store,
            fetch: Mutex::new(fetch),
            rows: Mutex::new(FxHashMap::default()),
            dark: AtomicBool::new(true),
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

    #[test]
    fn the_two_variants_of_a_blob_have_two_keys_and_one_blob_one_key() {
        let a = Pictures::key("abc", Variant::Thumb);
        assert_eq!(a, Pictures::key("abc", Variant::Thumb));
        assert_ne!(a, Pictures::key("abc", Variant::Full));
        assert_ne!(a, Pictures::key("abd", Variant::Thumb));
    }
}
