//! Offscreen targets for tests, screenshots, and perf cases: a texture the
//! renderer can draw into, and a readback of its pixels.

use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLDevice, MTLOrigin, MTLRegion, MTLSize, MTLStorageMode, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage,
};

use super::{Device, MetalError, PIXEL_FORMAT};

/// A `BGRA8Unorm` texture of `width` by `height` device pixels that
/// `Target::Texture` accepts. Its storage is shared, so the CPU can read
/// it once the frames that drew into it have completed.
pub fn create_target(
    device: &Device,
    width: usize,
    height: usize,
) -> Result<Retained<ProtocolObject<dyn MTLTexture>>, MetalError> {
    // SAFETY: plain values; Metal validates the size.
    let descriptor = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            PIXEL_FORMAT,
            width.max(1),
            height.max(1),
            false,
        )
    };
    descriptor.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
    descriptor.setStorageMode(MTLStorageMode::Shared);
    device
        .newTextureWithDescriptor(&descriptor)
        .ok_or_else(|| MetalError::new(format!("creating a {width}x{height} target")))
}

/// The texture's pixels as rows of BGRA bytes, `width * 4` bytes per row.
/// Call it only after every frame that draws into `texture` has completed
/// (`MetalRenderer::completed_serial`); the GPU may still be writing before.
pub fn read_target(texture: &ProtocolObject<dyn MTLTexture>) -> Vec<u8> {
    let (width, height) = (texture.width(), texture.height());
    let mut data = vec![0u8; width * height * 4];
    let region = MTLRegion {
        origin: MTLOrigin { x: 0, y: 0, z: 0 },
        size: MTLSize {
            width,
            height,
            depth: 1,
        },
    };
    if let Some(bytes) = NonNull::new(data.as_mut_ptr().cast()) {
        // SAFETY: `data` holds `height` rows of `width * 4` bytes, the
        // region is the whole texture, and the caller guarantees no
        // frame is still writing it.
        unsafe {
            texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(bytes, width * 4, region, 0);
        }
    }
    data
}
