//! ev-draw integration tests, one module per topic in one binary: each
//! test binary links the whole crate, so one per file costs link time and
//! disk. The tests that install a global allocator (`layers`, `no_alloc`,
//! `shape_cache`) stay targets of their own.

#[cfg(target_os = "macos")]
mod support;

mod arena_frames;
mod atlas;
mod atlas_batches;
mod atlas_epoch;
mod chunk_marks;
mod chunk_shift;
mod clusters;
mod coretext;
mod coretext_fonts;
mod decorations;
mod draw;
mod images;
mod metal;
mod metal_atlas_batches;
mod metal_epoch;
mod metal_frames;
mod metal_images;
mod metal_layers;
mod metal_offscreen;
mod metal_present;
mod metal_skips;
mod raster_images;
mod text;
mod text_contrast;
