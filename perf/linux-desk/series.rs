//! Compare full uploads and precomputed retained deltas over changing real
//! Desk frames. Local diagnostic only; timings end at GL completion.
use std::ffi::{c_char, c_void};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::ops::Range;
use std::path::Path;
use std::time::Instant;

mod replay_packet;
use replay_packet::{Packet, STRIDE};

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
    fn probe_reserve_rows(count: i32);
    fn probe_update_rows(start: i32, count: i32, data: *const c_void);
    fn probe_update_mask(x: i32, y: i32, w: i32, h: i32, stride: i32, data: *const c_void);
    fn probe_draw(count: i32);
    fn probe_sync() -> i32;
    fn probe_read(w: i32, h: i32, out: *mut u8);
    fn probe_close();
    fn probe_peak_rss_kib() -> std::ffi::c_long;
}

struct Context;
impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the only current context is owned by this thread.
        unsafe { probe_close() };
    }
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

struct Plan {
    runs: Vec<Range<usize>>,
    mask: Option<Rect>,
}

fn plan(previous: &Packet, current: &Packet) -> Plan {
    let old = previous.rows();
    let new = current.rows();
    let mut runs: Vec<Range<usize>> = Vec::new();
    let mut begin = None;
    for (i, chunk) in new.chunks_exact(STRIDE).enumerate() {
        let at = i * STRIDE;
        let changed = old.get(at..at + STRIDE) != Some(chunk);
        if changed && begin.is_none() {
            begin = Some(i);
        } else if !changed && let Some(start) = begin.take() {
            if runs.last().is_some_and(|r| start - r.end <= 3) {
                runs.last_mut().unwrap().end = i;
            } else {
                runs.push(start..i);
            }
        }
    }
    if let Some(start) = begin {
        let end = new.len() / STRIDE;
        if runs.last().is_some_and(|r| start - r.end <= 3) {
            runs.last_mut().unwrap().end = end;
        } else {
            runs.push(start..end);
        }
    }
    if runs.len() > 16 {
        runs.clear();
        runs.push(0..new.len() / STRIDE);
    }

    let side = current.side as usize;
    let (mut x0, mut y0, mut x1, mut y1) = (side, side, 0, 0);
    for (y, (a, b)) in previous
        .mask()
        .chunks_exact(side)
        .zip(current.mask().chunks_exact(side))
        .enumerate()
    {
        if a == b {
            continue;
        }
        let before = a.iter().zip(b).position(|(a, b)| a != b).unwrap();
        let after = a.iter().zip(b).rposition(|(a, b)| a != b).unwrap();
        (x0, y0, x1, y1) = (x0.min(before), y0.min(y), x1.max(after + 1), y + 1);
    }
    let mask = (y0 < y1).then(|| Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    });
    Plan { runs, mask }
}

fn upload(frame: &Packet, reuse: Option<&Plan>) -> (usize, usize) {
    let mut record_bytes = 0;
    let rows = frame.rows();
    if let Some(plan) = reuse {
        for run in &plan.runs {
            let at = run.start * STRIDE;
            // SAFETY: the plan was created from these rows; buffer capacity
            // includes max(whole frame record count) across the tape.
            unsafe {
                probe_update_rows(
                    run.start as i32,
                    run.len() as i32,
                    rows[at..].as_ptr().cast(),
                );
            }
            record_bytes += run.len() * STRIDE;
        }
    } else {
        // SAFETY: the buffer has capacity for this entire packet's records.
        unsafe {
            probe_update_rows(0, frame.count(), rows.as_ptr().cast());
        }
        record_bytes = rows.len();
    }
    let side = frame.side as usize;
    let full = Rect {
        x: 0,
        y: 0,
        w: side,
        h: side,
    };
    let mask = reuse.map_or(Some(full), |plan| plan.mask);
    let mut mask_bytes = 0;
    if let Some(Rect { x, y, w, h }) = mask {
        // SAFETY: bounded rectangle within side² bytes, with side source stride.
        unsafe {
            probe_update_mask(
                x as i32,
                y as i32,
                w as i32,
                h as i32,
                frame.side,
                frame.mask()[y * side + x..].as_ptr().cast(),
            );
        }
        mask_bytes = w * h;
    }
    (record_bytes, mask_bytes)
}

fn digest(frame: &Packet, pixels: &mut [u8]) -> u64 {
    // SAFETY: caller reuses a full w*h*4-byte RGBA buffer.
    unsafe {
        probe_read(frame.w, frame.h, pixels.as_mut_ptr());
        assert_eq!(probe_sync(), 1);
    }
    let mut h = DefaultHasher::new();
    pixels.hash(&mut h);
    h.finish()
}

