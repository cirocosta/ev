//! Production Frame consumer, currently offscreen and single-mask-page.

use super::glyph_pages::Pages;
use super::image::{ImageWork, Images};
use super::timer::Timer;
use super::{
    RetainedBlocks,
    context::Gl,
    flight::{CAPACITY, Queue},
};
use crate::arena::{Arena, Completed};
use crate::atlas::{Atlas, BatchLimits, UploadBatch};
use crate::color::{Palette, Rgba};
use crate::frame::{Frame, Slot, SlotId, Span};
use crate::image::ImageStore;
use crate::instance::Instance;
use crate::render::RenderStats;
use glow::HasContext;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SSBO: u32 = glow::SHADER_STORAGE_BUFFER;
const WORDS: usize = 4;
const _: () = assert!(size_of::<Slot>() == 32);

struct Buffer {
    name: glow::Buffer,
    size: usize,
}

impl Buffer {
    fn new(gl: &glow::Context) -> Result<Self, String> {
        // SAFETY: context is current; owns returned buffer.
        let name = unsafe { gl.create_buffer()? };
        Ok(Self { name, size: 0 })
    }

    fn reserve(&mut self, gl: &glow::Context, len: usize) -> Result<bool, String> {
        if self.size >= len {
            return Ok(false);
        }
        let size = len
            .checked_next_power_of_two()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or("OpenGL buffer too large")?;
        // SAFETY: valid owned target. Subsequent uploads initialize the used prefix.
        unsafe {
            gl.bind_buffer(SSBO, Some(self.name));
            gl.buffer_data_size(SSBO, size, glow::DYNAMIC_DRAW);
        }
        #[allow(clippy::cast_sign_loss)] // the checked power of two is positive
        let size = size as usize;
        self.size = size;
        Ok(true)
    }

    fn write(&self, gl: &glow::Context, offset: usize, bytes: &[u8]) {
        assert!(offset <= self.size && bytes.len() <= self.size - offset);
        if bytes.is_empty() {
            return;
        }
        // SAFETY: validated byte range and the buffer belongs to this current context.
        unsafe {
            gl.bind_buffer(SSBO, Some(self.name));
            gl.buffer_sub_data_u8_slice(
                SSBO,
                i32::try_from(offset).expect("checked buffer"),
                bytes,
            );
        }
    }
}

/// Serialize only audited, padding-free records to GL.
unsafe fn packed_bytes<T>(records: &[T]) -> &[u8] {
    // SAFETY: caller guarantees no uninitialized padding. The byte slice
    // borrows exactly the initialized input allocation, never mutably.
    unsafe { std::slice::from_raw_parts(records.as_ptr().cast(), std::mem::size_of_val(records)) }
}

