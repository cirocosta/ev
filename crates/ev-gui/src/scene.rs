use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AtlasTextureId, AtlasTile, Background, Bounds, ContentMask, Corners, Edges, Hsla, Pixels,
    Point, Radians, ScaledPixels, Size, bounds_tree::BoundsTree, point,
};
use smallvec::{SmallVec, smallvec};
use std::{
    fmt::Debug,
    iter::Peekable,
    ops::{Add, Range, Sub},
    rc::Rc,
    slice,
};

#[allow(non_camel_case_types, unused)]
pub(crate) type PathVertex_ScaledPixels = PathVertex<ScaledPixels>;

pub(crate) type DrawOrder = u32;

/// Primitives by kind, each with its draw order.
#[derive(Default)]
pub(crate) struct Primitives {
    shadows: Vec<Shadow>,
    quads: Vec<Quad>,
    paths: Vec<Path<ScaledPixels>>,
    underlines: Vec<Underline>,
    monochrome_sprites: Vec<MonochromeSprite>,
    polychrome_sprites: Vec<PolychromeSprite>,
    surfaces: Vec<PaintSurface>,
}

impl Primitives {
    fn clear(&mut self) {
        self.shadows.clear();
        self.quads.clear();
        self.paths.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
    }

    fn push(&mut self, primitive: &Primitive, order: DrawOrder) {
        match primitive {
            Primitive::Shadow(shadow) => self.shadows.push(Shadow {
                order,
                ..shadow.clone()
            }),
            Primitive::Quad(quad) => self.quads.push(Quad {
                order,
                ..quad.clone()
            }),
            Primitive::Path(path) => self.paths.push(Path {
                order,
                ..path.clone()
            }),
            Primitive::Underline(underline) => self.underlines.push(Underline {
                order,
                ..underline.clone()
            }),
            Primitive::MonochromeSprite(sprite) => self.monochrome_sprites.push(MonochromeSprite {
                order,
                ..sprite.clone()
            }),
            Primitive::PolychromeSprite(sprite) => self.polychrome_sprites.push(PolychromeSprite {
                order,
                ..sprite.clone()
            }),
            Primitive::Surface(surface) => self.surfaces.push(PaintSurface {
                order,
                ..surface.clone()
            }),
        }
    }

    /// Sorts each kind by order, as the batches need. Runs that are
    /// already in order, such as a sealed chunk's, cost about a pass.
    fn sort(&mut self, scratch: &mut SortScratch) {
        self.shadows.sort_by_key(|shadow| shadow.order);
        self.quads.sort_by_key(|quad| quad.order);
        self.paths.sort_by_key(|path| path.order);
        self.underlines.sort_by_key(|underline| underline.order);
        // batches need only a draw order's sprites grouped by texture; the
        // tile id put each order's glyphs in a random order to sort.
        sort_sprites(
            &mut self.monochrome_sprites,
            &mut scratch.monochrome_sprites,
            &mut scratch.keys,
            |sprite| (sprite.order, sprite.tile.texture_id.index),
        );
        sort_sprites(
            &mut self.polychrome_sprites,
            &mut scratch.polychrome_sprites,
            &mut scratch.keys,
            |sprite| (sprite.order, sprite.tile.texture_id.index),
        );
        self.surfaces.sort_by_key(|surface| surface.order);
    }

    /// Appends `other`'s primitives with their orders raised by `base`.
    fn extend_from(&mut self, other: &Primitives, base: DrawOrder) {
        fn raised<T: Clone>(into: &mut Vec<T>, from: &[T], set: impl Fn(&mut T)) {
            into.reserve(from.len());
            into.extend(from.iter().map(|item| {
                let mut item = item.clone();
                set(&mut item);
                item
            }));
        }
        raised(&mut self.shadows, &other.shadows, |p| p.order += base);
        raised(&mut self.quads, &other.quads, |p| p.order += base);
        raised(&mut self.paths, &other.paths, |p| p.order += base);
        raised(&mut self.underlines, &other.underlines, |p| p.order += base);
        raised(
            &mut self.monochrome_sprites,
            &other.monochrome_sprites,
            |p| p.order += base,
        );
        raised(
            &mut self.polychrome_sprites,
            &other.polychrome_sprites,
            |p| p.order += base,
        );
        raised(&mut self.surfaces, &other.surfaces, |p| p.order += base);
    }
}

/// Buffers the sprite sort gathers through, kept across frames: a window
/// full of text needs hundreds of kilobytes, which the allocator would
/// map fresh, and the kernel zero, every frame.
#[derive(Default)]
pub(crate) struct SortScratch {
    keys: Vec<(u64, u32)>,
    monochrome_sprites: Vec<MonochromeSprite>,
    polychrome_sprites: Vec<PolychromeSprite>,
}

