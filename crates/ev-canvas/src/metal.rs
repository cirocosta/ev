//! Draws a [`Scene`] into a texture: one command buffer, one render pass.
//!
//! The pass has two attachments: the texture, cleared to the scene's
//! background, and a memoryless `R32Float` one that holds each pixel's
//! area sum between a batch's two draws (`shaders/canvas.metal`). The
//! sums live in tile memory only; reading them back in the fragment
//! shader needs an Apple GPU.
//!
//! A renderer is shared by worker threads: each call makes its own
//! buffer, textures and command buffer, and the device, the queue and the
//! pipelines may be used from any thread.

// the crate's only unsafe code: calls into Metal
#![allow(unsafe_code)]

use std::ptr::NonNull;
use std::time::Duration;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlendFactor, MTLBlitCommandEncoder, MTLBuffer, MTLClearColor, MTLColorWriteMask,
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder, MTLCommandQueue,
    MTLCompileOptions, MTLCreateSystemDefaultDevice, MTLDevice, MTLGPUFamily, MTLLibrary,
    MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState,
    MTLResourceOptions, MTLSize, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage,
};

use crate::Error;
use crate::scene::Scene;

type Device = Retained<ProtocolObject<dyn MTLDevice>>;
pub type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;
type CommandBuffer = Retained<ProtocolObject<dyn MTLCommandBuffer>>;
type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;

/// The format of a rendered texture: premultiplied sRGB values, blended
/// as they are, like every color `ev-draw` draws.
const FORMAT: MTLPixelFormat = MTLPixelFormat::RGBA8Unorm;
/// The area sums: whole windings and fractions of a pixel. A float holds
/// both exactly enough for thousands of windings; a half float measured
/// no faster and loses the fractions past a few dozen.
const SUM_FORMAT: MTLPixelFormat = MTLPixelFormat::R32Float;

const SOURCE: &str = include_str!("../shaders/canvas.metal");

// buffer indices, as the shaders declare them
const TARGET: usize = 0;
const LINES: usize = 1;
const FILLS: usize = 2;

/// The longest side of a texture: what Metal allows.
const MAX_SIDE: u32 = 16_384;

/// Buffer offsets are 256-byte aligned, the widest any Metal GPU asks.
const ALIGN: usize = 256;

/// `Target` in `canvas.metal`.
#[repr(C)]
struct Target {
    to_clip: [f32; 2],
}

/// Draws scenes with one device.
pub struct Renderer {
    device: Device,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    lines: Pipeline,
    fills: Pipeline,
}

// SAFETY: Apple documents devices, command queues and render pipeline
// states as safe to use from any thread, and the renderer holds nothing
// else.
unsafe impl Send for Renderer {}
// SAFETY: as for `Send`.
unsafe impl Sync for Renderer {}

impl Renderer {
    /// A renderer on the system's default device, the one `ev-draw`'s
    /// renderer draws with, so that it can sample the textures made
    /// here. Compiles the shaders: tens of milliseconds, once.
    pub fn system() -> Result<Self, Error> {
        // called from a worker, which has no pool of its own
        autoreleasepool(|_| Self::new())
    }

