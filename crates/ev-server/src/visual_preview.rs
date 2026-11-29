//! On-demand previews of recorded message fences and raw Mermaid source.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use ev_raster::{Raster, diagram, svg};
use tokio::sync::Semaphore;

use crate::error::ServerError;
use crate::routes::{Call, Pending, bytes_response};

const ADMITTED: usize = 8;
const CACHE_ENTRIES: usize = 32;
const CACHE_BYTES: usize = 16 << 20;

/// The memory cache lives only for this server build, so renderer upgrades
/// cannot reuse entries from a different renderer version.
pub(crate) struct Previews {
    admitted: Arc<Semaphore>,
    worker: Arc<Semaphore>,
    cache: Mutex<VecDeque<Entry>>,
    #[cfg(test)]
    renders: std::sync::atomic::AtomicUsize,
}

impl Default for Previews {
    fn default() -> Self {
        Self {
            admitted: Arc::new(Semaphore::new(ADMITTED)),
            worker: Arc::new(Semaphore::new(1)),
            cache: Mutex::default(),
            #[cfg(test)]
            renders: std::sync::atomic::AtomicUsize::default(),
        }
    }
}

#[derive(PartialEq, Eq)]
struct Key {
    language: String,
    source: String,
    side: u32,
    dark: bool,
}

type Png = Result<Vec<u8>, String>;

struct Entry {
    key: Key,
    png: Png,
}

impl Entry {
    fn cost(&self) -> usize {
        self.key.source.len() + self.png.as_ref().map_or_else(String::len, Vec::len)
    }
}

impl Previews {
    #[cfg(test)]
    pub(crate) async fn hold_worker(&self) -> tokio::sync::SemaphorePermit<'_> {
        self.worker.acquire().await.unwrap()
    }

    #[cfg(test)]
    pub(crate) fn render_count(&self) -> usize {
        self.renders.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn png(&self, key: Key) -> Png {
        // only the preview worker touches the cache; the second request for
        // the same content finds the completed result, even if it queued first.
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = cache.iter().position(|entry| entry.key == key) {
            let entry = cache.remove(at).expect("cached entry");
            let png = entry.png.clone();
            cache.push_back(entry);
            return png;
        }
        #[cfg(test)]
        self.renders
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let png = render(&key);
        let entry = Entry {
            key,
            png: png.clone(),
        };
        let mut used = cache.iter().map(Entry::cost).sum::<usize>() + entry.cost();
        while let Some(oldest) = (used > CACHE_BYTES || cache.len() >= CACHE_ENTRIES)
            .then(|| cache.pop_front())
            .flatten()
        {
            used -= oldest.cost();
        }
        if used <= CACHE_BYTES {
            cache.push_back(entry);
        }
        png
    }
}

pub(crate) fn get(call: Call) -> Pending {
    Box::pin(async move {
        let seq = call
            .query("seq")
            .parse::<u64>()
            .ok()
            .filter(|&n| n != 0)
            .ok_or_else(|| ServerError::invalid("seq must be a positive record sequence"))?;
        let selector = match (call.query("block"), call.query("offset")) {
            ("", offset) => offset.parse::<usize>().ok().map(Selector::Offset),
            (block, "") => block
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .map(Selector::Index),
            _ => None,
        }
        .ok_or_else(|| ServerError::invalid("provide either a positive block or a UTF-8 offset"))?;
        let (side, dark) = presets(&call)?;
        let previews = Arc::clone(&call.app.previews);
        let data = preview(previews, move || {
            // CLIENT admission already ran. Resolve the session and its
            // recorded source before even consulting the content cache.
            let record = call
                .app
                .sessions
                .loaded_event(call.param(0), seq)
                .map_err(|error| {
                    if error.code == ev_session::ErrorCode::Unavailable {
                        ServerError::new(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "visual_preview_dormant",
                            error.message,
                        )
                    } else {
                        error.into()
                    }
                })?
                .filter(|record| record["type"] == "message");
            let markdown = record
                .as_ref()
                .and_then(|record| record["message"]["text"].as_str())
                .ok_or_else(|| ServerError::not_found("no recorded message at this sequence"))?;
            let mut fences = ev_validate::closed_fences(markdown)
                .map_err(ServerError::invalid)?
                .into_iter();
            let fence = match selector {
                Selector::Index(index) => fences.nth(index),
                Selector::Offset(offset) => fences.find(|fence| fence.offset == offset),
            }
            .ok_or_else(|| ServerError::not_found("no closed visual fence at this location"))?;
            Ok(Key {
                language: fence.language,
                source: fence.source,
                side,
                dark,
            })
        })
        .await?;
        Ok(bytes_response(data, "image/png", "no-store"))
    })
}