/// Sorts `sprites` stably by `key`. A sprite is about 112 bytes, which a
/// comparison sort moves many times over; sort compact keys instead and
/// move each sprite once, into `spare`, or not at all when it is in order
/// already.
fn sort_sprites<T: Clone>(
    sprites: &mut Vec<T>,
    spare: &mut Vec<T>,
    keys: &mut Vec<(u64, u32)>,
    key: impl Fn(&T) -> (DrawOrder, u32),
) {
    if sprites.is_sorted_by_key(&key) {
        return;
    }
    // the sprites come in a few sorted runs. merging them in place copies
    // them through scratch space, cheap while they stay in cache; a
    // window full of text (thousands, over 200 KB) gathers faster once.
    if sprites.len() <= 2048 {
        sprites.sort_by_key(key);
        return;
    }
    keys.clear();
    keys.extend(sprites.iter().zip(0_u32..).map(|(sprite, at)| {
        let (order, texture) = key(sprite);
        ((u64::from(order) << 32) | u64::from(texture), at)
    }));
    // the chunks come sorted, so the keys hold a few sorted runs, which a
    // merging sort takes in about a pass and quicksort cannot see.
    keys.sort();
    spare.clear();
    spare.extend(keys.iter().map(|&(_, at)| sprites[at as usize].clone()));
    std::mem::swap(sprites, spare);
    spare.clear();
}

/// What a cached view painted, sealed: its primitives with draw orders
/// local to the view, sorted, and the chunks of views it reused, each at
/// its base order. Reusing the view adds the chunk to the frame whole,
/// with one bounds-tree insert, instead of painting each primitive again.
#[derive(Default)]
pub(crate) struct SceneChunk {
    primitives: Primitives,
    children: Vec<(Rc<SceneChunk>, DrawOrder)>,
    /// The union of what the chunk's primitives and layers cover.
    bounds: Option<Bounds<ScaledPixels>>,
    /// The highest order inside the chunk; orders start at 1.
    max_order: DrawOrder,
}

/// Where primitives go while a frame is painted: the frame's top level,
/// or a cached view's chunk being painted. Each has its own bounds tree
/// and layers, so a chunk's orders do not depend on what is around it.
#[derive(Default)]
struct Recorder {
    bounds_tree: BoundsTree<ScaledPixels>,
    layer_stack: Vec<DrawOrder>,
    primitives: Primitives,
    children: Vec<(Rc<SceneChunk>, DrawOrder)>,
    bounds: Option<Bounds<ScaledPixels>>,
    max_order: DrawOrder,
}

impl Recorder {
    fn clear(&mut self) {
        self.bounds_tree.clear();
        self.layer_stack.clear();
        self.primitives.clear();
        self.children.clear();
        self.bounds = None;
        self.max_order = 0;
    }

    fn cover(&mut self, bounds: Bounds<ScaledPixels>, order: DrawOrder) {
        self.bounds = Some(match self.bounds {
            Some(covered) => covered.union(&bounds),
            None => bounds,
        });
        self.max_order = self.max_order.max(order);
    }
}

#[derive(Default)]
pub(crate) struct Scene {
    pub(crate) paint_operations: Vec<PaintOperation>,
    root: Recorder,
    /// Chunks being painted, innermost last.
    open: Vec<Recorder>,
    spare: Vec<Recorder>,
    /// Buffers of chunks no frame holds anymore, for the next chunks.
    spare_primitives: Vec<Primitives>,
    spare_children: Vec<Vec<(Rc<SceneChunk>, DrawOrder)>>,
    sort_scratch: SortScratch,
    pub(crate) shadows: Vec<Shadow>,
    pub(crate) quads: Vec<Quad>,
    pub(crate) paths: Vec<Path<ScaledPixels>>,
    pub(crate) underlines: Vec<Underline>,
    pub(crate) monochrome_sprites: Vec<MonochromeSprite>,
    pub(crate) polychrome_sprites: Vec<PolychromeSprite>,
    pub(crate) surfaces: Vec<PaintSurface>,
}

impl Scene {
    pub fn clear(&mut self) {
        // chunks only this frame held give their buffers back.
        for operation in self.paint_operations.drain(..) {
            if let PaintOperation::Chunk(chunk) = operation {
                recycle(chunk, &mut self.spare_primitives, &mut self.spare_children);
            }
        }
        for (chunk, _) in self.root.children.drain(..) {
            recycle(chunk, &mut self.spare_primitives, &mut self.spare_children);
        }
        self.root.clear();
        while let Some(mut recorder) = self.open.pop() {
            recorder.clear();
            self.spare.push(recorder);
        }
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.polychrome_sprites.clear();
        self.surfaces.clear();
    }