    fn new() -> Result<Self, Error> {
        let device =
            MTLCreateSystemDefaultDevice().ok_or_else(|| Error::Metal("no Metal device".into()))?;
        if !device.supportsFamily(MTLGPUFamily::Apple1) {
            return Err(Error::Metal(format!(
                "{} is not an Apple GPU: reading the area sums needs one",
                device.name()
            )));
        }
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| Error::Metal("creating a command queue".into()))?;
        let library = device
            .newLibraryWithSource_options_error(
                &NSString::from_str(SOURCE),
                Some(&MTLCompileOptions::new()),
            )
            .map_err(|e| {
                Error::Metal(format!(
                    "compiling the shaders: {}",
                    e.localizedDescription()
                ))
            })?;
        let lines = pipeline(&device, &library, "line_vs", "line_fs", Pass::Lines)?;
        let fills = pipeline(&device, &library, "fill_vs", "fill_fs", Pass::Fills)?;
        Ok(Self {
            device,
            queue,
            lines,
            fills,
        })
    }

    /// Submits `scene` to the GPU. The texture is complete once
    /// [`Frame::finish`] returns.
    pub fn render(&self, scene: &Scene) -> Result<Frame, Error> {
        // a worker thread has no pool of its own: without this one every
        // scene would leave its descriptors behind
        autoreleasepool(|_| self.submit(scene))
    }

    fn submit(&self, scene: &Scene) -> Result<Frame, Error> {
        let (width, height) = (scene.width, scene.height);
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return Err(Error::InvalidSize(width, height));
        }
        let texture = self.texture(
            FORMAT,
            (width, height),
            MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
            MTLStorageMode::Private,
        )?;
        let sums = self.texture(
            SUM_FORMAT,
            (width, height),
            MTLTextureUsage::RenderTarget,
            MTLStorageMode::Memoryless,
        )?;
        // before the encoder: one that is open must be ended, and this
        // can fail
        let tables = if scene.fills.is_empty() {
            None
        } else {
            Some(self.tables(scene)?)
        };
        let commands = self
            .queue
            .commandBuffer()
            .ok_or_else(|| Error::Metal("creating a command buffer".into()))?;
        let desc = MTLRenderPassDescriptor::new();
        let attachments = desc.colorAttachments();
        // SAFETY: a render pass descriptor has eight color attachments.
        let color = unsafe { attachments.objectAtIndexedSubscript(0) };
        color.setTexture(Some(&texture));
        color.setLoadAction(MTLLoadAction::Clear);
        let [r, g, b, a] = scene.clear.map(f64::from);
        color.setClearColor(MTLClearColor {
            red: r,
            green: g,
            blue: b,
            alpha: a,
        });
        color.setStoreAction(MTLStoreAction::Store);
        // SAFETY: as above.
        let sum = unsafe { attachments.objectAtIndexedSubscript(1) };
        sum.setTexture(Some(&sums));
        sum.setLoadAction(MTLLoadAction::Clear);
        sum.setStoreAction(MTLStoreAction::DontCare);
        let enc = commands
            .renderCommandEncoderWithDescriptor(&desc)
            .ok_or_else(|| Error::Metal("creating a render encoder".into()))?;
        if let Some((buffer, fills_at)) = &tables {
            self.encode(&enc, scene, buffer, *fills_at);
        }
        enc.endEncoding();
        commands.commit();
        Ok(Frame { texture, commands })
    }

    /// A buffer that holds the scene's lines from 0 and its fills from
    /// the offset returned with it.
    fn tables(&self, scene: &Scene) -> Result<(Buffer, usize), Error> {
        let lines_len = size_of_val(scene.lines.as_slice());
        let fills_at = lines_len.div_ceil(ALIGN) * ALIGN;
        let len = fills_at + size_of_val(scene.fills.as_slice());
        let buffer = self
            .device
            .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| Error::Metal(format!("allocating a {len}-byte buffer")))?;
        let at = buffer.contents().as_ptr().cast::<u8>();
        // SAFETY: the buffer is `len` bytes at `at`, which holds the lines
        // from 0 and the fills from `fills_at`; both sources are live
        // slices of plain data, and nothing else has the new buffer.
        unsafe {
            std::ptr::copy_nonoverlapping(scene.lines.as_ptr().cast::<u8>(), at, lines_len);
            std::ptr::copy_nonoverlapping(
                scene.fills.as_ptr().cast::<u8>(),
                at.add(fills_at),
                len - fills_at,
            );
        }
        Ok((buffer, fills_at))
    }

    fn encode(
        &self,
        enc: &ProtocolObject<dyn MTLRenderCommandEncoder>,
        scene: &Scene,
        buffer: &Buffer,
        fills_at: usize,
    ) {
        #[allow(clippy::cast_precision_loss)] // a texture's sides
        let target = Target {
            to_clip: [2.0 / scene.width as f32, 2.0 / scene.height as f32],
        };
        // SAFETY: `target` is live and Metal copies its bytes before the
        // call returns; the offsets are inside the buffer, and the indices
        // are the shaders' [[buffer(n)]].
        unsafe {
            enc.setVertexBytes_length_atIndex(
                NonNull::from(&target).cast(),
                size_of::<Target>(),
                TARGET,
            );
            enc.setVertexBuffer_offset_atIndex(Some(buffer), 0, LINES);
            enc.setVertexBuffer_offset_atIndex(Some(buffer), fills_at, FILLS);
        }
        let (mut line, mut fill) = (0, 0);
        for batch in scene.batches() {
            enc.setRenderPipelineState(&self.lines);
            quads(enc, line, batch.lines);
            enc.setRenderPipelineState(&self.fills);
            quads(enc, fill, batch.fills);
            (line, fill) = (batch.lines, batch.fills);
        }
    }

    /// The pixels of a finished texture, as rows of premultiplied RGBA
    /// bytes: for tests and screenshots.
    pub fn read(&self, texture: &Texture) -> Result<Vec<u8>, Error> {
        let (width, height) = (texture.width(), texture.height());
        let row = width * 4;
        let len = row * height;
        let buffer = self
            .device
            .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| Error::Metal(format!("allocating a {len}-byte buffer")))?;
        let failed = || Error::Metal("reading a texture back".into());
        let commands = self.queue.commandBuffer().ok_or_else(failed)?;
        let blit = commands.blitCommandEncoder().ok_or_else(failed)?;
        // SAFETY: the buffer holds `height` rows of `row` bytes, the whole
        // of the RGBA8 texture.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                texture,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize {
                    width,
                    height,
                    depth: 1,
                },
                &buffer,
                0,
                row,
                len,
            );
        }
        blit.endEncoding();
        commands.commit();
        commands.waitUntilCompleted();
        if commands.status() != MTLCommandBufferStatus::Completed {
            return Err(failed());
        }
        // SAFETY: `contents` is valid for the buffer's `len` bytes, and
        // the only command that wrote them has completed.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.contents().as_ptr().cast(), len) };
        Ok(bytes.to_vec())
    }

    fn texture(
        &self,
        format: MTLPixelFormat,
        (width, height): (u32, u32),
        usage: MTLTextureUsage,
        storage: MTLStorageMode,
    ) -> Result<Texture, Error> {
        // SAFETY: plain values; Metal validates the size against the
        // device's limits and returns nil (an `Err` below) past them.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format,
                width as usize,
                height as usize,
                false,
            )
        };
        desc.setUsage(usage);
        desc.setStorageMode(storage);
        self.device
            .newTextureWithDescriptor(&desc)
            .ok_or_else(|| Error::Metal(format!("creating a {width}x{height} texture")))
    }
}

