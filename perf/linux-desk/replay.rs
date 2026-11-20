//! Plays one opt-in diagnostic packet produced by the actual Desk Driver.
//! This proves pixels and fixed-scene GPU headroom, not native presentation.
use std::ffi::{c_char, c_void};
use std::io::Write;

mod replay_packet;
use replay_packet::Packet;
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

fn main() -> std::io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [input, output] = args.as_slice() else {
        return Err(std::io::Error::other("usage: replay frame.evgl output.ppm"));
    };
    let packet = Packet::load(input)?;
    let (w, h, side, rows) = (packet.w, packet.h, packet.side, packet.count());
    let vs = concat!(include_str!("replay.vert"), "\0");
    let fs = concat!(include_str!("replay.frag"), "\0");
    // SAFETY: both strings are static and NUL-terminated. Sizes were bounded.
    assert_eq!(
        unsafe { probe_open(w, h, vs.as_ptr().cast(), fs.as_ptr().cast()) },
        1
    );
    let _context = Context;

    // SAFETY: checked packet length, complete palette, and current GL context.
    unsafe {
        assert_eq!(
            probe_replay(
                packet.rows().as_ptr().cast(),
                rows,
                side,
                packet.mask().as_ptr().cast(),
                packet.scale,
                packet.clear.as_ptr(),
            ),
            1
        );
        probe_palette(packet.palette.as_ptr());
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