    pub fn len(&self) -> usize {
        self.paint_operations.len()
    }

    fn recorder(&mut self) -> &mut Recorder {
        self.open.last_mut().unwrap_or(&mut self.root)
    }

    /// Whether operations are kept for replay: only at the top level, as
    /// a chunk replays whole.
    fn recording_operations(&self) -> bool {
        self.open.is_empty()
    }

    pub fn push_layer(&mut self, bounds: Bounds<ScaledPixels>) {
        let recorder = self.recorder();
        let order = recorder.bounds_tree.insert(bounds);
        recorder.cover(bounds, order);
        recorder.layer_stack.push(order);
        if self.recording_operations() {
            self.paint_operations
                .push(PaintOperation::StartLayer(bounds));
        }
    }

    pub fn pop_layer(&mut self) {
        self.recorder().layer_stack.pop();
        if self.recording_operations() {
            self.paint_operations.push(PaintOperation::EndLayer);
        }
    }

    pub fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let primitive = primitive.into();
        let clipped_bounds = primitive
            .bounds()
            .intersect(&primitive.content_mask().bounds);

        if clipped_bounds.is_empty() {
            return;
        }

        let recorder = self.recorder();
        let order = match recorder.layer_stack.last() {
            Some(order) => *order,
            None => recorder.bounds_tree.insert(clipped_bounds),
        };
        recorder.cover(clipped_bounds, order);
        recorder.primitives.push(&primitive, order);
        if self.recording_operations() {
            self.paint_operations
                .push(PaintOperation::Primitive(primitive));
        }
    }

    /// Inserts a glyph or icon sprite as `insert_primitive` does, without
    /// copying it through `Primitive`: text paints one per glyph.
    pub fn insert_sprite(&mut self, mut sprite: MonochromeSprite) {
        let clipped_bounds = sprite.bounds.intersect(&sprite.content_mask.bounds);
        if clipped_bounds.is_empty() {
            return;
        }
        let recording_operations = self.recording_operations();
        let recorder = self.recorder();
        let order = match recorder.layer_stack.last() {
            Some(order) => *order,
            None => recorder.bounds_tree.insert(clipped_bounds),
        };
        recorder.cover(clipped_bounds, order);
        sprite.order = order;
        if recording_operations {
            self.paint_operations
                .push(PaintOperation::Primitive(Primitive::MonochromeSprite(
                    sprite.clone(),
                )));
        }
        self.recorder().primitives.monochrome_sprites.push(sprite);
    }

    /// Starts painting a cached view into a chunk of its own, unless a
    /// layer is open: there every primitive takes the layer's order, so
    /// the view's primitives go into the layer as they are painted.
    pub fn begin_chunk(&mut self) -> bool {
        if !self.recorder().layer_stack.is_empty() {
            return false;
        }
        let recorder = self.spare.pop().unwrap_or_default();
        self.open.push(recorder);
        true
    }

    /// Seals the chunk `begin_chunk` started and adds it to the frame.
    pub fn end_chunk(&mut self) {
        let mut recorder = self.open.pop().expect("a chunk to end");
        let mut primitives = std::mem::replace(
            &mut recorder.primitives,
            self.spare_primitives.pop().unwrap_or_default(),
        );
        primitives.sort(&mut self.sort_scratch);
        let chunk = Rc::new(SceneChunk {
            primitives,
            children: std::mem::replace(
                &mut recorder.children,
                self.spare_children.pop().unwrap_or_default(),
            ),
            bounds: recorder.bounds,
            max_order: recorder.max_order,
        });
        recorder.clear();
        self.spare.push(recorder);
        self.insert_chunk(chunk);
    }

    fn insert_chunk(&mut self, chunk: Rc<SceneChunk>) {
        let recording_operations = self.recording_operations();
        let recorder = self.recorder();
        if let Some(bounds) = chunk.bounds {
            match recorder.layer_stack.last().copied() {
                // inside a layer, every primitive takes the layer's order.
                Some(order) => {
                    recorder.cover(bounds, order);
                    flatten_into(&mut recorder.primitives, &chunk, None, order);
                }
                None => {
                    let base = recorder
                        .bounds_tree
                        .insert_spanning(bounds, chunk.max_order);
                    recorder.cover(bounds, base + chunk.max_order);
                    recorder.children.push((chunk.clone(), base));
                }
            }
        }
        if recording_operations {
            self.paint_operations.push(PaintOperation::Chunk(chunk));
        }
    }

    pub fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        for operation in &prev_scene.paint_operations[range] {
            match operation {
                PaintOperation::Primitive(primitive) => self.insert_primitive(primitive.clone()),
                PaintOperation::StartLayer(bounds) => self.push_layer(*bounds),
                PaintOperation::EndLayer => self.pop_layer(),
                PaintOperation::Chunk(chunk) => self.insert_chunk(chunk.clone()),
            }
        }
    }

    /// Lays the frame's primitives out by kind, in draw order, for the
    /// renderer: the top level's, then each chunk's at its base order.
    pub fn finish(&mut self) {
        let mut all = Primitives {
            shadows: std::mem::take(&mut self.shadows),
            quads: std::mem::take(&mut self.quads),
            paths: std::mem::take(&mut self.paths),
            underlines: std::mem::take(&mut self.underlines),
            monochrome_sprites: std::mem::take(&mut self.monochrome_sprites),
            polychrome_sprites: std::mem::take(&mut self.polychrome_sprites),
            surfaces: std::mem::take(&mut self.surfaces),
        };
        all.clear();
        all.extend_from(&self.root.primitives, 0);
        for (chunk, base) in &self.root.children {
            flatten_into(&mut all, chunk, Some(*base), 0);
        }
        all.sort(&mut self.sort_scratch);
        hide_covered_quads(&mut all.quads);
        for (id, path) in all.paths.iter_mut().enumerate() {
            path.id = PathId(id);
        }
        self.shadows = all.shadows;
        self.quads = all.quads;
        self.paths = all.paths;
        self.underlines = all.underlines;
        self.monochrome_sprites = all.monochrome_sprites;
        self.polychrome_sprites = all.polychrome_sprites;
        self.surfaces = all.surfaces;
    }

    #[cfg_attr(any(target_os = "linux", target_os = "freebsd"), allow(dead_code))]
    pub(crate) fn batches(&self) -> impl Iterator<Item = PrimitiveBatch<'_>> {
        BatchIterator {
            shadows: &self.shadows,
            shadows_start: 0,
            shadows_iter: self.shadows.iter().peekable(),
            quads: &self.quads,
            quads_start: 0,
            quads_iter: self.quads.iter().peekable(),
            paths: &self.paths,
            paths_start: 0,
            paths_iter: self.paths.iter().peekable(),
            underlines: &self.underlines,
            underlines_start: 0,
            underlines_iter: self.underlines.iter().peekable(),
            monochrome_sprites: &self.monochrome_sprites,
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: self.monochrome_sprites.iter().peekable(),
            polychrome_sprites: &self.polychrome_sprites,
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: self.polychrome_sprites.iter().peekable(),
            surfaces: &self.surfaces,
            surfaces_start: 0,
            surfaces_iter: self.surfaces.iter().peekable(),
        }
    }
}

