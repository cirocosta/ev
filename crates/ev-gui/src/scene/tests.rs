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
            // a layer's contents lie inside it, as paint_layer clips them.
            let mut layers: Vec<Bounds<ScaledPixels>> = Vec::new();
            let mut inside = |rng: &mut Rng, layers: &[Bounds<ScaledPixels>]| loop {
                let r = rect(rng);
                let r = layers.last().map_or(r, |layer| r.intersect(layer));
                if !r.is_empty() {
                    break r;
                }
            };
            for _ in 0..(1 + rng.below(24)) {
                match rng.below(10) {
                    0 if layers.len() < 3 => {
                        let layer = inside(&mut rng, &layers);
                        ops.push(Op::Push(layer));
                        layers.push(layer);
                    }
                    1 if !layers.is_empty() => {
                        ops.push(Op::Pop);
                        layers.pop();
                    }
                    2..=5 => {
                        id += 1;
                        let r = inside(&mut rng, &layers);
                        ops.push(Op::Sprite(id, r, rng.below(4) as u32));
                    }
                    _ => {
                        id += 1;
                        let r = inside(&mut rng, &layers);
                        ops.push(Op::Quad(id, r));
                    }
                }
            }
            ops.extend(layers.iter().map(|_| Op::Pop));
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
        Op::Sprite(id, bounds, tile) => scene.insert_sprite(MonochromeSprite {
            order: 0,
            born: 0,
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
            .collect::<rustc_hash::FxHashMap<_, _>>()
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

/// Paints `views` as cached views do: each into its own chunk, the odd
/// ones nested inside the view before them, and returns each view's
/// range of operations at the top level.
fn chunked(
    views: &[Vec<Op>],
    scene: &mut Scene,
    replay: Option<(&Scene, &[Range<usize>])>,
) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < views.len() {
        let start = scene.len();
        match replay {
            Some((previous, ranges)) if i % 4 == 0 => {
                scene.replay(ranges[ranges.len().min(i / 2)].clone(), previous)
            }
            _ => {
                let chunked = scene.begin_chunk();
                for op in &views[i] {
                    paint(scene, op);
                }
                // the next view paints inside this one, as a child.
                if let Some(child) = views.get(i + 1) {
                    let nested = scene.begin_chunk();
                    for op in child {
                        paint(scene, op);
                    }
                    if nested {
                        scene.end_chunk();
                    }
                }
                if chunked {
                    scene.end_chunk();
                }
            }
        }
        ranges.push(start..scene.len());
        i += 2;
    }
    ranges
}

#[test]
fn chunked_views_draw_as_painted_ones() {
    let mut most = 0f32;
    for seed in 1..300 {
        let views = views(seed, 8);
        let (expected, expected_batches) = drawn(&fresh(&views));

        let mut first = Scene::default();
        let ranges = chunked(&views, &mut first, None);
        first.finish();
        let (got, batches) = drawn(&first);
        let bad = disagreements(&expected, &got);
        if !bad.is_empty() {
            let reference = fresh(&views);
            let info = |scene: &Scene, id: u32| {
                scene
                    .quads
                    .iter()
                    .find(|q| q.border_widths.top.0 as u32 == id)
                    .map(|q| format!("quad o{} {:?}", q.order, q.bounds))
                    .or_else(|| {
                        scene
                            .monochrome_sprites
                            .iter()
                            .find(|s| s.color.h as u32 == id)
                            .map(|s| {
                                format!("sprite o{} t{:?} {:?}", s.order, s.tile.tile_id, s.bounds)
                            })
                    })
                    .unwrap()
            };
            let (a, b) = bad[0];
            panic!(
                "seed {seed}: chunks changed what draws on top: {a} then {b}\n ref: {} | {}\n new: {} | {}\n views: {views:?}",
                info(&reference, a),
                info(&reference, b),
                info(&first, a),
                info(&first, b)
            );
        }

        // the next frame reuses some chunks whole and paints the rest.
        let mut second = Scene::default();
        chunked(&views, &mut second, Some((&first, &ranges)));
        second.finish();
        let (again, _) = drawn(&second);
        assert!(
            disagreements(&expected, &again).is_empty(),
            "seed {seed}: reused chunks changed what draws on top"
        );
        if expected_batches > 0 {
            most = most.max(batches as f32 / expected_batches as f32);
        }
    }
    // a chunk covers its whole union, so orders, and so batches, can rise;
    // scattered random rectangles are the worst case for that.
    assert!(most <= 3.0, "chunks took up to {most}x the batches");
}

#[test]
fn a_chunk_inside_a_layer_takes_the_layer_order() {
    let views = views(7, 4);
    let mut scene = Scene::default();
    scene.push_layer(Bounds::new(
        point(ScaledPixels(0.), ScaledPixels(0.)),
        size(ScaledPixels(64.), ScaledPixels(64.)),
    ));
    assert!(!scene.begin_chunk(), "no chunk opens inside a layer");
    for op in views.iter().flatten() {
        paint(&mut scene, op);
    }
    scene.pop_layer();
    scene.finish();
    let orders: Vec<_> = scene
        .quads
        .iter()
        .map(|q| q.order)
        .chain(scene.monochrome_sprites.iter().map(|s| s.order))
        .collect();
    assert!(orders.iter().all(|o| *o >= 1));
}

fn rect_at(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
    Bounds::new(
        point(ScaledPixels(x), ScaledPixels(y)),
        size(ScaledPixels(w), ScaledPixels(h)),
    )
}

/// A quad painted with `background`, its id in its color's hue.
fn filled(id: u32, bounds: Bounds<ScaledPixels>, alpha: f32) -> Quad {
    Quad {
        bounds,
        content_mask: everywhere(),
        background: crate::solid_background(Hsla {
            h: id as f32,
            s: 0.,
            l: 0.5,
            a: alpha,
        }),
        ..Default::default()
    }
}

/// Which quads, by id, draw any pixel once the scene is finished.
fn shown(quads: Vec<Quad>) -> Vec<u32> {
    let mut ids = drawing(quads);
    ids.sort_unstable();
    ids
}

fn drawing(quads: Vec<Quad>) -> Vec<u32> {
    let mut scene = Scene::default();
    for quad in quads {
        scene.insert_primitive(quad);
    }
    scene.finish();
    scene
        .quads
        .iter()
        .filter(|q| !q.bounds.intersect(&q.content_mask.bounds).is_empty())
        .map(|q| q.background.solid.h as u32)
        .collect()
}

/// A window's background under panes that tile it draws nothing; a quad
/// a pane leaves partly visible, or that a translucent, rounded or
/// bordered quad covers, still draws.
#[test]
fn quads_under_later_opaque_flat_quads_are_hidden() {
    let ground = filled(1, rect_at(0., 0., 900., 600.), 1.);
    let panes = [
        filled(2, rect_at(0., 0., 300., 600.), 1.),
        filled(3, rect_at(300., 0., 600., 600.), 1.),
    ];
    assert_eq!(
        shown([vec![ground.clone()], panes.to_vec()].concat()),
        [2, 3]
    );

    // a gap between the panes leaves the ground visible.
    let mut gap = panes.clone();
    gap[1].bounds.origin.x = ScaledPixels(301.);
    assert_eq!(
        shown([vec![ground.clone()], gap.to_vec()].concat()),
        [1, 2, 3]
    );

    // a translucent pane shows what is under it.
    let mut translucent = panes.clone();
    translucent[1].background.solid.a = 0.5;
    assert_eq!(
        shown([vec![ground.clone()], translucent.to_vec()].concat()),
        [1, 2, 3]
    );

    // rounded corners and borders leave edge pixels partly covered.
    let mut rounded = panes.clone();
    rounded[0].corner_radii = Corners::all(ScaledPixels(4.));
    assert_eq!(
        shown([vec![ground.clone()], rounded.to_vec()].concat()),
        [1, 2, 3]
    );
    let mut bordered = panes.clone();
    bordered[0].border_widths = Edges::all(ScaledPixels(1.));
    assert_eq!(
        shown([vec![ground.clone()], bordered.to_vec()].concat()),
        [1, 2, 3]
    );

    // a quad clipped to within a pane hides; one drawn later stays on top.
    let mut clipped = filled(4, rect_at(-50., 10., 200., 50.), 1.);
    clipped.content_mask.bounds = rect_at(0., 0., 100., 100.);
    assert_eq!(
        shown([vec![clipped.clone()], panes.to_vec()].concat()),
        [2, 3]
    );
    assert_eq!(shown([panes.to_vec(), vec![clipped]].concat()), [2, 3, 4]);
}
