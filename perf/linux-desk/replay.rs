//! Plays one opt-in diagnostic packet produced by the actual Desk Driver.
//! This proves pixels and fixed-scene GPU headroom, not native presentation.
use std::ffi::{c_char, c_void};
use std::io::{Read, Write};
use std::time::Instant;

unsafe extern "C" {
    fn probe_open(w: i32, h: i32, vertex: *const c_char, fragment: *const c_char) -> i32;
    fn probe_replay(
        rows: *const c_void,
        count: i32,
        side: i32,
        mask: *const c_void,
        scale: f32,
        clear: *const f32,
    ) -> i32;
    fn probe_palette(data: *const [f32; 4]);
    fn probe_draw(count: i32);
    fn probe_sync() -> i32;
    fn probe_read(w: i32, h: i32, data: *mut u8);
    fn probe_close();
    fn probe_peak_rss_kib() -> std::ffi::c_long;
}

struct Context;
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the only context is current and dropped on its owning thread.
        unsafe { probe_close() };
    }
}

fn rgba(word: u32) -> [f32; 4] {
    word.to_le_bytes().map(|byte| f32::from(byte) / 255.0)
}

fn main() -> std::io::Result<()> {
    const HEAD: usize = 32 + 256 * 4;
    const MAX_PACKET: u64 = 48 * 1024 * 1024;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [input, output] = args.as_slice() else {
        return Err(std::io::Error::other("usage: replay frame.evgl output.ppm"));
    };
    let mut bytes = Vec::new();
    std::fs::File::open(input)?
        .take(MAX_PACKET + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() < HEAD || bytes.len() as u64 > MAX_PACKET || &bytes[..8] != b"EVGL0001" {
        return Err(std::io::Error::other("invalid packet header/size"));
    }
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let [w, h, side, rows] = [word(8), word(12), word(16), word(20)];
    let scale = f32::from_bits(word(24));
    if [w, h, side].into_iter().any(|n| !(1..=4096).contains(&n))
        || !(1..=200_000).contains(&rows)
        || !scale.is_finite()
        || !(0.5..=4.0).contains(&scale)
    {
        return Err(std::io::Error::other("packet exceeds probe limits"));
    }
    let mask_end = HEAD + side as usize * side as usize;
    if bytes.len() != mask_end + rows as usize * 80 {
        return Err(std::io::Error::other("invalid packet length"));
    }
    for row in bytes[mask_end..].chunks_exact(80) {
        let xywh = |i: usize| u32::from_le_bytes(row[i..i + 4].try_into().unwrap());
        let (x, y, w, h) = (xywh(64), xywh(68), xywh(72), xywh(76));
        if x.saturating_add(w) > side || y.saturating_add(h) > side {
            return Err(std::io::Error::other("invalid atlas bounds"));
        }
    }
    let vs = concat!(include_str!("replay.vert"), "\0");
    let fs = concat!(include_str!("replay.frag"), "\0");
    let (w, h, side, rows) = (w as i32, h as i32, side as i32, rows as i32);
    // SAFETY: both strings are static and NUL-terminated. Sizes were bounded.
    assert_eq!(
        unsafe { probe_open(w, h, vs.as_ptr().cast(), fs.as_ptr().cast()) },
        1
    );
    let _context = Context;
    let palette: [[f32; 4]; 256] = std::array::from_fn(|i| rgba(word(32 + i * 4)));
    let clear = rgba(word(28));
    // SAFETY: checked packet length, complete palette, and current GL context.
    unsafe {
        assert_eq!(
            probe_replay(
                bytes[mask_end..].as_ptr().cast(),
                rows,
                side,
                bytes[HEAD..mask_end].as_ptr().cast(),
                scale,
                clear.as_ptr(),
            ),
            1
        );
        probe_palette(palette.as_ptr());
    }
    let draw = || {
        // SAFETY: upload put all rows in the current thread's GL buffer.
        unsafe {
            probe_draw(rows);
            assert_eq!(probe_sync(), 1);
        }
    };
    for _ in 0..16 {
        draw();
    }
    let mut samples = [0u128; 240];
    for t in &mut samples {
        let start = Instant::now();
        draw();
        *t = start.elapsed().as_micros();
    }
    samples.sort_unstable();
    let p = |rank: usize| samples[(samples.len() * rank).div_ceil(100) - 1];
    println!(
        "actual fixed Desk scene, {w}×{h}, {rows} instances; software draw+finish us p50={} p95={} p99={} max={}",
        p(50),
        p(95),
        p(99),
        p(100)
    );
    let mut pixels = vec![0; w as usize * h as usize * 4];
    // SAFETY: the writable slice is w*h*4 RGBA8 bytes.
    unsafe {
        probe_read(w, h, pixels.as_mut_ptr());
        assert_eq!(probe_sync(), 1);
    }
    let mut ppm = std::io::BufWriter::new(std::fs::File::create(output)?);
    writeln!(ppm, "P6\n{w} {h}\n255")?;
    for row in pixels.chunks_exact(w as usize * 4).rev() {
        for rgba in row.chunks_exact(4) {
            ppm.write_all(&rgba[..3])?;
        }
    }
    // SAFETY: read process-local accounting.
    println!("peak RSS={} KiB (includes driver); no compositor", unsafe {
        probe_peak_rss_kib()
    });
    ppm.flush()
}
