use crate::{
    AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, DevicePixels, PlatformAtlas,
    Point, Size, platform::AtlasTextureList,
};
use anyhow::{Context as _, Result};
use collections::FxHashMap;
use derive_more::{Deref, DerefMut};
use etagere::BucketedAtlasAllocator;
use metal::Device;
use parking_lot::Mutex;
use std::{borrow::Cow, collections::VecDeque, sync::Arc};

pub(crate) struct MetalAtlas(Mutex<MetalAtlasState>);

impl MetalAtlas {
    pub(crate) fn new(device: Device) -> Self {
        MetalAtlas(Mutex::new(MetalAtlasState {
            device: AssertSend(device),
            monochrome_textures: Default::default(),
            polychrome_textures: Default::default(),
            tiles_by_key: Default::default(),
            frames: VecDeque::new(),
            next_frame: 0,
            retired: VecDeque::new(),
        }))
    }

    pub(crate) fn start_frame(self: &Arc<Self>) -> AtlasFrame {
        let mut state = self.0.lock();
        state.next_frame = state
            .next_frame
            .checked_add(1)
            .expect("atlas frame exhausted");
        let generation = state.next_frame;
        state.frames.push_back(generation);
        AtlasFrame {
            atlas: self.clone(),
            generation,
        }
    }

    /// The texture of `id`, unless every tile in it was removed since a
    /// scene that still refers to it was drawn.
    pub(crate) fn metal_texture(&self, id: AtlasTextureId) -> Option<metal::Texture> {
        let lock = self.0.lock();
        let texture = lock.textures(id.kind).textures.get(id.index as usize)?;
        Some(texture.as_ref()?.metal_texture.clone())
    }
}

pub(crate) struct AtlasFrame {
    atlas: Arc<MetalAtlas>,
    generation: u64,
}

impl Drop for AtlasFrame {
    fn drop(&mut self) {
        let mut state = self.atlas.0.lock();
        let index = state
            .frames
            .iter()
            .position(|&frame| frame == self.generation)
            .expect("atlas frame is registered");
        let _ = state.frames.remove(index);
        let oldest = state.frames.front().copied();
        // newer frames cannot read an unmapped tile and must not delay reuse.
        while state
            .retired
            .front()
            .is_some_and(|(through, _)| oldest.is_none_or(|frame| frame > *through))
        {
            let (_, tile) = state.retired.pop_front().unwrap();
            state.free_tile(tile);
        }
    }
}

struct MetalAtlasState {
    device: AssertSend<Device>,
    monochrome_textures: AtlasTextureList<MetalAtlasTexture>,
    polychrome_textures: AtlasTextureList<MetalAtlasTexture>,
    tiles_by_key: FxHashMap<AtlasKey, AtlasTile>,
    frames: VecDeque<u64>,
    next_frame: u64,
    retired: VecDeque<(u64, AtlasTile)>,
}

impl PlatformAtlas for MetalAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: &AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        let mut lock = self.0.lock();
        if let Some(tile) = lock.tiles_by_key.get(key) {
            Ok(Some(tile.clone()))
        } else {
            let Some((size, bytes)) = build()? else {
                return Ok(None);
            };
            let tile = lock
                .allocate(size, key.texture_kind())
                .context("failed to allocate")?;
            let texture = lock.texture(tile.texture_id);
            texture.upload(tile.bounds, &bytes);
            lock.tiles_by_key.insert(key.clone(), tile.clone());
            Ok(Some(tile))
        }
    }

    fn remove(&self, key: &AtlasKey) {
        let mut lock = self.0.lock();
        // unmap once across windows, but keep pixels used by submitted frames.
        let Some(tile) = lock.tiles_by_key.remove(key) else {
            return;
        };
        if lock.frames.is_empty() {
            lock.free_tile(tile);
        } else {
            let through = lock.next_frame;
            lock.retired.push_back((through, tile));
        }
    }
}

impl MetalAtlasState {
    fn free_tile(&mut self, tile: AtlasTile) {
        let id = tile.texture_id;
        let textures = self.textures_mut(id.kind);
        let slot = &mut textures.textures[id.index as usize];
        let Some(texture) = slot.as_mut() else {
            return;
        };
        texture.allocator.deallocate(tile.tile_id.into());
        texture.decrement_ref_count();
        if texture.is_unreferenced() {
            *slot = None;
            textures.free_list.push(id.index as usize);
        }
    }
    fn allocate(
        &mut self,
        size: Size<DevicePixels>,
        texture_kind: AtlasTextureKind,
    ) -> Option<AtlasTile> {
        {
            let textures = self.textures_mut(texture_kind);

            if let Some(tile) = textures
                .iter_mut()
                .rev()
                .find_map(|texture| texture.allocate(size))
            {
                return Some(tile);
            }
        }

        let texture = self.push_texture(size, texture_kind);
        texture.allocate(size)
    }

