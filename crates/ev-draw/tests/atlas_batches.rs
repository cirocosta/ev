//! Upload batches: what `Atlas::take_batches` hands a renderer for a frame.
//! A 40 by 40 mask stages a 2 KiB row run of 43 rows (88 KB), which is over
//! the seal size, so each glyph below is a batch of its own.

use ev_draw::atlas::{Atlas, AtlasUpdates, BatchLimits, Bitmap, GlyphKey, GlyphSlot, UploadBatch};
use ev_draw::text::FontId;

fn key(glyph: u32) -> GlyphKey {
    GlyphKey {
        font: FontId(1),
        glyph,
        size_q: 40,
        subpixel: 0,
    }
}

fn filled(w: u16, h: u16, value: u8) -> impl FnMut(&mut Bitmap) {
    move |b| {
        b.width = w;
        b.height = h;
        b.data.resize(usize::from(w) * usize::from(h), value);
    }
}

/// `n` glyphs of 40 by 40, each its own sealed batch; returns their slots.
fn backlog(atlas: &Atlas, n: u32) -> Vec<GlyphSlot> {
    (0..n)
        .map(|i| {
            atlas.glyph(
                key(i),
                &mut filled(40, 40, 1 + u8::try_from(i).unwrap_or(0)),
            )
        })
        .collect()
}

fn take(atlas: &Atlas, needed: u32, quota: usize) -> Vec<UploadBatch> {
    let mut out = Vec::new();
    atlas.take_batches(BatchLimits { needed, quota }, &mut out);
    out
}

fn slots(batches: &[UploadBatch]) -> Vec<u32> {
    batches
        .iter()
        .flat_map(|b| b.entries.iter().map(|(slot, _)| slot.0))
        .collect()
}

#[test]
fn a_frame_gets_every_batch_up_to_its_slot_whatever_the_quota() {
    let atlas = Atlas::new(4096);
    let made = backlog(&atlas, 6);
    // the frame draws slot 2: batches 0..=2 come, though the quota is zero
    let got = take(&atlas, made[2].0 + 1, 0);
    assert_eq!(slots(&got), vec![0, 1, 2]);
    // nothing else is asked for and the quota is zero: nothing more
    assert!(take(&atlas, 0, 0).is_empty());
    // a quota of one byte takes one batch: the quota is checked before
    // each, so a batch that starts under it is whole
    assert_eq!(slots(&take(&atlas, 0, 1)), vec![3]);
    // 100 KB covers one more 88 KB batch and starts under it for the next
    assert_eq!(slots(&take(&atlas, 0, 100_000)), vec![4, 5]);
    assert!(take(&atlas, 0, usize::MAX).is_empty());
}

#[test]
fn a_frame_that_draws_no_glyphs_is_bounded_by_the_quota_not_the_backlog() {
    let atlas = Atlas::new(4096);
    backlog(&atlas, 40);
    let quota = 256 * 1024;
    let mut frames = 0;
    let mut left = 40;
    while left > 0 {
        let got = take(&atlas, 0, quota);
        let bytes: usize = got.iter().map(|b| b.bytes.len()).sum();
        assert!(!got.is_empty(), "the backlog drains");
        // under the quota, plus the one batch that crossed it
        assert!(bytes < quota + 100_000, "{bytes} bytes in frame {frames}");
        left -= got.len();
        frames += 1;
    }
    assert!(
        frames > 10,
        "a backlog of 3.5 MB takes many frames: {frames}"
    );
}

#[test]
fn the_open_batch_joins_when_a_frame_needs_its_slot() {
    let atlas = Atlas::new(4096);
    // 5x5 stages one 2 KiB row run of 8 rows: well under the seal size
    let small = atlas.glyph(key(1), &mut filled(5, 5, 9));
    // no slot named and no quota: it stays where the workers fill it
    assert!(take(&atlas, 0, 0).is_empty());
    let got = take(&atlas, small.0 + 1, 0);
    assert_eq!(slots(&got), vec![small.0]);
    assert_eq!(got[0].new_pages.len(), 1);
    assert_eq!(got[0].rects.len(), 1);
    assert_eq!((got[0].rects[0].w, got[0].rects[0].h), (5, 5));
}

#[test]
fn the_open_batch_is_background_work_too() {
    let atlas = Atlas::new(4096);
    let small = atlas.glyph(key(1), &mut filled(5, 5, 9));
    // with quota to spare, a frame takes it so that upcoming rows land
    assert_eq!(slots(&take(&atlas, 0, 1024)), vec![small.0]);
}

#[test]
fn batches_apply_in_order_and_cover_each_slot_once() {
    let atlas = Atlas::new(4096);
    let made = backlog(&atlas, 8);
    let mut all = Vec::new();
    for _ in 0..8 {
        all.extend(take(&atlas, 0, 1));
    }
    assert_eq!(slots(&all), made.iter().map(|s| s.0).collect::<Vec<_>>());
    // pages are created once, in the first batch that needs them
    let pages: usize = all.iter().map(|b| b.new_pages.len()).sum();
    assert_eq!(u32::try_from(pages).ok(), Some(atlas.stats().pages));
}

#[test]
fn a_new_epoch_drops_the_batches_not_yet_taken() {
    // a full 256px mask stages 64 KiB and seals the batch. The next mask
    // cannot fit on the page, so it starts an epoch with that batch queued.
    let atlas = Atlas::with_page_limit(256, 1);
    atlas.glyph(key(1), &mut filled(256, 256, 1));
    let last = atlas.glyph(key(2), &mut filled(256, 256, 2));
    assert_eq!(atlas.epoch(), 1);
    let got = take(&atlas, 0, usize::MAX);
    // the old epoch's pixels never reach a renderer; the new one resets it
    assert_eq!(got.len(), 1);
    assert!(got[0].reset);
    assert_eq!((got[0].epoch, got[0].slot_base), (1, last.0));
    assert_eq!(slots(&got), vec![last.0]);
}

#[test]
fn take_updates_still_hands_over_everything_copied_tightly() {
    let atlas = Atlas::new(4096);
    backlog(&atlas, 3);
    atlas.glyph(key(9), &mut filled(5, 5, 9));
    let mut up = AtlasUpdates::default();
    atlas.take_updates(&mut up);
    assert_eq!(up.entries.len(), 4);
    assert_eq!(up.rects.len(), 4);
    assert_eq!(up.bytes.len(), 3 * 1600 + 25);
    assert!(up.rects.iter().all(|r| r.stride == r.w));
}