pub(crate) fn post_mermaid(call: Call) -> Pending {
    Box::pin(async move {
        let (side, dark) = presets(&call)?;
        let source = std::str::from_utf8(&call.body)
            .map_err(|_| ServerError::invalid("Mermaid source must be UTF-8"))?
            .to_owned();
        let data = preview(call.app.previews.clone(), move || {
            Ok(Key {
                language: "mermaid".into(),
                source,
                side,
                dark,
            })
        })
        .await?;
        Ok(bytes_response(data, "image/png", "no-store"))
    })
}

fn presets(call: &Call) -> Result<(u32, bool), ServerError> {
    let side = match call.query("size") {
        "" | "feed" => diagram::TILE,
        "detail" => 2 * diagram::TILE,
        _ => return Err(ServerError::invalid("size must be feed or detail")),
    };
    let dark = match call.query("theme") {
        "" | "dark" => true,
        "light" => false,
        _ => return Err(ServerError::invalid("theme must be light or dark")),
    };
    Ok((side, dark))
}

async fn preview(
    previews: Arc<Previews>,
    key: impl FnOnce() -> Result<Key, ServerError> + Send + 'static,
) -> Result<Vec<u8>, ServerError> {
    let admitted = Arc::clone(&previews.admitted)
        .try_acquire_owned()
        .map_err(|_| {
            ServerError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "visual_preview_busy",
                "visual preview queue is full",
            )
        })?;
    // cancelled waiters leave the queue without spawning work.
    let worker = Arc::clone(&previews.worker)
        .acquire_owned()
        .await
        .map_err(|_| ServerError::internal("visual preview worker is closed"))?;
    tokio::task::spawn_blocking(move || {
        let _worker = worker;
        let _admitted = admitted;
        previews.png(key()?).map_err(|error| {
            ServerError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_visual", error)
        })
    })
    .await?
}

enum Selector {
    Index(usize),
    Offset(usize),
}

fn render(key: &Key) -> Png {
    let mut raster = if key.language == "mermaid" {
        mermaid(&key.source, key.side, key.dark)?
    } else {
        let svg = svg::prepare(&key.source)?;
        let (w, h) = svg.limit();
        let longest = w.max(h).max(key.side);
        svg.render(
            (w * key.side / longest).max(1),
            (h * key.side / longest).max(1),
        )?
    };
    if raster.premultiplied {
        for pixel in raster.rgba.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            for channel in &mut pixel[..3] {
                let straight = (u32::from(*channel) * 255 + alpha / 2).checked_div(alpha);
                *channel = straight.map_or(0, |value| u8::try_from(value).unwrap_or(255));
            }
        }
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, raster.width, raster.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder
        .write_header()
        .and_then(|mut out| out.write_image_data(&raster.rgba))
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

fn mermaid(source: &str, side: u32, dark: bool) -> Result<Raster, String> {
    let diagram = Arc::new(diagram::layout(source)?);
    let (w, h) = diagram.size();
    #[allow(clippy::cast_precision_loss)] // the preset is at most 1024
    let mut scale = side as f32 / w.max(h);
    let mut grid = diagram.grid(scale);
    // floating point roundoff must not produce an extra column or row.
    while grid.width > side || grid.height > side {
        scale = scale.next_down();
        grid = diagram.grid(scale);
    }
    let themed = diagram.themed(if dark {
        diagram::Colors::dark()
    } else {
        diagram::Colors::light()
    });
    if grid.cols == 1 && grid.rows == 1 {
        return themed.tile(scale, 0, 0);
    }
    let mut rgba = vec![0; (grid.width * grid.height * 4) as usize];
    let mut premultiplied = false;
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let tile = themed.tile(scale, col, row)?;
            premultiplied = tile.premultiplied;
            let stride = (tile.width * 4) as usize;
            for (y, pixels) in tile.rgba.chunks_exact(stride).enumerate() {
                let start = ((row as usize * diagram::TILE as usize + y) * grid.width as usize
                    + (col * diagram::TILE) as usize)
                    * 4;
                rgba[start..start + stride].copy_from_slice(pixels);
            }
        }
    }
    Ok(Raster {
        width: grid.width,
        height: grid.height,
        rgba,
        premultiplied,
    })
}