/// The fewest device pixels a quad must cover to hide others: the large
/// backgrounds of panes, not the many small ones of rows.
const MIN_OCCLUDER_AREA: f32 = 128. * 128.;

/// How many of the largest opaque quads hide others.
const OCCLUDERS: usize = 8;

/// Clips away the quads that opaque flat quads drawn later cover
/// entirely, such as a window's background under the panes that tile
/// it: the GPU would shade and blend every one of their pixels for
/// nothing. A flat quad fills exactly the pixels whose centers lie in
/// its visible bounds, so one under such quads shows nowhere. `quads`
/// are sorted by draw order; emptying a content mask keeps that order
/// and moves nothing.
fn hide_covered_quads(quads: &mut [Quad]) {
    let mut occluders: SmallVec<[(f32, DrawOrder, Bounds<ScaledPixels>); OCCLUDERS]> =
        SmallVec::new();
    for quad in quads.iter().filter(|quad| quad.is_opaque_flat()) {
        let visible = quad.visible();
        let area = visible.size.width.0 * visible.size.height.0;
        if area < MIN_OCCLUDER_AREA {
            continue;
        }
        if occluders.len() < OCCLUDERS {
            occluders.push((area, quad.order, visible));
        } else if let Some(smallest) = occluders
            .iter_mut()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .filter(|smallest| smallest.0 < area)
        {
            *smallest = (area, quad.order, visible);
        }
    }
    let Some(top) = occluders.iter().map(|o| o.1).max() else {
        return;
    };
    for quad in quads.iter_mut().take_while(|quad| quad.order < top) {
        let above = occluders
            .iter()
            .filter(|(_, order, _)| *order > quad.order)
            .map(|(_, _, bounds)| bounds);
        if covered(quad.visible(), above) {
            quad.content_mask.bounds.size = Size::default();
        }
    }
}