    fn push_texture(
        &mut self,
        min_size: Size<DevicePixels>,
        kind: AtlasTextureKind,
    ) -> &mut MetalAtlasTexture {
        const DEFAULT_ATLAS_SIZE: Size<DevicePixels> = Size {
            width: DevicePixels(1024),
            height: DevicePixels(1024),
        };
        // Max texture size on all modern Apple GPUs. Anything bigger than that crashes in validateWithDevice.
        const MAX_ATLAS_SIZE: Size<DevicePixels> = Size {
            width: DevicePixels(16384),
            height: DevicePixels(16384),
        };
        let size = min_size.min(&MAX_ATLAS_SIZE).max(&DEFAULT_ATLAS_SIZE);
        let texture_descriptor = metal::TextureDescriptor::new();
        texture_descriptor.set_width(size.width.into());
        texture_descriptor.set_height(size.height.into());
        let pixel_format;
        let usage;
        match kind {
            AtlasTextureKind::Monochrome => {
                pixel_format = metal::MTLPixelFormat::A8Unorm;
                usage = metal::MTLTextureUsage::ShaderRead;
            }
            AtlasTextureKind::Polychrome => {
                pixel_format = metal::MTLPixelFormat::BGRA8Unorm;
                usage = metal::MTLTextureUsage::ShaderRead;
            }
        }
        texture_descriptor.set_pixel_format(pixel_format);
        texture_descriptor.set_usage(usage);
        let metal_texture = self.device.new_texture(&texture_descriptor);

        let texture_list = self.textures_mut(kind);

        let index = texture_list.free_list.pop();

        let atlas_texture = MetalAtlasTexture {
            id: AtlasTextureId {
                index: index.unwrap_or(texture_list.textures.len()) as u32,
                kind,
            },
            allocator: etagere::BucketedAtlasAllocator::new(size.into()),
            metal_texture: AssertSend(metal_texture),
            live_atlas_keys: 0,
        };

        if let Some(ix) = index {
            texture_list.textures[ix] = Some(atlas_texture);
            texture_list.textures.get_mut(ix)
        } else {
            texture_list.textures.push(Some(atlas_texture));
            texture_list.textures.last_mut()
        }
        .unwrap()
        .as_mut()
        .unwrap()
    }

    fn texture(&self, id: AtlasTextureId) -> &MetalAtlasTexture {
        self.textures(id.kind)[id.index as usize].as_ref().unwrap()
    }

    fn textures(&self, kind: AtlasTextureKind) -> &AtlasTextureList<MetalAtlasTexture> {
        match kind {
            AtlasTextureKind::Monochrome => &self.monochrome_textures,
            AtlasTextureKind::Polychrome => &self.polychrome_textures,
        }
    }

    fn textures_mut(&mut self, kind: AtlasTextureKind) -> &mut AtlasTextureList<MetalAtlasTexture> {
        match kind {
            AtlasTextureKind::Monochrome => &mut self.monochrome_textures,
            AtlasTextureKind::Polychrome => &mut self.polychrome_textures,
        }
    }
}

struct MetalAtlasTexture {
    id: AtlasTextureId,
    allocator: BucketedAtlasAllocator,
    metal_texture: AssertSend<metal::Texture>,
    live_atlas_keys: u32,
}

impl MetalAtlasTexture {
    fn allocate(&mut self, size: Size<DevicePixels>) -> Option<AtlasTile> {
        let allocation = self.allocator.allocate(size.into())?;
        let tile = AtlasTile {
            texture_id: self.id,
            tile_id: allocation.id.into(),
            bounds: Bounds {
                origin: allocation.rectangle.min.into(),
                size,
            },
            padding: 0,
        };
        self.live_atlas_keys += 1;
        Some(tile)
    }

    fn upload(&self, bounds: Bounds<DevicePixels>, bytes: &[u8]) {
        let region = metal::MTLRegion::new_2d(
            bounds.origin.x.into(),
            bounds.origin.y.into(),
            bounds.size.width.into(),
            bounds.size.height.into(),
        );
        self.metal_texture.replace_region(
            region,
            0,
            bytes.as_ptr() as *const _,
            bounds.size.width.to_bytes(self.bytes_per_pixel()) as u64,
        );
    }

    fn bytes_per_pixel(&self) -> u8 {
        use metal::MTLPixelFormat::*;
        match self.metal_texture.pixel_format() {
            A8Unorm | R8Unorm => 1,
            RGBA8Unorm | BGRA8Unorm => 4,
            _ => unimplemented!(),
        }
    }

