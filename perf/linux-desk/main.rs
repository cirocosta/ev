//! Standalone ABI probe; imports the checkout's production Instance unchanged.
//! A placeholder GlyphSlot is needed to compile the ABI methods; no atlas
//! glyphs are rendered by this probe.
#![allow(dead_code)]
#[path = "../../crates/ev-draw/src/color.rs"]
mod color;
#[path = "../../crates/ev-draw/src/geom.rs"]
mod geom;
#[path = "../../crates/ev-draw/src/instance.rs"]
mod instance;
mod atlas {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct GlyphSlot(pub u32);
}

use color::{Paint, Rgba};
use geom::Rect;
use instance::Instance;
use std::{ffi::c_char, io::Write as _, time::Instant};

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

struct Counted;
static COUNT: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// Count only allocations via Rust's allocator on the scored path. OpenGL
// driver allocations pass through its own allocator and are not measured.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT.load(Relaxed) {
            ALLOCATIONS.fetch_add(1, Relaxed);
        }
        // SAFETY: preserve the caller's System allocator contract unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNT.load(Relaxed) {
            ALLOCATIONS.fetch_add(1, Relaxed);
        }
        // SAFETY: preserve the caller's System allocator contract unchanged.
        unsafe { System.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: preserve the caller's System allocator contract unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

const W: i32 = 640;
const H: i32 = 400;
const SAMPLES: usize = 240;

unsafe extern "C" {
    fn probe_open(w: i32, h: i32, vertex: *const c_char, fragment: *const c_char) -> i32;
    fn probe_upload(data: *const Instance, count: i32);
    fn probe_palette(data: *const [f32; 4]);
    fn probe_draw(count: i32);
    fn probe_sync() -> i32;
    fn probe_read(w: i32, h: i32, data: *mut u8);
    fn probe_close();
    fn probe_peak_rss_kib() -> std::ffi::c_long;
}

struct Probe;
impl Drop for Probe {
    fn drop(&mut self) {
        // SAFETY: drop runs once, on the EGL context's owning thread.
        unsafe { probe_close() };
    }
}

fn assert_pixel(pixels: &[u8], x: i32, y: i32, expected: [u8; 4], tolerance: u8) {
    let pos = ((H - 1 - y) * W + x) as usize * 4;
    let got = &pixels[pos..pos + 4];
    assert!(
        got.iter().zip(expected).all(|(g, e)| g.abs_diff(e) <= tolerance),
        "({x},{y}) expected {expected:?}, got {got:?}"
    );
}

fn main() -> std::io::Result<()> {
    let path = std::env::args_os().nth(1).expect("supply output PPM path");
    let vs = concat!(include_str!("shapes.vert"), "\0");
    let fs = concat!(include_str!("shapes.frag"), "\0");
    // SAFETY: both shaders are static NUL-terminated strings.
    assert_eq!(unsafe { probe_open(W, H, vs.as_ptr().cast(), fs.as_ptr().cast()) }, 1);
    let _probe = Probe;

    let quad = |x, y, w, h, rgba| Instance::quad(Rect { x, y, w, h }, rgba);
    let mut instances = Vec::with_capacity(1000);
    instances.push(quad(0., 0., 640., 400., Rgba::hex(0x171a20ff).into()));
    instances.push(quad(20., 20., 600., 360., Paint::indexed(3))
        .radius(12.).border(3., Rgba::hex(0x7098eeff).into()));
    instances.push(quad(50., 50., 20., 20., Rgba::hex(0xff0000ff).into()));
    instances.push(quad(60., 60., 20., 20., Rgba::hex(0x0000ff80).into()));
    for y in 0..35 {
        for x in 0..27 {
            let at = x * 18;
            let ty = y * 8;
            instances.push(quad(100. + at as f32, 70. + ty as f32, 12., 4.,
                Paint::indexed(if (x + y) % 5 == 0 { 5 } else { 4 })));
        }
    }
    let len = i32::try_from(instances.len()).unwrap();
    let mut palette = [[0.0; 4]; 256];
    palette[3] = [0.16, 0.20, 0.26, 1.];
    palette[4] = [0.38, 0.45, 0.55, 1.];
    palette[5] = [0.47, 0.72, 0.98, 1.];
    // SAFETY: upload reads len consecutive, initialized 32-byte instances;
    // the palette ABI reads a complete 256 x vec4 float table.
    unsafe { probe_upload(instances.as_ptr(), len); probe_palette(palette.as_ptr()); }
    let draw = || {
        // SAFETY: the owning EGL context is current; the buffer holds len ABI records.
        unsafe { probe_draw(len); assert_eq!(probe_sync(), 1); }
    };
    let mut pixels = vec![0; (W * H * 4) as usize];
    let read = |dst: &mut [u8]| {
        assert_eq!(dst.len(), (W * H * 4) as usize);
        // SAFETY: the mutable slice has exactly W * H * RGBA8 bytes.
        unsafe { probe_read(W, H, dst.as_mut_ptr()); assert_eq!(probe_sync(), 1); }
    };
    draw();
    read(&mut pixels);
    assert_pixel(&pixels, 4, 4, [23, 26, 32, 255], 0);
    assert_pixel(&pixels, 20, 20, [23, 26, 32, 255], 0);
    assert_pixel(&pixels, 30, 30, [41, 51, 66, 255], 1);
    assert_pixel(&pixels, 310, 21, [112, 152, 238, 255], 0);
    assert_pixel(&pixels, 55, 55, [255, 0, 0, 255], 0);
    assert_pixel(&pixels, 65, 65, [127, 0, 128, 255], 1);
    assert_pixel(&pixels, 102, 71, [120, 184, 250, 255], 1);
    palette[3] = [0.8, 0.8, 0.8, 1.];
    // SAFETY: palette still holds 256 initialized float quads. No vertex data is uploaded.
    unsafe { probe_palette(palette.as_ptr()); }
    draw();
    read(&mut pixels);
    assert_pixel(&pixels, 30, 30, [204, 204, 204, 255], 0);
    assert_pixel(&pixels, 65, 65, [127, 0, 128, 255], 1);
    palette[3] = [0.16, 0.20, 0.26, 1.];
    // SAFETY: same full fixed table as above.
    unsafe { probe_palette(palette.as_ptr()); }

    for _ in 0..16 { draw(); }
    let mut samples = [0u128; SAMPLES];
    COUNT.store(true, Relaxed);
    for sample in &mut samples {
        let start = Instant::now();
        draw();
        *sample = start.elapsed().as_micros();
    }
    COUNT.store(false, Relaxed);
    let allocations = ALLOCATIONS.load(Relaxed);
    assert_eq!(allocations, 0, "warm Rust allocation regression");
    samples.sort_unstable();
    let p = |n: usize| samples[(SAMPLES * n).div_ceil(100) - 1];
    println!("{} instances; {} samples; draw + glFinish, us: p50={} p95={} p99={} max={}",
        len, SAMPLES, p(50), p(95), p(99), p(100));
    println!("warm Rust allocations/reallocations={allocations}; Mesa allocations were not counted");
    println!("nine pixel assertions passed, including palette-only update; no compositor or screen");
    read(&mut pixels);
    let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
    writeln!(file, "P6\n{W} {H}\n255")?;
    for row in pixels.chunks_exact(W as usize * 4).rev() {
        for pixel in row.chunks_exact(4) {
            file.write_all(&pixel[..3])?;
        }
    }
    // SAFETY: this reads process-local accounting and takes no arguments.
    let peak_rss = unsafe { probe_peak_rss_kib() };
    println!("process peak RSS={peak_rss} KiB (including driver)");
    file.flush()
}