fn rgba(c: Rgba) -> [f32; 4] {
    [c.r, c.g, c.b, c.a].map(|x| f32::from(x) / 255.0)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TimedFrame {
    pub issue: Duration,
    pub complete: Duration,
    pub retained_upload: Duration,
    pub atlas_upload: Duration,
    pub frame_local_upload: Duration,
    pub draw_flush: Duration,
    pub retained_bytes: usize,
    pub atlas_bytes: usize,
    pub references_bytes: usize,
    pub scope_bytes: usize,
    pub transient_bytes: usize,
    pub image_upload_bytes: usize,
    pub image_upload_pending: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct FenceReport {
    pub serial: u64,
    /// The time of polling the signaled fence, not an exact GPU timestamp.
    pub observed_after_issue_start: Duration,
    /// Optional elapsed time between timestamp queries around the draw pass.
    pub draw_clock_ns: Option<u64>,
}

struct Flight {
    fence: glow::Fence,
    timer: Option<Timer>,
    serial: u64,
    start: Instant,
}

struct FrameBuffers {
    scopes: Buffer,
    refs: Buffer,
    transient: Buffer,
}

impl FrameBuffers {
    fn new(gl: &glow::Context) -> Result<Self, String> {
        Ok(Self {
            scopes: Buffer::new(gl)?,
            refs: Buffer::new(gl)?,
            transient: Buffer::new(gl)?,
        })
    }

    fn bytes(&self) -> usize {
        self.scopes.size + self.refs.size + self.transient.size
    }
}

#[derive(Clone, Copy)]
struct Group {
    block: Option<u16>,
    start: usize,
    count: usize,
}

#[derive(Clone, Copy)]
enum DrawGroup {
    Quads(Group),
    Images(usize),
}

/// Actual retained Frame to pixels. Diagnostic source only: the exposed
/// completion is GL, not a compositor or display report.
pub struct RetainedGl {
    context: Gl,
    width: i32,
    height: i32,
    program: glow::Program,
    vao: glow::VertexArray,
    first_ref: glow::UniformLocation,
    glyph_base: glow::UniformLocation,
    glyph_count: glow::UniformLocation,
    pixel_scale: glow::UniformLocation,
    viewport: glow::UniformLocation,
    palette_location: glow::UniformLocation,
    blocks: Arc<RetainedBlocks>,
    arena: Arena,
    atlas: Atlas,
    batches: Vec<UploadBatch>,
    glyph_pages: Pages,
    glyphs: Vec<[u32; WORDS]>,
    base: u32,
    glyph_buffer: Buffer,
    flight: Queue<Flight>,
    dynamic: [FrameBuffers; CAPACITY],
    timers: [Option<Timer>; CAPACITY],
    block_buffers: Vec<Option<Buffer>>,
    scratch: Vec<Instance>,
    dirty_runs: Vec<(usize, Range<usize>)>,
    synced: Vec<u16>,
    refs: Vec<[u32; 2]>,
    groups: Vec<DrawGroup>,
    image_store: Option<ImageStore>,
    images: Option<Images>,
    transient: Vec<Instance>,
    palette: Option<Palette>,
    adapter: String,
}

impl RetainedGl {
    /// Opens a Mesa pbuffer for offscreen proof; no display needed.
    pub fn new(
        blocks: Arc<RetainedBlocks>,
        arena: Arena,
        atlas: Atlas,
        width: i32,
        height: i32,
    ) -> Result<Self, String> {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err("pbuffer dimensions out of range".into());
        }
        let context = Gl::new(width, height)?;
        Self::with_context(context, blocks, arena, atlas, width, height)
    }

    /// Opens an SDL drawable at the given device pixel size. This is
    /// a diagnostic target; a swap is not presentation feedback.
    #[cfg(feature = "linux-preview")]
    pub fn new_sdl(
        blocks: Arc<RetainedBlocks>,
        arena: Arena,
        atlas: Atlas,
        width: i32,
        height: i32,
    ) -> Result<(Self, String), String> {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err("SDL target dimensions out of range".into());
        }
        let (context, driver) = Gl::window(width, height)?;
        Ok((
            Self::with_context(context, blocks, arena, atlas, width, height)?,
            driver,
        ))
    }

    /// Issues one swap. Call after draw (and any final readback).
    #[cfg(feature = "linux-preview")]
    pub fn swap_window(&self) -> Result<(), String> {
        self.context.make_current()?;
        self.context.swap_window()
    }

    #[cfg(feature = "linux-preview")]
    pub fn enable_window_events(&mut self) -> Result<super::SdlWake, String> {
        self.context.enable_events()
    }

    #[cfg(feature = "linux-preview")]
    pub fn set_cursor(&self, cursor: super::SdlCursor) {
        self.context.set_cursor(cursor);
    }

    #[cfg(feature = "linux-preview")]
    pub fn publish_copy(&self, text: &str) -> Result<(), String> {
        self.context.publish_copy(text)
    }

    #[cfg(feature = "linux-preview")]
    pub fn window_event(
        &self,
        timeout_ms: i32,
        measure: bool,
    ) -> Result<Option<super::SdlStamped>, String> {
        self.context.event(timeout_ms, measure)
    }

    #[cfg(feature = "linux-preview")]
    pub(super) fn new_x11_worker(
        checkout: super::sdl::DetachedGl,
        blocks: Arc<RetainedBlocks>,
        arena: Arena,
        atlas: Atlas,
        width: i32,
        height: i32,
    ) -> Result<Self, String> {
        Self::with_context(
            Gl::x11_worker(checkout)?,
            blocks,
            arena,
            atlas,
            width,
            height,
        )
    }

    fn with_context(
        context: Gl,
        blocks: Arc<RetainedBlocks>,
        arena: Arena,
        atlas: Atlas,
        width: i32,
        height: i32,
    ) -> Result<Self, String> {
        let gl = &context.gl;
        let adapter = context.adapter();
        let program = program(gl, include_str!("quad.vert"), include_str!("quad.frag"))?;
        // SAFETY: setup owns all resources and GL context is current.
        #[allow(clippy::cast_precision_loss)] // the viewport shader uniform takes f32 dimensions
        let (vao, first_ref, glyph_base, glyph_count, pixel_scale, palette_location, viewport) = unsafe {
            gl.use_program(Some(program));
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));
            gl.viewport(0, 0, width, height);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.disable(glow::DITHER);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            let uniform = |n| {
                gl.get_uniform_location(program, n)
                    .ok_or_else(|| format!("missing shader uniform {n}"))
            };
            gl.uniform_1_i32(Some(&uniform("mask")?), 0);
            gl.uniform_1_i32(Some(&uniform("color_glyph")?), 2);
            let viewport = uniform("viewport")?;
            gl.uniform_2_f32(Some(&viewport), width as f32, height as f32);
            (
                vao,
                uniform("first_ref")?,
                uniform("glyph_base")?,
                uniform("glyph_count")?,
                uniform("pixel_scale")?,
                uniform("palette[0]")?,
                viewport,
            )
        };
        let glyph_buffer = Buffer::new(gl)?;
        let dynamic = [FrameBuffers::new(gl)?, FrameBuffers::new(gl)?];
        Ok(Self {
            context,
            width,
            height,
            program,
            vao,
            first_ref,
            glyph_base,
            glyph_count,
            pixel_scale,
            viewport,
            palette_location,
            blocks,
            arena,
            atlas,
            batches: Vec::new(),
            glyph_pages: Pages::default(),
            glyphs: Vec::new(),
            base: 0,
            glyph_buffer,
            flight: Queue::default(),
            dynamic,
            timers: [None; CAPACITY],
            block_buffers: Vec::new(),
            scratch: Vec::new(),
            dirty_runs: Vec::new(),
            synced: Vec::new(),
            refs: Vec::new(),
            groups: Vec::new(),
            image_store: None,
            images: None,
            transient: Vec::new(),
            palette: None,
            adapter,
        })
    }

    /// Match a newly configured native default framebuffer without
    /// rebuilding buffers or atlas textures. Called on the GL owner only.
    pub(super) fn configure(&mut self, size: (i32, i32)) -> Result<(), String> {
        if (self.width, self.height) == size {
            return Ok(());
        }
        if self.in_flight() != 0 || !(1..=4096).contains(&size.0) || !(1..=4096).contains(&size.1) {
            return Err("cannot configure drawable with in-flight GL work or invalid size".into());
        }
        self.context.make_current()?;
        let gl = &self.context.gl;
        // SAFETY: the checked-out context remains on this worker.
        #[allow(clippy::cast_precision_loss)] // drawable dimensions are bounded to 4096
        unsafe {
            gl.use_program(Some(self.program));
            gl.viewport(0, 0, size.0, size.1);
            gl.uniform_2_f32(Some(&self.viewport), size.0 as f32, size.1 as f32);
        }
        (self.width, self.height) = size;
        Ok(())
    }

    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    /// Storage requested from GL (not reported physical memory usage).
    pub fn allocated_gl_bytes(&self) -> (usize, usize) {
        let buffers = self
            .block_buffers
            .iter()
            .flatten()
            .map(|buffer| buffer.size)
            .sum::<usize>()
            + self.glyph_buffer.size
            + self.dynamic.iter().map(FrameBuffers::bytes).sum::<usize>();
        (buffers, self.glyph_pages.bytes())
    }

    pub(super) fn enable_draw_clock(&mut self) -> Result<(), String> {
        self.context.make_current()?;
        for slot in &mut self.timers {
            if slot.is_none() {
                *slot = Some(Timer::new(&self.context.gl)?);
            }
        }
        Ok(())
    }

    /// The same decoded-image source used by Desk. Do not attach a GPU
    /// texture factory; the current GL owner stages immutable CPU pixels.
    #[must_use]
    pub fn with_images(mut self, store: ImageStore) -> Self {
        self.image_store = Some(store);
        self
    }

    pub fn allocated_image_bytes(&self) -> usize {
        self.images.as_ref().map_or(0, Images::resident_bytes)
    }

    fn references(&mut self, frame: &Frame) -> Result<(), String> {
        self.refs.clear();
        self.groups.clear();
        self.transient.clear();
        let scope_count = frame.slots().len();
        for (index, layer) in frame.layers().enumerate() {
            self.spans(layer.back, scope_count)?;
            if !layer.images.is_empty() {
                self.groups.push(DrawGroup::Images(index));
            }
            self.transients(layer.mid, scope_count)?;
            self.spans(layer.fore, scope_count)?;
            self.transients(layer.over, scope_count)?;
        }
        Ok(())
    }

    fn spans(&mut self, spans: &[Span], scope_count: usize) -> Result<(), String> {
        for span in spans {
            let end = span
                .range
                .start
                .checked_add(span.range.len)
                .ok_or("span overflow")?;
            if span.slot.0 as usize >= scope_count || end > self.arena.block_capacity() {
                return Err("span or slot outside the frame arena".into());
            }
            let at = self.refs.len();
            self.refs
                .extend((span.range.start..end).map(|i| [i, span.slot.0]));
            self.group(Some(span.range.block), at);
        }
        Ok(())
    }

    fn transients(
        &mut self,
        draws: &[(Instance, SlotId)],
        scope_count: usize,
    ) -> Result<(), String> {
        let start = self.refs.len();
        for &(item, slot) in draws {
            if slot.0 as usize >= scope_count {
                return Err("invalid transient slot".into());
            }
            let at = u32::try_from(self.transient.len()).map_err(|_| "too many transients")?;
            self.transient.push(item);
            self.refs.push([at, slot.0]);
        }
        self.group(None, start);
        Ok(())
    }

    fn group(&mut self, block: Option<u16>, start: usize) {
        let count = self.refs.len() - start;
        if count == 0 {
            return;
        }
        if let Some(DrawGroup::Quads(last)) = self.groups.last_mut()
            && last.block == block
        {
            last.count += count;
        } else {
            self.groups.push(DrawGroup::Quads(Group {
                block,
                start,
                count,
            }));
        }
    }

    fn sync_blocks(&mut self) -> Result<usize, String> {
        let gl = &self.context.gl;
        let mut total = 0;
        self.synced.clear();
        // Dirty data is consumed on the first group in a block, later
        // groups can reference it without uploading again.
        for group in &self.groups {
            let DrawGroup::Quads(Group {
                block: Some(id), ..
            }) = *group
            else {
                continue;
            };
            if self.synced.contains(&id) {
                continue;
            }
            self.synced.push(id);
            let at = usize::from(id);
            let mem = self
                .blocks
                .block(id)
                .ok_or("frame names a missing retained block")?;
            if self.block_buffers.len() <= at {
                self.block_buffers.resize_with(at + 1, || None);
            }
            let buf = if let Some(buf) = &mut self.block_buffers[at] {
                buf
            } else {
                let mut buf = Buffer::new(gl)?;
                buf.reserve(gl, mem.capacity() as usize * size_of::<Instance>())?;
                self.block_buffers[at].insert(buf)
            };
            mem.drain(&mut self.scratch, &mut self.dirty_runs);
            for (offset, data) in &self.dirty_runs {
                // SAFETY: Instance is repr(C) with exactly 32 initialized bytes.
                let bytes = unsafe { packed_bytes(&self.scratch[data.clone()]) };
                buf.write(gl, offset * size_of::<Instance>(), bytes);
                total += bytes.len();
            }
        }
        Ok(total)
    }

    fn atlas(&mut self, needed: u32, checked_out: bool) -> Result<usize, String> {
        if !checked_out {
            self.atlas
                .take_batches(BatchLimits { needed, quota: 0 }, &mut self.batches);
        }
        let gl = &self.context.gl;
        let mut total = 0;
        let mut first = self.glyphs.len();
        for batch in &self.batches {
            if batch.reset {
                self.glyphs.clear();
                self.base = batch.slot_base;
                first = 0;
                self.glyph_pages.reset(gl);
            }
            for &page in &batch.new_pages {
                self.glyph_pages.open(gl, page)?;
            }
            for &rect in &batch.rects {
                total += self.glyph_pages.upload(gl, rect, &batch.bytes)?;
            }
            for (id, entry) in &batch.entries {
                if id.0.checked_sub(self.base).map(|n| n as usize) != Some(self.glyphs.len()) {
                    return Err("noncontiguous atlas slots".into());
                }
                self.glyphs.push(self.glyph_pages.slot(*entry)?);
            }
        }
        let item = size_of::<[u32; WORDS]>();
        if self
            .glyph_buffer
            .reserve(gl, (self.glyphs.len() * item).max(item))?
        {
            first = 0;
        }
        // SAFETY: arrays of u32 contain no padding.
        let bytes = unsafe { packed_bytes(&self.glyphs[first..]) };
        self.glyph_buffer.write(gl, first * item, bytes);
        self.atlas.recycle(&mut self.batches);
        Ok(total)
    }

    /// Runs the synchronous diagnostic control. Interactive clients
    /// should use `try_draw` and `poll_fences` instead.
    pub fn draw(
        &mut self,
        frame: &Frame,
        palette: &Palette,
    ) -> Result<(RenderStats, TimedFrame), String> {
        let start = Instant::now();
        let (stats, mut timing) = self
            .try_draw(frame, palette)?
            .ok_or("synchronous control was saturated")?;
        self.finish_pending()?;
        timing.complete = start.elapsed();
        Ok((stats, timing))
    }

    pub fn in_flight(&self) -> usize {
        self.flight.len()
    }

    /// Observe completion, without requesting a wait. Reports are in order.
    pub fn poll_fences(&mut self) -> Result<[Option<FenceReport>; CAPACITY], String> {
        self.context.make_current()?;
        let mut reports = [None; CAPACITY];
        for report in &mut reports {
            let Some(front) = self.flight.front() else {
                break;
            };
            // SAFETY: this fence belongs to the current context. Zero timeout is a poll.
            match unsafe { self.context.gl.client_wait_sync(front.fence, 0, 0) } {
                glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {
                    *report = Some(self.retire_front());
                }
                glow::TIMEOUT_EXPIRED => break,
                _ => return Err("could not poll GL fence".into()),
            }
        }
        Ok(reports)
    }

    fn retire_front(&mut self) -> FenceReport {
        let done = self.flight.pop().expect("checked front");
        let gl = &self.context.gl;
        // SAFETY: retire once, on the owning context after observing the signal.
        unsafe {
            gl.delete_sync(done.fence);
        }
        self.arena.collect(Completed::new(done.serial));
        if let Some(images) = &mut self.images {
            images.complete(done.serial);
        }
        FenceReport {
            serial: done.serial,
            observed_after_issue_start: done.start.elapsed(),
            draw_clock_ns: done.timer.and_then(|timer| timer.try_result(gl)),
        }
    }

    /// Wait for precisely the graphics worker's already-flushed fence,
    /// not a full-context glFinish. This must never run on the UI thread.
    pub(super) fn wait_worker_fence(&mut self) -> Result<FenceReport, String> {
        self.context.make_current()?;
        let fence = self.flight.front().ok_or("no submitted GL fence")?.fence;
        // Positive waits are passed to the driver; no polling or syscalls
        // on the foreground. Bound driver timeouts to two seconds.
        for _ in 0..20 {
            // SAFETY: live context/fence; the queue already called glFlush.
            match unsafe { self.context.gl.client_wait_sync(fence, 0, 100_000_000) } {
                glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {
                    return Ok(self.retire_front());
                }
                glow::TIMEOUT_EXPIRED => (),
                _ => return Err("graphics worker failed waiting for GL fence".into()),
            }
        }
        Err("graphics worker GL fence did not retire within two seconds".into())
    }

    /// Used only by an explicit diagnostic barrier before readback/teardown.
    pub fn finish_pending(&mut self) -> Result<[Option<FenceReport>; CAPACITY], String> {
        self.context.make_current()?;
        // SAFETY: all pending commands belong to this current context.
        unsafe {
            self.context.gl.finish();
        }
        self.poll_fences()
    }

    /// Submits one production Frame if an independently buffered slot is
    /// free. None does not touch uploads, draw serials or retained memory.
    /// The caller preserves its latest dirty state and schedules a retry.
    pub fn try_draw(
        &mut self,
        frame: &Frame,
        palette: &Palette,
    ) -> Result<Option<(RenderStats, TimedFrame)>, String> {
        self.try_draw_reserved(frame, palette, None)
    }

    /// Only the worker calls this, once immediately before consuming the
    /// packet. Owns the old batches even if the atlas resets afterwards.
    pub(super) fn checkout_reserved_atlas(&mut self, frame: &Frame) -> bool {
        debug_assert!(self.batches.is_empty());
        self.atlas
            .take_if_covers(frame.atlas_slot_bounds(), &mut self.batches)
    }

    /// A FIFO packet discarded before any GL work. Older frames already
    /// retired; completing the reservation cannot overtake a GPU reader.
    pub(super) fn discard_reserved(&mut self, serial: u64) {
        assert_eq!(self.flight.len(), 0);
        self.arena.collect(Completed::new(serial));
        if let Some(images) = &mut self.images {
            images.complete(serial);
        }
    }

    #[allow(clippy::too_many_lines)] // keep uploads, draws, and fence submission in command order
    pub(super) fn try_draw_reserved(
        &mut self,
        frame: &Frame,
        palette: &Palette,
        serial: Option<u64>,
    ) -> Result<Option<(RenderStats, TimedFrame)>, String> {
        let Some(index) = self.flight.next_slot() else {
            return Ok(None);
        };
        let start = Instant::now();
        let scale = frame.scale().0;
        let rect = frame.size();
        #[allow(clippy::cast_precision_loss, clippy::float_cmp)]
        // require an exact match in rounded drawable pixels
        if (rect.w * scale).round() != self.width as f32
            || (rect.h * scale).round() != self.height as f32
        {
            return Err("frame geometry does not match offscreen pbuffer".into());
        }
        self.context.make_current()?;
        self.references(frame)?;
        let mut images = if frame.image_draws().is_empty() {
            // Keep the GL image pipeline lazy, but do not keep CPU pixels
            // from the last image frame alive when its owner is gone.
            if let Some(pass) = &mut self.images {
                pass.empty_frame(self.image_store.as_ref());
            }
            ImageWork::default()
        } else {
            if self.images.is_none() {
                self.images = Some(Images::new(&self.context.gl)?);
            }
            self.images
                .as_mut()
                .expect("image pipeline")
                .resolve(self.image_store.as_ref(), frame)
        };
        let before_retained = Instant::now();
        let retained_bytes = self.sync_blocks()?;
        let before_atlas = Instant::now();
        let atlas_bytes = self.atlas(frame.atlas_slot_limit(), serial.is_some())?;
        let before_frame_local = Instant::now();
        let gl = &self.context.gl;
        // SAFETY: arrays, Instance and Slot are repr(C) initialized records;
        // Slot.offset + clip + opacity + explicit pad total 32 bytes.
        let scopes = unsafe { packed_bytes(frame.slots()) };
        let refs = unsafe { packed_bytes(&self.refs) };
        let transient = unsafe { packed_bytes(&self.transient) };
        let dynamic = &mut self.dynamic[index];
        for (buf, bytes) in [
            (&mut dynamic.scopes, scopes),
            (&mut dynamic.refs, refs),
            (&mut dynamic.transient, transient),
        ] {
            buf.reserve(gl, bytes.len().max(16))?;
            buf.write(gl, 0, bytes);
        }
        let before_draw = Instant::now();
        let serial = serial.unwrap_or_else(|| self.arena.begin_frame());
        if !frame.image_draws().is_empty()
            && let (Some(pass), Some(store)) = (&mut self.images, &self.image_store)
        {
            pass.protect(store, serial);
        }
        let color = rgba(frame.clear());
        let mut calls = 0u32;
        let timer = self.timers[index];
        if let Some(timer) = timer {
            timer.start(gl);
        }
        // SAFETY: validated counts/scopes and initialized buffers with current GL context.
        unsafe {
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.clear_color(color[0], color[1], color[2], color[3]);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.bind_buffer_base(SSBO, 1, Some(dynamic.scopes.name));
            gl.bind_buffer_base(SSBO, 2, Some(dynamic.refs.name));
            gl.bind_buffer_base(SSBO, 3, Some(self.glyph_buffer.name));
            gl.uniform_1_u32(Some(&self.glyph_base), self.base);
            gl.uniform_1_u32(
                Some(&self.glyph_count),
                self.glyphs.len().try_into().unwrap(),
            );
            gl.uniform_1_f32(Some(&self.pixel_scale), scale);
            if self.palette.as_ref() != Some(palette) {
                let colors: [[f32; 4]; 256] = palette.colors.map(rgba);
                gl.uniform_4_f32_slice(Some(&self.palette_location), colors.as_flattened());
                self.palette = Some(palette.clone());
            }
            for group in &self.groups {
                let group = match *group {
                    DrawGroup::Images(layer) => {
                        let old_draws = images.draws;
                        self.images.as_mut().expect("image pipeline").draw_layer(
                            gl,
                            self.image_store.as_ref(),
                            layer,
                            scale,
                            (self.width, self.height),
                            serial,
                            &mut images,
                        )?;
                        calls += images.draws - old_draws;
                        gl.use_program(Some(self.program));
                        continue;
                    }
                    DrawGroup::Quads(group) => group,
                };
                calls += 1;
                let buf = group.block.map_or(&dynamic.transient, |id| {
                    self.block_buffers[usize::from(id)]
                        .as_ref()
                        .expect("synced block")
                });
                gl.bind_buffer_base(SSBO, 0, Some(buf.name));
                gl.uniform_1_u32(Some(&self.first_ref), group.start.try_into().unwrap());
                gl.draw_arrays_instanced(
                    glow::TRIANGLE_STRIP,
                    0,
                    4,
                    group.count.try_into().unwrap(),
                );
            }
        }
        if let Some(timer) = timer {
            timer.stop(gl);
        }
        // SAFETY: submit a fence after this frame's buffer references. Earlier
        // contexts use separately owned buffers; the driver may still serialize
        // shared atlas/arena updates. No GL completion wait in this path.
        let fence = unsafe { gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)? };
        self.flight.push(Flight {
            fence,
            timer,
            serial,
            start,
        });
        unsafe {
            gl.flush();
        }
        let issue = start.elapsed();
        // SAFETY: read the status of this thread's current GL context.
        if unsafe { gl.get_error() } != glow::NO_ERROR {
            return Err("OpenGL reported a render error".into());
        }
        let as32 = |n: usize| n.try_into().unwrap_or(u32::MAX);
        Ok(Some((
            RenderStats {
                draw_calls: calls,
                images: images.draws,
                images_missing: images.missing,
                instances: as32(self.refs.len()),
                index_bytes: as32(refs.len()),
                slot_bytes: as32(scopes.len()),
                atlas_bytes: as32(atlas_bytes),
                ..RenderStats::default()
            },
            TimedFrame {
                issue,
                complete: Duration::ZERO,
                retained_upload: before_atlas - before_retained,
                atlas_upload: before_frame_local - before_atlas,
                frame_local_upload: before_draw - before_frame_local,
                draw_flush: before_draw.elapsed(),
                retained_bytes,
                atlas_bytes,
                references_bytes: refs.len(),
                scope_bytes: scopes.len(),
                transient_bytes: transient.len(),
                image_upload_bytes: images.bytes,
                image_upload_pending: images.pending,
            },
        )))
    }

    /// Reads one final frame (bottom-up actual EGL RGBA).
    pub fn read_rgba(&self, out: &mut [u8]) -> Result<(), String> {
        #[allow(clippy::cast_sign_loss)] // dimensions belong to an initialized drawable
        if out.len() != self.width as usize * self.height as usize * 4 {
            return Err("wrong readback length".into());
        }
        self.context.make_current()?;
        // SAFETY: exact output size; context and bounded pbuffer are current.
        unsafe {
            self.context.gl.read_pixels(
                0,
                0,
                self.width,
                self.height,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(out)),
            );
        }
        Ok(())
    }
}