/// Whether `occluders` together cover `area`: what is left of it once
/// each is cut away, unless it splits into too many pieces to follow.
fn covered<'a>(
    area: Bounds<ScaledPixels>,
    occluders: impl Iterator<Item = &'a Bounds<ScaledPixels>>,
) -> bool {
    if area.size.width.0 <= 0. || area.size.height.0 <= 0. {
        return false;
    }
    let mut left: SmallVec<[Bounds<ScaledPixels>; 8]> = smallvec![area];
    for occluder in occluders {
        let mut rest = SmallVec::new();
        for piece in left {
            cut(piece, occluder, &mut rest);
        }
        if rest.is_empty() {
            return true;
        }
        if rest.len() > 16 {
            return false;
        }
        left = rest;
    }
    false
}

/// Adds the parts of `piece` outside `hole` to `out`.
fn cut(
    piece: Bounds<ScaledPixels>,
    hole: &Bounds<ScaledPixels>,
    out: &mut SmallVec<[Bounds<ScaledPixels>; 8]>,
) {
    let (left, top) = (piece.left().max(hole.left()), piece.top().max(hole.top()));
    let (right, bottom) = (
        piece.right().min(hole.right()),
        piece.bottom().min(hole.bottom()),
    );
    if left >= right || top >= bottom {
        out.push(piece);
        return;
    }
    let band = |x0, y0, x1, y1| Bounds::from_corners(point(x0, y0), point(x1, y1));
    if piece.top() < top {
        out.push(band(piece.left(), piece.top(), piece.right(), top));
    }
    if bottom < piece.bottom() {
        out.push(band(piece.left(), bottom, piece.right(), piece.bottom()));
    }
    if piece.left() < left {
        out.push(band(piece.left(), top, left, bottom));
    }
    if right < piece.right() {
        out.push(band(right, top, piece.right(), bottom));
    }
}

/// Takes back the buffers of `chunk`, and of its children, when no frame
/// holds them anymore.
fn recycle(
    chunk: Rc<SceneChunk>,
    primitives: &mut Vec<Primitives>,
    children: &mut Vec<Vec<(Rc<SceneChunk>, DrawOrder)>>,
) {
    let Ok(mut chunk) = Rc::try_unwrap(chunk) else {
        return;
    };
    for (child, _) in chunk.children.drain(..) {
        recycle(child, primitives, children);
    }
    chunk.primitives.clear();
    primitives.push(chunk.primitives);
    children.push(chunk.children);
}

/// Adds `chunk`'s primitives and its children's to `into`: at their
/// own orders raised by `base`, or all at `fixed` when `base` is none, as
/// inside a layer.
fn flatten_into(
    into: &mut Primitives,
    chunk: &SceneChunk,
    base: Option<DrawOrder>,
    fixed: DrawOrder,
) {
    match base {
        Some(base) => into.extend_from(&chunk.primitives, base),
        None => {
            let start = into_lengths(into);
            into.extend_from(&chunk.primitives, 0);
            set_orders_from(into, start, fixed);
        }
    }
    for (child, child_base) in &chunk.children {
        flatten_into(into, child, base.map(|base| base + child_base), fixed);
    }
}

fn into_lengths(p: &Primitives) -> [usize; 7] {
    [
        p.shadows.len(),
        p.quads.len(),
        p.paths.len(),
        p.underlines.len(),
        p.monochrome_sprites.len(),
        p.polychrome_sprites.len(),
        p.surfaces.len(),
    ]
}

fn set_orders_from(p: &mut Primitives, start: [usize; 7], order: DrawOrder) {
    p.shadows[start[0]..]
        .iter_mut()
        .for_each(|x| x.order = order);
    p.quads[start[1]..].iter_mut().for_each(|x| x.order = order);
    p.paths[start[2]..].iter_mut().for_each(|x| x.order = order);
    p.underlines[start[3]..]
        .iter_mut()
        .for_each(|x| x.order = order);
    p.monochrome_sprites[start[4]..]
        .iter_mut()
        .for_each(|x| x.order = order);
    p.polychrome_sprites[start[5]..]
        .iter_mut()
        .for_each(|x| x.order = order);
    p.surfaces[start[6]..]
        .iter_mut()
        .for_each(|x| x.order = order);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]
#[cfg_attr(any(target_os = "linux", target_os = "freebsd"), allow(dead_code))]
pub(crate) enum PrimitiveKind {
    Shadow,
    #[default]
    Quad,
    Path,
    Underline,
    MonochromeSprite,
    PolychromeSprite,
    Surface,
}