fn run(
    frames: &[Packet],
    plans: Option<&[Plan]>,
    mut verify: Option<&mut [u8]>,
    mut outputs: Option<(&mut Vec<u128>, &mut Vec<u128>)>,
) -> (usize, usize, Vec<u64>) {
    let mut bytes = (0, 0);
    let mut digests = Vec::with_capacity(verify.as_ref().map_or(0, |_| frames.len() - 1));
    upload(&frames[0], None);
    // SAFETY: GL context and valid uploaded records.
    unsafe {
        probe_draw(frames[0].count());
        assert_eq!(probe_sync(), 1);
    }
    for (n, frame) in frames[1..].iter().enumerate() {
        let start = Instant::now();
        let (record, mask) = upload(frame, plans.map(|plans| &plans[n]));
        // SAFETY: this upload initialized all needed records with the proper mask.
        unsafe {
            probe_draw(frame.count());
        }
        let issued = start.elapsed().as_micros();
        // SAFETY: fixed diagnostic wait for attribution; no reads during scoring.
        unsafe {
            assert_eq!(probe_sync(), 1);
        }
        let completed = start.elapsed().as_micros();
        if let Some((issue, done)) = &mut outputs {
            issue.push(issued);
            done.push(completed);
        }
        bytes.0 += record;
        bytes.1 += mask;
        if let Some(pixels) = &mut verify {
            digests.push(digest(frame, pixels));
        }
    }
    (bytes.0, bytes.1, digests)
}

fn summarize(name: &str, samples: &mut [u128]) {
    samples.sort_unstable();
    let p = |rank: usize| samples[(samples.len() * rank).div_ceil(100) - 1];
    println!(
        "{name} us n={} p50={} p95={} p99={} max={}",
        samples.len(),
        p(50),
        p(95),
        p(99),
        p(100)
    );
}

fn main() -> io::Result<()> {
    let directory = std::env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("usage: series DIR"))?;
    let directory = Path::new(&directory);
    // Exactly the 24 gestures in the generator. Bundle limit guards memory
    // even if packets were not produced by the expected diagnostic.
    let paths: Vec<_> = (0..=24)
        .map(|n| directory.join(format!("{n:03}.evgl")))
        .collect();
    let total: u64 = paths.iter().try_fold(0u64, |n, p| {
        Ok::<_, io::Error>(n.saturating_add(p.metadata()?.len()))
    })?;
    if total > 160 * 1024 * 1024 {
        return Err(io::Error::other("series exceeds 160 MiB"));
    }
    let frames: Vec<_> = paths.iter().map(Packet::load).collect::<io::Result<_>>()?;
    let first = &frames[0];
    for f in &frames {
        if f.w != first.w
            || f.h != first.h
            || f.side != first.side
            || f.scale != first.scale
            || f.clear != first.clear
            || f.palette != first.palette
        {
            return Err(io::Error::other(
                "series changes output metrics, atlas size or palette",
            ));
        }
    }
    let start = Instant::now();
    let mut planning = Vec::with_capacity(24);
    let plans: Vec<_> = frames
        .windows(2)
        .map(|pair| {
            let step = Instant::now();
            let p = plan(&pair[0], &pair[1]);
            planning.push(step.elapsed().as_micros());
            p
        })
        .collect();
    let plan_time = start.elapsed().as_micros();
    let vs = concat!(include_str!("replay.vert"), "\0");
    let fs = concat!(include_str!("replay.frag"), "\0");
    // SAFETY: static shader bytes and validated dimensions/records.
    assert_eq!(
        unsafe { probe_open(first.w, first.h, vs.as_ptr().cast(), fs.as_ptr().cast()) },
        1
    );
    let _context = Context;
    unsafe {
        assert_eq!(
            probe_replay(
                first.rows().as_ptr().cast(),
                first.count(),
                first.side,
                first.mask().as_ptr().cast(),
                first.scale,
                first.clear.as_ptr()
            ),
            1
        );
        probe_reserve_rows(frames.iter().map(Packet::count).max().unwrap());
        probe_palette(first.palette.as_ptr());
    }
    let mut pixels = vec![0; first.w as usize * first.h as usize * 4];
    let (full_records, full_mask, full) = run(&frames, None, Some(&mut pixels), None);
    let (reuse_records, reuse_mask, reuse) = run(&frames, Some(&plans), Some(&mut pixels), None);
    assert_eq!(
        full, reuse,
        "full and retained per-frame RGBA digests agree"
    );
    assert_eq!(
        full.windows(2).filter(|pair| pair[0] != pair[1]).count(),
        23,
        "24 distinct consecutive rendered frames"
    );
    drop(pixels);

    const TRIALS: usize = 8;
    let mut issue = [
        Vec::with_capacity(TRIALS * 24),
        Vec::with_capacity(TRIALS * 24),
    ];
    let mut done = [
        Vec::with_capacity(TRIALS * 24),
        Vec::with_capacity(TRIALS * 24),
    ];
    for trial in 0..TRIALS {
        for mode in [trial % 2, 1 - trial % 2] {
            run(
                &frames,
                (mode == 1).then_some(&plans),
                None,
                Some((&mut issue[mode], &mut done[mode])),
            );
        }
    }
    println!("actual Desk wheel series, 24 changing frames; per-frame RGBA digests matched");
    println!(
        "record bytes full={full_records} retained={reuse_records}; atlas bytes full={full_mask} retained={reuse_mask}"
    );
    println!("unscored packet-diff planning total={plan_time} us; disk I/O excluded");
    summarize("packet diff per transition", &mut planning);
    summarize("full issue", &mut issue[0]);
    summarize("retained issue", &mut issue[1]);
    summarize("full GL complete", &mut done[0]);
    summarize("retained GL complete", &mut done[1]);
    // SAFETY: simple process-local operating system accounting.
    println!(
        "peak RSS={} KiB includes all {total} bytes of loaded packets; no compositor",
        unsafe { probe_peak_rss_kib() }
    );
    Ok(())
}