pub(super) fn program(
    gl: &glow::Context,
    vertex: &str,
    fragment: &str,
) -> Result<glow::Program, String> {
    // SAFETY: tied to the current dedicated diagnostic context. That owner
    // tears down all GL names when it is dropped after a failed init.
    unsafe {
        let program = gl.create_program()?;
        for (kind, source) in [
            (glow::VERTEX_SHADER, vertex),
            (glow::FRAGMENT_SHADER, fragment),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, source);
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                return Err(gl.get_shader_info_log(shader));
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        Ok(program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{Point, Rect, Scale, Size};
    use crate::image::{ImageDraw, ImageKey};

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn clipped_round_segments_match_point_distance_oracle() {
        let blocks = Arc::new(RetainedBlocks::default());
        let atlas = Atlas::default();
        let arena = Arena::new(blocks.clone(), 256);
        let mut renderer = RetainedGl::new(blocks, arena, atlas, 64, 48).unwrap();
        let mut frame = Frame::new();
        let palette = Palette::default();
        for (from, to, clip) in [
            ((22.0, 17.0), (3.0, 3.0), Rect::new(6.25, 4.75, 17.0, 12.0)),
            ((8.75, 10.5), (8.75, 10.5), Rect::default()),
            ((2.25, 9.75), (24.0, 9.75), Rect::default()),
            ((11.5, 19.0), (11.5, 2.0), Rect::default()),
        ] {
            frame.begin(
                Size { w: 32.0, h: 24.0 },
                Scale(2.0),
                Rgba::hex(0x0000_00ff),
            );
            let slot = frame.slot(Slot::new(Point::new(1.75, 0.75), clip, 0.75));
            frame.over(
                Instance::segment(
                    Point::new(from.0, from.1),
                    Point::new(to.0, to.1),
                    3.25,
                    Rgba::hex(0xff00_00ff).into(),
                ),
                slot,
            );
            renderer.draw(&frame, &palette).unwrap();
            let mut pixels = [0; 64 * 48 * 4];
            renderer.read_rgba(&mut pixels).unwrap();

            // Independent oracle: project the sample onto the (short)
            // line segment then check the distance to that closest point.
            let (ax, ay) = (from.0 * 2.0 + 4.0, from.1 * 2.0 + 2.0);
            let (dx, dy) = ((to.0 - from.0) * 2.0, (to.1 - from.1) * 2.0);
            let length_squared = dx * dx + dy * dy;
            let mut covered = 0;
            for row in 0_u16..48 {
                for col in 0_u16..64 {
                    let (x, y) = (f32::from(col) + 0.5, f32::from(row) + 0.5);
                    let t = if length_squared == 0.0 {
                        0.0
                    } else {
                        (((x - ax) * dx + (y - ay) * dy) / length_squared).clamp(0.0, 1.0)
                    };
                    let distance = (x - (ax + t * dx)).hypot(y - (ay + t * dy));
                    let mut coverage = (3.75 - distance).clamp(0.0, 1.0);
                    if clip.w > 0.0
                        && (x < clip.x * 2.0
                            || x >= (clip.x + clip.w) * 2.0
                            || y < clip.y * 2.0
                            || y >= (clip.y + clip.h) * 2.0)
                    {
                        coverage = 0.0;
                    }
                    let at = usize::from((47 - row) * 64 + col) * 4;
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    // rounded, clamped coverage fits in one byte
                    let expected = (coverage * 0.75 * 255.0).round() as u8;
                    assert!(
                        pixels[at].abs_diff(expected) <= 1,
                        "{row},{col} {from:?}->{to:?}"
                    );
                    assert_eq!(&pixels[at + 1..at + 4], &[0, 0, 255]);
                    covered += usize::from(expected > 0);
                }
            }
            assert!(covered > 25);
        }
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn saturated_pbuffer_submits_only_after_a_slot_retires() {
        let blocks = Arc::new(RetainedBlocks::default());
        let atlas = Atlas::default();
        let arena = Arena::new(blocks.clone(), 256);
        let mut renderer = RetainedGl::new(blocks, arena, atlas, 16, 16).unwrap();
        let domains = [
            Rgba::hex(0x1100_00ff),
            Rgba::hex(0x0022_00ff),
            Rgba::hex(0x0000_33ff),
        ];
        let mut frame = Frame::new();
        let palette = Palette::default();
        for (i, color) in domains.into_iter().enumerate() {
            frame.begin(Size { w: 16.0, h: 16.0 }, Scale(1.0), color);
            let submitted = renderer.try_draw(&frame, &palette).unwrap();
            assert_eq!(submitted.is_some(), i < 2, "step {i}");
        }
        assert_eq!(renderer.in_flight(), 2);
        let reports = renderer.finish_pending().unwrap();
        assert_eq!(reports.map(|r| r.map(|r| r.serial)), [Some(1), Some(2)]);
        assert_eq!(renderer.in_flight(), 0);
        assert!(renderer.try_draw(&frame, &palette).unwrap().is_some());
        let reports = renderer.finish_pending().unwrap();
        assert_eq!(reports.map(|r| r.map(|r| r.serial)), [Some(3), None]);
        let mut pixels = [0u8; 16 * 16 * 4];
        renderer.read_rgba(&mut pixels).unwrap();
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [0, 0, 0x33, 0xff])
        );
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn first_text_only_frame_releases_previous_oversize_attachment() {
        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), 256);
        let store = ImageStore::new();
        let mut renderer = RetainedGl::new(blocks, arena, Atlas::default(), 16, 16)
            .unwrap()
            .with_images(store.clone());
        let size = Size::new(16.0, 16.0);
        let mut frame = Frame::new();
        let clear = Rgba::hex(0x0000_00ff);
        frame.begin(size, Scale(1.0), clear);
        renderer.draw(&frame, &Palette::default()).unwrap();
        assert!(
            renderer.images.is_none(),
            "empty frame must not initialize the image pipeline"
        );
        let key = ImageKey(0x1443);
        let bytes = 4096 * 2049 * 4;
        store
            .insert_rgba(key, 4096, 2049, vec![255; bytes])
            .unwrap();
        let slot = frame.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        frame.image(ImageDraw::new(Rect::new(0.0, 0.0, 8.0, 8.0), key), slot);
        renderer.draw(&frame, &Palette::default()).unwrap();
        assert_eq!(
            renderer.allocated_image_bytes(),
            0,
            "texture exceeds the GPU cache budget"
        );
        store.remove(key);
        assert_eq!(
            store.stats().live_bytes,
            bytes as u64,
            "the resolved frame still owns pixels"
        );
        frame.begin(size, Scale(1.0), clear);
        renderer.draw(&frame, &Palette::default()).unwrap();
        assert_eq!(
            store.stats().live_bytes,
            0,
            "a text frame must release resolved pixels"
        );
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    #[allow(clippy::too_many_lines)] // upload, layering, and reuse checks share one renderer and its cache
    fn image_upload_is_bounded_preserves_layer_order_and_reuses_texture() {
        use crate::atlas::GlyphKey;
        use crate::chunk::ChunkBuilder;
        use crate::text::FontId;

        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), 256);
        let atlas = Atlas::default();
        let store = ImageStore::new();
        let key = ImageKey(0x1442);
        let mut rgba = Vec::with_capacity(512 * 384 * 4);
        for y in 0..384 {
            let pixel = if y < 192 {
                [255, 0, 0, 128]
            } else {
                [255, 255, 0, 128]
            };
            for _ in 0..512 {
                rgba.extend_from_slice(&pixel);
            }
        }
        store.insert_rgba(key, 512, 384, rgba).unwrap();
        let glyph = atlas.glyph(
            GlyphKey {
                font: FontId(0),
                glyph: 77,
                size_q: 16,
                subpixel: 0,
            },
            &mut |b| {
                b.width = 2;
                b.height = 2;
                b.data.resize(4, 255);
            },
        );
        let mut renderer = RetainedGl::new(blocks, arena.clone(), atlas, 64, 48)
            .unwrap()
            .with_images(store.clone());
        let size = Size::new(64.0, 48.0);
        let mut frame = Frame::new();
        let c = |n| Rgba::hex(n);
        frame.begin(size, Scale(1.0), c(0x0000_00ff));
        let normal = frame.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        let clipped = frame.slot(Slot::new(
            Point::new(3.0, 4.0),
            Rect::new(10.0, 8.0, 40.0, 32.0),
            1.0,
        ));
        let mut builder = ChunkBuilder::new();
        builder.back(Instance::quad(
            Rect::new(0.0, 0.0, 64.0, 48.0),
            c(0x0000_ffff).into(),
        ));
        builder.fore(Instance::glyph(
            Rect::new(22.0, 13.0, 2.0, 2.0),
            glyph,
            c(0xffff_ffff).into(),
        ));
        let chunk = builder.finish(size, &arena);
        frame.draw(&chunk, normal);
        frame.image(
            ImageDraw::new(Rect::new(0.0, 0.0, 40.0, 32.0), key).radius(5.0),
            clipped,
        );
        frame.mid(
            Instance::quad(Rect::new(16.0, 10.0, 8.0, 8.0), c(0x00ff_00ff).into()),
            normal,
        );
        frame.layer();
        frame.image(
            ImageDraw::new(Rect::new(18.0, 20.0, 14.0, 8.0), key)
                .source(Rect::new(0.0, 0.0, 1.0, 0.25)),
            normal,
        );

        let palette = Palette::default();
        let (pending, t) = renderer.draw(&frame, &palette).unwrap();
        assert_eq!(pending.images, 0);
        assert_eq!(pending.images_missing, 2);
        assert!(t.image_upload_pending);
        assert_eq!(t.image_upload_bytes, 512 * 1024);
        let (drawn, t) = renderer.draw(&frame, &palette).unwrap();
        assert_eq!(drawn.images, 2);
        assert_eq!(drawn.images_missing, 0);
        assert_eq!(t.image_upload_bytes, 512 * 128 * 4);
        assert!(!t.image_upload_pending);
        let (_, t) = renderer.draw(&frame, &palette).unwrap();
        assert_eq!(t.image_upload_bytes, 0);
        assert_eq!(renderer.allocated_image_bytes(), 512 * 384 * 4);
        let mut pixels = [0u8; 64 * 48 * 4];
        renderer.read_rgba(&mut pixels).unwrap();
        for (x, y, want) in [
            (8, 12, [0, 0, 255, 255]),
            (12, 13, [128, 0, 127, 255]),
            (35, 30, [128, 128, 127, 255]),
            (17, 12, [0, 255, 0, 255]),
            (22, 13, [255, 255, 255, 255]),
            (38, 22, [128, 128, 127, 255]),
            (24, 24, [192, 64, 63, 255]),
        ] {
            let at = ((47 - y) * 64 + x) * 4;
            let got = &pixels[at..at + 4];
            assert!(
                got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1),
                "{x},{y}: {got:?} != {want:?}"
            );
        }
    }

    const THUMBNAIL: ImageKey = ImageKey(1);
    const FULL_IMAGE: ImageKey = ImageKey(65);
    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const WHITE: [u8; 4] = [255; 4];
    const CLEAR: [u8; 4] = [0, 0, 0, 255];
    const PREVIEW: Rect = Rect::new(8.0, 8.0, 48.0, 32.0);
    const EXTRA: Rect = Rect::new(1.0, 1.0, 4.0, 4.0);

    fn draw_images(frame: &mut Frame, images: impl IntoIterator<Item = ImageDraw>) {
        let slot = frame.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        for image in images {
            frame.image(image, slot);
        }
    }

    fn preview_frame() -> Frame {
        let mut frame = Frame::new();
        frame.begin(Size::new(64.0, 48.0), Scale(1.0), Rgba::hex(0x0000_00ff));
        frame
    }

    fn warm_thumbnail_cache() -> (RetainedGl, ImageStore) {
        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), 256);
        let store = ImageStore::new();
        let mut renderer = RetainedGl::new(blocks, arena, Atlas::default(), 64, 48)
            .unwrap()
            .with_images(store.clone());
        // Warm the oldest texture first, then fill the 64-entry cache.
        for key in (1..=64).map(ImageKey) {
            let color = if key == THUMBNAIL { RED } else { WHITE };
            store.insert_rgba(key, 1, 1, color.to_vec()).unwrap();
            let mut frame = preview_frame();
            draw_images(&mut frame, [ImageDraw::new(PREVIEW, key)]);
            let (_, t) = renderer.draw(&frame, &Palette::default()).unwrap();
            assert_eq!(t.image_upload_bytes, 4);
        }
        assert_eq!(renderer.allocated_image_bytes(), 64 * 4);
        store
            .insert_rgba(FULL_IMAGE, 512, 384, GREEN.repeat(512 * 384))
            .unwrap();
        (renderer, store)
    }

    fn preview_pixel(renderer: &RetainedGl) -> [u8; 4] {
        let mut pixels = [0; 64 * 48 * 4];
        renderer.read_rgba(&mut pixels).unwrap();
        pixels.as_chunks::<4>().0[24 * 64 + 32]
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn sliced_upload_preserves_thumbnail_across_layers() {
        for earlier_cold_draw in [true, false] {
            let (mut renderer, store) = warm_thumbnail_cache();
            let mut frame = preview_frame();
            if earlier_cold_draw {
                let key = ImageKey(66);
                store.insert_rgba(key, 1, 1, RED.to_vec()).unwrap();
                draw_images(&mut frame, [ImageDraw::new(EXTRA, key)]);
                frame.layer();
            }
            draw_images(
                &mut frame,
                [ImageDraw::new(PREVIEW, FULL_IMAGE).fallback(THUMBNAIL)],
            );
            let palette = Palette::default();
            let (_, first) = renderer.draw(&frame, &palette).unwrap();
            let first_pixel = preview_pixel(&renderer);
            let (_, next) = renderer.draw(&frame, &palette).unwrap();
            let next_pixel = preview_pixel(&renderer);

            // The earlier draw uses four bytes, leaving room for one fewer row.
            let extra_row = usize::from(earlier_cold_draw) * 512 * 4;
            let extra_bytes = usize::from(earlier_cold_draw) * 4;
            assert_eq!(
                first.image_upload_bytes,
                512 * 1024 - extra_row + extra_bytes
            );
            assert_eq!(next.image_upload_bytes, 256 * 1024 + extra_row);
            assert!(first.image_upload_pending);
            assert!(!next.image_upload_pending);
            assert_eq!(
                [first_pixel, next_pixel],
                [RED, GREEN],
                "earlier cold draw: {earlier_cold_draw}"
            );
        }
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn sliced_upload_waits_for_an_evictable_slot_without_retrying() {
        let (mut renderer, _) = warm_thumbnail_cache();
        let frame = |first_visible| {
            let mut frame = preview_frame();
            draw_images(
                &mut frame,
                (first_visible..=64).map(|n| ImageDraw::new(EXTRA, ImageKey(n))),
            );
            draw_images(
                &mut frame,
                [ImageDraw::new(PREVIEW, FULL_IMAGE).fallback(THUMBNAIL)],
            );
            frame
        };
        let palette = Palette::default();
        let (_, blocked) = renderer.draw(&frame(2), &palette).unwrap();
        assert_eq!(blocked.image_upload_bytes, 0);
        assert!(!blocked.image_upload_pending);
        assert_eq!(preview_pixel(&renderer), RED);

        let frame = frame(3);
        for (bytes, pending, pixel) in [(512 * 1024, true, RED), (256 * 1024, false, GREEN)] {
            let (_, t) = renderer.draw(&frame, &palette).unwrap();
            assert_eq!(t.image_upload_bytes, bytes);
            assert_eq!(t.image_upload_pending, pending);
            assert_eq!(preview_pixel(&renderer), pixel);
        }
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn only_current_needed_thumbnail_is_protected() {
        for primary_ready in [false, true] {
            let (mut renderer, store) = warm_thumbnail_cache();
            let mut frame = preview_frame();
            let fillers = (2..=64).map(|n| ImageDraw::new(EXTRA, ImageKey(n)));
            if primary_ready {
                draw_images(&mut frame, fillers.skip(1));
                draw_images(
                    &mut frame,
                    [ImageDraw::new(PREVIEW, ImageKey(2)).fallback(THUMBNAIL)],
                );
                draw_images(&mut frame, [ImageDraw::new(EXTRA, FULL_IMAGE)]);
            } else {
                // the old texture remains resident but no longer resolves under this key
                store
                    .insert_rgba(THUMBNAIL, 1, 1, vec![0, 0, 255, 255])
                    .unwrap();
                draw_images(&mut frame, fillers);
                draw_images(
                    &mut frame,
                    [ImageDraw::new(PREVIEW, FULL_IMAGE).fallback(THUMBNAIL)],
                );
            }
            let (_, t) = renderer.draw(&frame, &Palette::default()).unwrap();
            assert_eq!(
                t.image_upload_bytes,
                512 * 1024,
                "the obsolete thumbnail is the only evictable texture"
            );
            assert_eq!(
                preview_pixel(&renderer),
                if primary_ready { WHITE } else { CLEAR }
            );
        }
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn unused_thumbnail_remains_evictable_in_the_store() {
        use crate::image::{Budgets, ImageState, Pixels};

        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), 256);
        let store = ImageStore::new();
        let mut renderer = RetainedGl::new(blocks, arena, Atlas::default(), 64, 48)
            .unwrap()
            .with_images(store.clone());
        store.request(THUMBNAIL, |_| Pixels::from_straight(1, 1, RED.to_vec()));
        assert!(store.wait_idle(Duration::from_secs(10)));
        store.insert_rgba(FULL_IMAGE, 1, 1, GREEN.to_vec()).unwrap();

        let palette = Palette::default();
        let mut frame = preview_frame();
        draw_images(&mut frame, [ImageDraw::new(PREVIEW, THUMBNAIL)]);
        renderer.draw(&frame, &palette).unwrap();
        assert_eq!(preview_pixel(&renderer), RED);
        renderer.draw(&preview_frame(), &palette).unwrap();

        let mut frame = preview_frame();
        draw_images(
            &mut frame,
            [ImageDraw::new(PREVIEW, FULL_IMAGE).fallback(THUMBNAIL)],
        );
        renderer.draw(&frame, &palette).unwrap();
        assert_eq!(preview_pixel(&renderer), GREEN);
        store.set_budgets(Budgets {
            textures: 4,
            ..Budgets::default()
        });
        assert!(
            !matches!(store.peek(THUMBNAIL), ImageState::Ready(_)),
            "an unused fallback must not gain store recency from the prepass"
        );
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn mixed_atlas_pages_grow_without_reuploading_or_losing_old_pixels() {
        use crate::atlas::GlyphKey;
        let atlas = Atlas::with_page_limit(8, 3);
        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), crate::arena::DEFAULT_BLOCK_CAPACITY);
        let mut renderer = RetainedGl::new(blocks, arena, atlas.clone(), 48, 16).unwrap();
        let mask = |id, coverage| {
            atlas.glyph(
                GlyphKey {
                    font: crate::text::FontId(0),
                    glyph: id,
                    size_q: 32,
                    subpixel: 0,
                },
                &mut |b| {
                    b.width = 8;
                    b.height = 8;
                    b.data.resize(64, coverage);
                },
            )
        };
        let raw_color = |red, green, blue, alpha| [red, green, blue, alpha].repeat(64);
        let a = mask(1, 255);
        let red = atlas.image(8, 8, &raw_color(128, 0, 0, 128));
        let mut frame = Frame::new();
        let fg: crate::color::Paint = Rgba::hex(0xffff_ffff).into();
        let black = Rgba::hex(0x0000_00ff);
        let size = Size::new(48.0, 16.0);
        frame.begin(size, Scale(1.0), black);
        let slot = frame.slot(Slot::new(Point::default(), Rect::default(), 1.0));
        frame.mid(Instance::glyph(Rect::new(0.0, 0.0, 8.0, 8.0), a, fg), slot);
        frame.mid(
            Instance::image_glyph(Rect::new(8.0, 0.0, 8.0, 8.0), red, fg).color_bitmap(),
            slot,
        );
        let palette = Palette::default();
        let (_, t) = renderer.draw(&frame, &palette).unwrap();
        assert_eq!(t.atlas_bytes, 320);
        assert_eq!(renderer.glyph_pages.bytes(), 320);

        // Interleaved global page IDs, with independent array growth.
        let b = mask(2, 128);
        let blue = atlas.image(8, 8, &raw_color(0, 0, 255, 255));
        let green = atlas.image(8, 8, &raw_color(0, 255, 0, 255));
        frame.mid(Instance::glyph(Rect::new(16.0, 0.0, 8.0, 8.0), b, fg), slot);
        frame.mid(
            Instance::image_glyph(Rect::new(24.0, 0.0, 8.0, 8.0), blue, fg).color_bitmap(),
            slot,
        );
        frame.mid(
            Instance::image_glyph(Rect::new(32.0, 0.0, 16.0, 12.0), green, fg).color_bitmap(),
            slot,
        );
        let (_, t) = renderer.draw(&frame, &palette).unwrap();
        assert_eq!(t.atlas_bytes, 576);
        assert_eq!(renderer.glyph_pages.bytes(), 64 * (2 + 4 * 4));
        let (_, t) = renderer.draw(&frame, &palette).unwrap();
        assert_eq!(t.atlas_bytes, 0);

        let mut pixels = [0; 48 * 16 * 4];
        renderer.read_rgba(&mut pixels).unwrap();
        for (x, wanted) in [
            (3, [255, 255, 255, 255]),
            (11, [128, 0, 0, 255]),
            (19, [128, 128, 128, 255]),
            (27, [0, 0, 255, 255]),
            (45, [0, 255, 0, 255]),
        ] {
            let at = (12 * 48 + x) * 4;
            assert_eq!(&pixels[at..at + 4], &wanted, "x={x}");
        }
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn draw_clock_uses_only_retired_slots() {
        let atlas = Atlas::default();
        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), crate::arena::DEFAULT_BLOCK_CAPACITY);
        let mut renderer = RetainedGl::new(blocks, arena, atlas, 64, 48).unwrap();
        renderer.enable_draw_clock().unwrap();
        let mut frame = Frame::new();
        frame.begin(Size::new(64., 48.), Scale(1.), Rgba::hex(0xeeee_eeff));
        let palette = Palette::default();
        let result = (0..2)
            .map(|_| renderer.try_draw(&frame, &palette).unwrap().is_some())
            .collect::<Vec<_>>();
        assert_eq!(result, [true, true]);
        assert!(renderer.try_draw(&frame, &palette).unwrap().is_none());
        let finished = renderer.finish_pending().unwrap();
        assert!(
            finished
                .iter()
                .all(|p| p.is_some_and(|x| x.draw_clock_ns.is_some()))
        );
        assert!(finished[0].unwrap().serial < finished[1].unwrap().serial);
        renderer.try_draw(&frame, &palette).unwrap().unwrap();
        assert!(
            renderer.finish_pending().unwrap()[0]
                .unwrap()
                .draw_clock_ns
                .is_some()
        );
    }

    #[test]
    #[ignore = "requires an EGL surfaceless OpenGL 4.3 adapter"]
    fn worker_fence_retires_the_draw_without_a_context_barrier() {
        let atlas = Atlas::default();
        let blocks = Arc::new(RetainedBlocks::default());
        let arena = Arena::new(blocks.clone(), crate::arena::DEFAULT_BLOCK_CAPACITY);
        let mut renderer = RetainedGl::new(blocks, arena, atlas, 64, 48).unwrap();
        renderer.enable_draw_clock().unwrap();
        let mut frame = Frame::new();
        frame.begin(Size::new(64., 48.), Scale(1.), Rgba::hex(0x573d_25ff));
        renderer
            .try_draw(&frame, &Palette::default())
            .unwrap()
            .unwrap();
        let result = renderer.wait_worker_fence().unwrap();
        assert_eq!(renderer.in_flight(), 0);
        assert!(result.draw_clock_ns.is_some());
        let mut pixels = [0u8; 64 * 48 * 4];
        renderer.read_rgba(&mut pixels).unwrap();
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| *px == [0x57, 0x3d, 0x25, 0xff])
        );
    }
}