pub(crate) enum PaintOperation {
    Primitive(Primitive),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
    /// A cached view's paint, sealed.
    Chunk(Rc<SceneChunk>),
}

#[derive(Clone)]
pub(crate) enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    Path(Path<ScaledPixels>),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    PolychromeSprite(PolychromeSprite),
    Surface(PaintSurface),
}

impl Primitive {
    pub fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
            Primitive::Surface(surface) => &surface.bounds,
        }
    }

    pub fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Path(path) => &path.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
            Primitive::Surface(surface) => &surface.content_mask,
        }
    }
}

#[cfg_attr(any(target_os = "linux", target_os = "freebsd"), allow(dead_code))]
struct BatchIterator<'a> {
    shadows: &'a [Shadow],
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow>>,
    quads: &'a [Quad],
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad>>,
    paths: &'a [Path<ScaledPixels>],
    paths_start: usize,
    paths_iter: Peekable<slice::Iter<'a, Path<ScaledPixels>>>,
    underlines: &'a [Underline],
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites: &'a [MonochromeSprite],
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    polychrome_sprites: &'a [PolychromeSprite],
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
    surfaces: &'a [PaintSurface],
    surfaces_start: usize,
    surfaces_iter: Peekable<slice::Iter<'a, PaintSurface>>,
}

impl<'a> Iterator for BatchIterator<'a> {
    type Item = PrimitiveBatch<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut orders_and_kinds = [
            (
                self.shadows_iter.peek().map(|s| s.order),
                PrimitiveKind::Shadow,
            ),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (self.paths_iter.peek().map(|q| q.order), PrimitiveKind::Path),
            (
                self.underlines_iter.peek().map(|u| u.order),
                PrimitiveKind::Underline,
            ),
            (
                self.monochrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::MonochromeSprite,
            ),
            (
                self.polychrome_sprites_iter.peek().map(|s| s.order),
                PrimitiveKind::PolychromeSprite,
            ),
            (
                self.surfaces_iter.peek().map(|s| s.order),
                PrimitiveKind::Surface,
            ),
        ];
        orders_and_kinds.sort_by_key(|(order, kind)| (order.unwrap_or(u32::MAX), *kind));

        let first = orders_and_kinds[0];
        let second = orders_and_kinds[1];
        let (batch_kind, max_order_and_kind) = if first.0.is_some() {
            (first.1, (second.0.unwrap_or(u32::MAX), second.1))
        } else {
            return None;
        };

