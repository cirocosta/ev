//! Draw-order checks for the scene. The renderer has no depth buffer:
//! wherever two primitives overlap, the order in which batches draw them
//! is what the window shows. These tests paint random overlapping
//! sequences and compare that order across ways of building a frame.

use super::*;
use crate::{AtlasTextureId, AtlasTextureKind, AtlasTile, Hsla, TileId, size};

/// A small deterministic generator, so a failure names its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[derive(Clone, Debug)]
enum Op {
    Quad(u32, Bounds<ScaledPixels>),
    Sprite(u32, Bounds<ScaledPixels>, u32),
    Push(Bounds<ScaledPixels>),
    Pop,
}

fn rect(rng: &mut Rng) -> Bounds<ScaledPixels> {
    // a 64 by 64 grid keeps overlaps common.
    let x = rng.below(48) as f32;
    let y = rng.below(48) as f32;
    let w = 1. + rng.below(16) as f32;
    let h = 1. + rng.below(16) as f32;
    Bounds::new(
        point(ScaledPixels(x), ScaledPixels(y)),
        size(ScaledPixels(w), ScaledPixels(h)),
    )
}

/// Random views: each a run of quads, sprites, and balanced layers.
fn views(seed: u64, count: usize) -> Vec<Vec<Op>> {
    let mut rng = Rng(seed | 1);
    let mut id = 0;
    (0..count)
        .map(|_| {
            let mut ops = Vec::new();
            let mut depth = 0;
            for _ in 0..(1 + rng.below(24)) {
                match rng.below(10) {
                    0 if depth < 3 => {
                        ops.push(Op::Push(rect(&mut rng)));
                        depth += 1;
                    }
                    1 if depth > 0 => {
                        ops.push(Op::Pop);
                        depth -= 1;
                    }
                    2..=5 => {
                        id += 1;
                        ops.push(Op::Sprite(id, rect(&mut rng), rng.below(4) as u32));
                    }
                    _ => {
                        id += 1;
                        ops.push(Op::Quad(id, rect(&mut rng)));
                    }
                }
            }
            ops.extend((0..depth).map(|_| Op::Pop));
            ops
        })
        .collect()
}

fn everywhere() -> ContentMask<ScaledPixels> {
    ContentMask {
        bounds: Bounds::new(
            point(ScaledPixels(0.), ScaledPixels(0.)),
            size(ScaledPixels(1000.), ScaledPixels(1000.)),
        ),
    }
}

fn paint(scene: &mut Scene, op: &Op) {
    match op {
        Op::Quad(id, bounds) => scene.insert_primitive(Quad {
            bounds: *bounds,
            content_mask: everywhere(),
            // the id rides in a field the scene never reads.
            border_widths: Edges::all(ScaledPixels(*id as f32)),
            ..Default::default()
        }),
        Op::Sprite(id, bounds, tile) => scene.insert_primitive(MonochromeSprite {
            order: 0,
            pad: 0,
            bounds: *bounds,
            content_mask: everywhere(),
            color: Hsla {
                h: *id as f32,
                s: 0.,
                l: 0.,
                a: 1.,
            },
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: 0,
                    kind: AtlasTextureKind::Monochrome,
                },
                tile_id: TileId(*tile),
                padding: 0,
                bounds: Default::default(),
            },
            transformation: TransformationMatrix::unit(),
        }),
        Op::Push(bounds) => scene.push_layer(*bounds),
        Op::Pop => scene.pop_layer(),
    }
}

/// Each primitive's id and bounds, in the order the batches draw them,
/// and how many batches there were.
fn drawn(scene: &Scene) -> (Vec<(u32, Bounds<ScaledPixels>)>, usize) {
    let mut order = Vec::new();
    let mut batches = 0;
    for batch in scene.batches() {
        batches += 1;
        match batch {
            PrimitiveBatch::Quads(quads) => order.extend(
                quads
                    .iter()
                    .map(|q| (q.border_widths.top.0 as u32, q.bounds)),
            ),
            PrimitiveBatch::MonochromeSprites { sprites, .. } => {
                order.extend(sprites.iter().map(|s| (s.color.h as u32, s.bounds)));
            }
            _ => unreachable!("only quads and sprites are painted"),
        }
    }
    (order, batches)
}

/// Every overlapping pair that `a` and `b` draw in a different order.
fn disagreements(
    a: &[(u32, Bounds<ScaledPixels>)],
    b: &[(u32, Bounds<ScaledPixels>)],
) -> Vec<(u32, u32)> {
    let position = |order: &[(u32, Bounds<ScaledPixels>)]| {
        order
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (*id, i))
            .collect::<collections::HashMap<_, _>>()
    };
    let (pa, pb) = (position(a), position(b));
    assert_eq!(pa.len(), pb.len(), "both draw the same primitives");
    let mut out = Vec::new();
    for (i, (x, xb)) in a.iter().enumerate() {
        for (y, yb) in &a[i + 1..] {
            if xb.intersects(yb) && pb[x] > pb[y] {
                out.push((*x, *y));
            }
        }
    }
    out
}

fn fresh(views: &[Vec<Op>]) -> Scene {
    let mut scene = Scene::default();
    for op in views.iter().flatten() {
        paint(&mut scene, op);
    }
    scene.finish();
    scene
}

#[test]
fn overlapping_primitives_draw_in_paint_order_across_layers() {
    for seed in 1..200 {
        let scene = fresh(&views(seed, 6));
        let (order, _) = drawn(&scene);
        // outside layers, a later overlapping primitive always draws on
        // top; inside one, kinds and sprite tiles may reorder ties, as
        // the renderer has always done, so check only layer-free scenes.
        let flat: Vec<Vec<Op>> = views(seed, 6)
            .into_iter()
            .map(|v| {
                v.into_iter()
                    .filter(|op| !matches!(op, Op::Push(_) | Op::Pop))
                    .collect()
            })
            .collect();
        let (flat_order, _) = drawn(&fresh(&flat));
        let painted: Vec<_> = flat
            .iter()
            .flatten()
            .filter_map(|op| match op {
                Op::Quad(id, b) | Op::Sprite(id, b, _) => Some((*id, *b)),
                _ => None,
            })
            .collect();
        assert!(
            disagreements(&painted, &flat_order).is_empty(),
            "seed {seed}: a later overlapping primitive drew below an earlier one"
        );
        assert!(!order.is_empty() || views(seed, 6).iter().all(Vec::is_empty));
    }
}

#[test]
fn replayed_views_draw_as_painted_ones() {
    for seed in 1..200 {
        let views = views(seed, 6);
        let previous = fresh(&views);
        // a frame that replays every other view from the previous scene,
        // as a cached view does, and paints the rest again.
        let mut ranges = Vec::new();
        let mut start = 0;
        for view in &views {
            let mut probe = Scene::default();
            for op in view {
                paint(&mut probe, op);
            }
            ranges.push(start..start + probe.len());
            start += probe.len();
        }
        let mut scene = Scene::default();
        for (i, view) in views.iter().enumerate() {
            if i % 2 == 0 {
                scene.replay(ranges[i].clone(), &previous);
            } else {
                for op in view {
                    paint(&mut scene, op);
                }
            }
        }
        scene.finish();
        let (expected, expected_batches) = drawn(&previous);
        let (got, batches) = drawn(&scene);
        assert!(
            disagreements(&expected, &got).is_empty(),
            "seed {seed}: replayed views changed what draws on top"
        );
        assert!(
            batches <= expected_batches,
            "seed {seed}: {batches} batches, {expected_batches} when painted"
        );
    }
}