/// A scene on its way through the GPU.
pub struct Frame {
    texture: Texture,
    commands: CommandBuffer,
}

impl Frame {
    /// Waits for the GPU and returns the texture and the time the GPU
    /// spent on it.
    pub fn finish(self) -> Result<(Texture, Duration), Error> {
        self.commands.waitUntilCompleted();
        if self.commands.status() != MTLCommandBufferStatus::Completed {
            return Err(Error::Metal(format!(
                "the GPU did not complete the scene: {:?}",
                self.commands.status()
            )));
        }
        let seconds = (self.commands.GPUEndTime() - self.commands.GPUStartTime()).max(0.0);
        Ok((self.texture, Duration::from_secs_f64(seconds)))
    }
}

/// Draws instances `first..end`, each a four vertex strip.
fn quads(enc: &ProtocolObject<dyn MTLRenderCommandEncoder>, first: u32, end: u32) {
    // SAFETY: the scene made the range from the table it indexes, and the
    // whole table is in the bound buffer.
    unsafe {
        enc.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
            MTLPrimitiveType::TriangleStrip,
            0,
            4,
            (end - first) as usize,
            first as usize,
        );
    }
}

/// Which of a batch's two draws a pipeline makes.
#[derive(Copy, Clone, PartialEq, Eq)]
enum Pass {
    /// Adds to the sums; the color is not written.
    Lines,
    /// Blends the color over the texture and zeroes the sums.
    Fills,
}

fn pipeline(
    device: &Device,
    library: &ProtocolObject<dyn MTLLibrary>,
    vertex: &str,
    fragment: &str,
    pass: Pass,
) -> Result<Pipeline, Error> {
    let function = |name: &str| {
        library
            .newFunctionWithName(&NSString::from_str(name))
            .ok_or_else(|| Error::Metal(format!("the shaders have no function {name}")))
    };
    let desc = MTLRenderPipelineDescriptor::new();
    desc.setVertexFunction(Some(&*function(vertex)?));
    desc.setFragmentFunction(Some(&*function(fragment)?));
    let attachments = desc.colorAttachments();
    // SAFETY: a pipeline descriptor has eight color attachments.
    let color = unsafe { attachments.objectAtIndexedSubscript(0) };
    color.setPixelFormat(FORMAT);
    // SAFETY: as above.
    let sum = unsafe { attachments.objectAtIndexedSubscript(1) };
    sum.setPixelFormat(SUM_FORMAT);
    let (blended, other) = match pass {
        Pass::Lines => (&sum, MTLBlendFactor::One),
        Pass::Fills => (&color, MTLBlendFactor::OneMinusSourceAlpha),
    };
    blended.setBlendingEnabled(true);
    blended.setSourceRGBBlendFactor(MTLBlendFactor::One);
    blended.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    blended.setDestinationRGBBlendFactor(other);
    blended.setDestinationAlphaBlendFactor(other);
    if pass == Pass::Lines {
        color.setWriteMask(MTLColorWriteMask::empty());
    }
    device
        .newRenderPipelineStateWithDescriptor_error(&desc)
        .map_err(|e| Error::Metal(format!("building a pipeline: {e}")))
}