        match batch_kind {
            PrimitiveKind::Shadow => {
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self
                    .shadows_iter
                    .next_if(|shadow| (shadow.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows(
                    &self.shadows[shadows_start..shadows_end],
                ))
            }
            PrimitiveKind::Quad => {
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self
                    .quads_iter
                    .next_if(|quad| (quad.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads(&self.quads[quads_start..quads_end]))
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self
                    .paths_iter
                    .next_if(|path| (path.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                Some(PrimitiveBatch::Paths(&self.paths[paths_start..paths_end]))
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| (underline.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(
                    &self.underlines[underlines_start..underlines_end],
                ))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id = self.monochrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites {
                    texture_id,
                    sprites: &self.monochrome_sprites[sprites_start..sprites_end],
                })
            }
            PrimitiveKind::PolychromeSprite => {
                let texture_id = self.polychrome_sprites_iter.peek().unwrap().tile.texture_id;
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = self.polychrome_sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind
                            && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    sprites: &self.polychrome_sprites[sprites_start..sprites_end],
                })
            }
            PrimitiveKind::Surface => {
                let surfaces_start = self.surfaces_start;
                let mut surfaces_end = surfaces_start + 1;
                self.surfaces_iter.next();
                while self
                    .surfaces_iter
                    .next_if(|surface| (surface.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    surfaces_end += 1;
                }
                self.surfaces_start = surfaces_end;
                Some(PrimitiveBatch::Surfaces(
                    &self.surfaces[surfaces_start..surfaces_end],
                ))
            }
        }
    }
}

#[derive(Debug)]
#[cfg_attr(any(target_os = "linux", target_os = "freebsd"), allow(dead_code))]
pub(crate) enum PrimitiveBatch<'a> {
    Shadows(&'a [Shadow]),
    Quads(&'a [Quad]),
    Paths(&'a [Path<ScaledPixels>]),
    Underlines(&'a [Underline]),
    MonochromeSprites {
        texture_id: AtlasTextureId,
        sprites: &'a [MonochromeSprite],
    },
    PolychromeSprites {
        texture_id: AtlasTextureId,
        sprites: &'a [PolychromeSprite],
    },
    Surfaces(&'a [PaintSurface]),
}

#[derive(Default, Debug, Clone)]
#[repr(C)]
pub(crate) struct Quad {
    pub order: DrawOrder,
    pub border_style: BorderStyle,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub background: Background,
    pub border_color: Hsla,
    pub corner_radii: Corners<ScaledPixels>,
    pub border_widths: Edges<ScaledPixels>,
}

impl Quad {
    /// The pixels it may draw: its bounds within its content mask.
    fn visible(&self) -> Bounds<ScaledPixels> {
        self.bounds.intersect(&self.content_mask.bounds)
    }

    /// Whether it fills its visible bounds with one opaque color, with
    /// no border or rounding to leave pixels partly covered.
    fn is_opaque_flat(&self) -> bool {
        self.background.is_opaque_solid()
            && self.corner_radii == Corners::default()
            && self.border_widths == Edges::default()
    }
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Clone)]
#[repr(C)]
pub(crate) struct Underline {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub thickness: ScaledPixels,
    pub wavy: u32,
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Clone)]
#[repr(C)]
pub(crate) struct Shadow {
    pub order: DrawOrder,
    pub blur_radius: ScaledPixels,
    pub bounds: Bounds<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[repr(C)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
}

/// A data type representing a 2 dimensional transformation that can be applied to an element.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TransformationMatrix {
    /// 2x2 matrix containing rotation and scale,
    /// stored row-major
    pub rotation_scale: [[f32; 2]; 2],
    /// translation vector
    pub translation: [f32; 2],
}

impl Eq for TransformationMatrix {}

impl TransformationMatrix {
    /// The unit matrix, has no effect.
    pub fn unit() -> Self {
        Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [0.0, 0.0],
        }
    }

    /// Move the origin by a given point
    pub fn translate(mut self, point: Point<ScaledPixels>) -> Self {
        self.compose(Self {
            rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
            translation: [point.x.0, point.y.0],
        })
    }

    /// Clockwise rotation in radians around the origin
    pub fn rotate(self, angle: Radians) -> Self {
        self.compose(Self {
            rotation_scale: [
                [angle.0.cos(), -angle.0.sin()],
                [angle.0.sin(), angle.0.cos()],
            ],
            translation: [0.0, 0.0],
        })
    }

    /// Scale around the origin
    pub fn scale(self, size: Size<f32>) -> Self {
        self.compose(Self {
            rotation_scale: [[size.width, 0.0], [0.0, size.height]],
            translation: [0.0, 0.0],
        })
    }

    /// Perform matrix multiplication with another transformation
    /// to produce a new transformation that is the result of
    /// applying both transformations: first, `other`, then `self`.
    #[inline]
    pub fn compose(self, other: TransformationMatrix) -> TransformationMatrix {
        if other == Self::unit() {
            return self;
        }
        // Perform matrix multiplication
        TransformationMatrix {
            rotation_scale: [
                [
                    self.rotation_scale[0][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][0],
                    self.rotation_scale[0][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][1],
                ],
                [
                    self.rotation_scale[1][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][0],
                    self.rotation_scale[1][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][1],
                ],
            ],
            translation: [
                self.translation[0]
                    + self.rotation_scale[0][0] * other.translation[0]
                    + self.rotation_scale[0][1] * other.translation[1],
                self.translation[1]
                    + self.rotation_scale[1][0] * other.translation[0]
                    + self.rotation_scale[1][1] * other.translation[1],
            ],
        }
    }

    /// Apply transformation to a point, mainly useful for debugging
    pub fn apply(&self, point: Point<Pixels>) -> Point<Pixels> {
        let input = [point.x.0, point.y.0];
        let mut output = self.translation;
        for (i, output_cell) in output.iter_mut().enumerate() {
            for (k, input_cell) in input.iter().enumerate() {
                *output_cell += self.rotation_scale[i][k] * *input_cell;
            }
        }
        Point::new(output[0].into(), output[1].into())
    }
}

impl Default for TransformationMatrix {
    fn default() -> Self {
        Self::unit()
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
pub(crate) struct MonochromeSprite {
    pub order: DrawOrder,
    /// When the glyph appeared, by [`crate::animation_clock`], for the
    /// shader to fade it in; 0 for one that shows whole.
    pub born: u32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub color: Hsla,
    pub tile: AtlasTile,
    pub transformation: TransformationMatrix,
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
pub(crate) struct PolychromeSprite {
    pub order: DrawOrder,
    pub pad: u32, // align to 8 bytes
    pub grayscale: bool,
    pub opacity: f32,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    pub corner_radii: Corners<ScaledPixels>,
    pub tile: AtlasTile,
}

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PaintSurface {
    pub order: DrawOrder,
    pub bounds: Bounds<ScaledPixels>,
    pub content_mask: ContentMask<ScaledPixels>,
    #[cfg(target_os = "macos")]
    pub image_buffer: core_video::pixel_buffer::CVPixelBuffer,
}

impl From<PaintSurface> for Primitive {
    fn from(surface: PaintSurface) -> Self {
        Primitive::Surface(surface)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PathId(pub(crate) usize);

/// A line made up of a series of vertices and control points.
#[derive(Clone, Debug)]
pub struct Path<P: Clone + Debug + Default + PartialEq> {
    pub(crate) id: PathId,
    pub(crate) order: DrawOrder,
    pub(crate) bounds: Bounds<P>,
    pub(crate) content_mask: ContentMask<P>,
    pub(crate) vertices: Vec<PathVertex<P>>,
    pub(crate) color: Background,
    start: Point<P>,
    current: Point<P>,
    contour_count: usize,
}

impl Path<Pixels> {
    /// Create a new path with the given starting point.
    pub fn new(start: Point<Pixels>) -> Self {
        Self {
            id: PathId(0),
            order: DrawOrder::default(),
            vertices: Vec::new(),
            start,
            current: start,
            bounds: Bounds {
                origin: start,
                size: Default::default(),
            },
            content_mask: Default::default(),
            color: Default::default(),
            contour_count: 0,
        }
    }

    /// Scale this path by the given factor.
    pub fn scale(&self, factor: f32) -> Path<ScaledPixels> {
        Path {
            id: self.id,
            order: self.order,
            bounds: self.bounds.scale(factor),
            content_mask: self.content_mask.scale(factor),
            vertices: self
                .vertices
                .iter()
                .map(|vertex| vertex.scale(factor))
                .collect(),
            start: self.start.map(|start| start.scale(factor)),
            current: self.current.scale(factor),
            contour_count: self.contour_count,
            color: self.color,
        }
    }

    /// Move the start, current point to the given point.
    pub fn move_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        self.start = to;
        self.current = to;
    }

    /// Draw a straight line from the current point to the given point.
    pub fn line_to(&mut self, to: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }
        self.current = to;
    }

    /// Draw a curve from the current point to the given point, using the given control point.
    pub fn curve_to(&mut self, to: Point<Pixels>, ctrl: Point<Pixels>) {
        self.contour_count += 1;
        if self.contour_count > 1 {
            self.push_triangle(
                (self.start, self.current, to),
                (point(0., 1.), point(0., 1.), point(0., 1.)),
            );
        }

        self.push_triangle(
            (self.current, ctrl, to),
            (point(0., 0.), point(0.5, 0.), point(1., 1.)),
        );
        self.current = to;
    }

    /// Push a triangle to the Path.
    pub fn push_triangle(
        &mut self,
        xy: (Point<Pixels>, Point<Pixels>, Point<Pixels>),
        st: (Point<f32>, Point<f32>, Point<f32>),
    ) {
        self.bounds = self
            .bounds
            .union(&Bounds {
                origin: xy.0,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.1,
                size: Default::default(),
            })
            .union(&Bounds {
                origin: xy.2,
                size: Default::default(),
            });

        self.vertices.push(PathVertex {
            xy_position: xy.0,
            st_position: st.0,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.1,
            st_position: st.1,
            content_mask: Default::default(),
        });
        self.vertices.push(PathVertex {
            xy_position: xy.2,
            st_position: st.2,
            content_mask: Default::default(),
        });
    }
}

impl<T> Path<T>
where
    T: Clone + Debug + Default + PartialEq + PartialOrd + Add<T, Output = T> + Sub<Output = T>,
{
    #[allow(unused)]
    pub(crate) fn clipped_bounds(&self) -> Bounds<T> {
        self.bounds.intersect(&self.content_mask.bounds)
    }
}

impl From<Path<ScaledPixels>> for Primitive {
    fn from(path: Path<ScaledPixels>) -> Self {
        Primitive::Path(path)
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
pub(crate) struct PathVertex<P: Clone + Debug + Default + PartialEq> {
    pub(crate) xy_position: Point<P>,
    pub(crate) st_position: Point<f32>,
    pub(crate) content_mask: ContentMask<P>,
}

impl PathVertex<Pixels> {
    pub fn scale(&self, factor: f32) -> PathVertex<ScaledPixels> {
        PathVertex {
            xy_position: self.xy_position.scale(factor),
            st_position: self.st_position,
            content_mask: self.content_mask.scale(factor),
        }
    }
}

#[cfg(test)]
mod tests;