    fn decrement_ref_count(&mut self) {
        self.live_atlas_keys -= 1;
    }

    fn is_unreferenced(&mut self) -> bool {
        self.live_atlas_keys == 0
    }
}

impl From<Size<DevicePixels>> for etagere::Size {
    fn from(size: Size<DevicePixels>) -> Self {
        etagere::Size::new(size.width.into(), size.height.into())
    }
}

impl From<etagere::Point> for Point<DevicePixels> {
    fn from(value: etagere::Point) -> Self {
        Point {
            x: DevicePixels::from(value.x),
            y: DevicePixels::from(value.y),
        }
    }
}

impl From<etagere::Size> for Size<DevicePixels> {
    fn from(size: etagere::Size) -> Self {
        Size {
            width: DevicePixels::from(size.width),
            height: DevicePixels::from(size.height),
        }
    }
}

impl From<etagere::Rectangle> for Bounds<DevicePixels> {
    fn from(rectangle: etagere::Rectangle) -> Self {
        Bounds {
            origin: rectangle.min.into(),
            size: rectangle.size().into(),
        }
    }
}

#[derive(Deref, DerefMut)]
struct AssertSend<T>(T);

unsafe impl<T> Send for AssertSend<T> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ImageId, RenderImageParams, size};

    fn key(id: usize) -> AtlasKey {
        RenderImageParams {
            image_id: ImageId(id),
            frame_index: 0,
        }
        .into()
    }

    fn insert(atlas: &MetalAtlas, id: usize, side: i32) -> AtlasTile {
        let bytes = vec![0; side as usize * side as usize * 4];
        let side = DevicePixels(side);
        atlas
            .get_or_insert_with(&key(id), &mut || {
                Ok(Some((size(side, side), Cow::Borrowed(&bytes[..]))))
            })
            .unwrap()
            .unwrap()
    }

    /// Windows share the atlas, so a key may be removed once a window:
    /// that must leave the other keys' texture alone, and each removal
    /// gives its space back.
    #[test]
    fn removal_is_per_key_and_returns_space() {
        let Some(device) = Device::system_default() else {
            return;
        };
        let atlas = MetalAtlas::new(device);
        let tiles: Vec<_> = (0..3).map(|id| insert(&atlas, id, 64)).collect();
        let texture = tiles[0].texture_id;
        assert!(tiles.iter().all(|tile| tile.texture_id == texture));
        for id in [0, 0, 1, 1] {
            atlas.remove(&key(id));
        }
        assert!(
            atlas.metal_texture(texture).is_some(),
            "the third image's texture lives"
        );
        for id in 10..100 {
            let tile = insert(&atlas, id, 512);
            assert_eq!(
                tile.texture_id, texture,
                "a dropped image's space is reused"
            );
            atlas.remove(&key(id));
        }
        atlas.remove(&key(2));
        assert!(
            atlas.metal_texture(texture).is_none(),
            "an empty texture is freed"
        );
    }

    #[test]
    fn retired_tiles_wait_for_every_existing_reader() {
        let Some(device) = Device::system_default() else {
            return;
        };
        let atlas = Arc::new(MetalAtlas::new(device));
        let tiles: Vec<_> = (0..4).map(|id| insert(&atlas, id, 512)).collect();
        let texture = tiles[0].texture_id;
        assert!(tiles.iter().all(|tile| tile.texture_id == texture));
        let first = atlas.start_frame();
        let second = atlas.start_frame();
        for id in 1..4 {
            atlas.remove(&key(id));
            atlas.remove(&key(id));
        }
        assert_ne!(insert(&atlas, 10, 512).texture_id, texture);
        atlas.remove(&key(10));
        drop(first);
        assert_ne!(insert(&atlas, 11, 512).texture_id, texture);
        atlas.remove(&key(11));
        drop(second);
        assert_eq!(insert(&atlas, 12, 512).texture_id, texture);
    }

    #[test]
    fn later_frames_do_not_delay_retired_tiles() {
        let Some(device) = Device::system_default() else {
            return;
        };
        let atlas = Arc::new(MetalAtlas::new(device));
        let tiles: Vec<_> = (0..4).map(|id| insert(&atlas, id, 512)).collect();
        let texture = tiles[0].texture_id;
        assert!(tiles.iter().all(|tile| tile.texture_id == texture));
        let first = atlas.start_frame();
        for id in 1..4 {
            atlas.remove(&key(id));
        }
        let later = atlas.start_frame();
        drop(first);
        assert_eq!(insert(&atlas, 10, 512).texture_id, texture);
        drop(later);
    }
}
