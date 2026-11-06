//! Bounded scoped recording for the `record` tool: one held child whose
//! duration cap is the only terminator. The recorder never signals its child
//! (see [`Recorder::drop`]); the reaper thread owns the child and reaps it at
//! the natural exit.
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Longest recording the tool accepts, in seconds. R5: validation rejects
/// longer requests, it never clamps them to this value.
///
/// The whole synchronous call is bounded by the 30 s `timeout_ms` ceiling
/// with at least 1 s of headroom, and every phase is charged at its worst
/// case:
///
/// ```text
/// bounds query <= BOUNDS_MARGIN_S   = 2 s (the query's own deadline; a
///                slower query fails the call before any recording starts)
/// admission    <= SPAWN_MARGIN_S    = 1 s (on-screen check, recording
///                path, state lock, process-group spawn and reaper thread)
/// recording    =   duration             (the -V cap is the only terminator)
/// finalization <= FINALIZE_MARGIN_S = 2 s (cap overshoot ~0.4 s measured
///                by the fork, reaper poll, envelope file read)
/// total        <= 2 + 1 + 24 + 2 = 29 s <= 30 s ceiling, 1 s headroom
/// ```
///
/// The bounds query runs before the wait deadline starts, so it is charged
/// at the call level instead of inside [`finalize_budget`]; leaving it
/// uncharged let a 25 s request block for ~31 s (R5 reviewer finding).
pub const MAX_DURATION_S: u32 = 24;
pub const BOUNDS_MARGIN_S: u64 = 2;
pub const SPAWN_MARGIN_S: u64 = 1;
pub const FINALIZE_MARGIN_S: u64 = 2;

/// The wait deadline a recording of `duration_s` gets, measured from just
/// after the child spawns: the recording to its cap plus the finalization
/// overshoot, the reaper's poll, and the envelope's file read. A slower
/// finalization is reported honestly, never killed.
pub fn finalize_budget(duration_s: u32) -> Duration {
    Duration::from_secs(u64::from(duration_s) + FINALIZE_MARGIN_S)
}

/// Main display bounds in screen points: the coordinate space
/// `screencapture -R` clamps against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bounds {
    fn parse(output: &str) -> Result<Self, String> {
        let line = output.trim().split(['\n', ';']).next().unwrap_or("");
        let point: Vec<_> = line
            .split(',')
            .filter_map(|n| n.trim().parse().ok())
            .collect();
        let [x, y, width, height] = point.as_slice() else {
            return Err(format!("display bounds query returned {line:?}"));
        };
        Ok(Self {
            x: *x,
            y: *y,
            width: *width,
            height: *height,
        })
    }
}

// A query child holds no captured artifact, so the bounded kill below is
// safe; the recorder child itself is never signaled.
fn bounded_query(mut command: Command, deadline: Instant) -> Result<String, String> {
    use std::os::unix::process::CommandExt;
    command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|e| format!("display query: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "display query stdout unavailable".to_string())?;
    let mut output = String::new();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                stdout
                    .read_to_string(&mut output)
                    .map_err(|e| format!("display query output: {e}"))?;
                if !status.success() {
                    return Err(format!("display query exited unsuccessfully: {status}"));
                }
                return Ok(output);
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                if let Ok(pid) = i32::try_from(child.id()) {
                    let _ = nix::sys::signal::killpg(
                        nix::unistd::Pid::from_raw(pid),
                        nix::sys::signal::Signal::SIGKILL,
                    );
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err("display bounds query timed out".into());
            }
        }
    }
}

/// Reads the main display bounds with a one-shot `swift -e` CoreGraphics
/// read. `unsafe_code` is denied workspace-wide, so there is no direct
/// CoreGraphics FFI; the Xcode command-line tools the AX helper already
/// needs provide `swift`. The query measured ~1 s; callers pass a deadline
/// inside their budget.
pub fn main_display_bounds(deadline: Instant) -> Result<Bounds, String> {
    let mut command = Command::new("/usr/bin/swift");
    command.arg("-e").arg(
        "import CoreGraphics; let b = CGDisplayBounds(CGMainDisplayID()); \
         print(\"\\(b.origin.x),\\(b.origin.y),\\(b.width),\\(b.height)\")",
    );
    Bounds::parse(&bounded_query(command, deadline)?)
        .map_err(|e| format!("display bounds unavailable: {e}"))
}

/// Whether a region sits fully on the main display. `screencapture -R`
/// clamps overflows silently (the policy fork's invalid sample), so the
/// check must reject, not rely on the child.
pub fn region_on_screen(x: i64, y: i64, width: i64, height: i64, bounds: &Bounds) -> bool {
    // screen points stay far inside f64's exact integer range for any
    // coordinate validation admits, so these casts are lossless in practice.
    #[allow(clippy::cast_precision_loss)]
    let (x, y, width, height) = (x as f64, y as f64, width as f64, height as f64);
    x >= bounds.x
        && y >= bounds.y
        && x + width <= bounds.x + bounds.width
        && y + height <= bounds.y + bounds.height
}

/// The recorded child's argv: the annex mechanism, with the cap from the
/// request (`-V` equals the requested duration; nothing is clamped).
pub fn capture_command(
    x: i64,
    y: i64,
    width: i64,
    height: i64,
    cap_s: u32,
    output: &std::path::Path,
) -> Command {
    let mut command = Command::new("/usr/sbin/screencapture");
    // -x: no sound (v1 has no audio track); -v: video; -V: the cap.
    command.args([
        "-x",
        "-v",
        "-V",
        &cap_s.to_string(),
        "-R",
        &format!("{x},{y},{width},{height}"),
    ]);
    command.arg(output);
    command
}

/// A held recorder child. Exactly one instance runs at a time; the
/// extension keeps the latest handle so a double start is rejected and a
/// restart is possible after completion.
#[derive(Clone)]
pub struct Recorder {
    shared: Arc<Shared>,
}

struct Shared {
    running: Mutex<bool>,
    status: Mutex<Option<std::process::ExitStatus>>,
}

impl Shared {
    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        // the reaper thread only writes simple fields; a poisoned lock from
        // a panicking reader must not wedge every later reader.
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Recorder {
    /// Spawns the child in its own process group and parks a reaper thread
    /// that owns it until natural exit.
    pub fn spawn(command: Command) -> Result<Self, String> {
        use std::os::unix::process::CommandExt;
        let mut command = command;
        // the group anchor follows the run_post owned-group precedent. v1
        // never signals, so nothing kills this group; the anchor keeps a
        // future cancel verb able to kill the owned group plus sweep the
        // group-container temp file a SIGTERM leaks (fork residual R2).
        command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command
            .spawn()
            .map_err(|e| format!("spawn recorder: {e}"))?;
        let shared = Arc::new(Shared {
            running: Mutex::new(true),
            status: Mutex::new(None),
        });
        std::thread::Builder::new()
            .name("record-reaper".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || {
                    let mut child = child;
                    // waitid-style reap at natural exit; blocking wait cannot
                    // leave a zombie and never signals the child.
                    let status = child.wait().ok();
                    *Shared::lock(&shared.status) = status;
                    *Shared::lock(&shared.running) = false;
                }
            })
            .map_err(|e| format!("spawn reaper: {e}"))?;
        Ok(Self { shared })
    }

    pub fn is_running(&self) -> bool {
        *Shared::lock(&self.shared.running)
    }

    /// The exit status once the child exits naturally; `None` while running.
    pub fn status(&self) -> Option<std::process::ExitStatus> {
        *Shared::lock(&self.shared.status)
    }

    /// Blocks until the child exits naturally or `deadline` passes. The
    /// deadline never leads to a signal; a timed-out caller reports the
    /// recording still in flight.
    pub fn wait(&self, deadline: Instant) -> Result<(), String> {
        loop {
            if !self.is_running() {
                return match self.status() {
                    Some(status) if status.success() => Ok(()),
                    Some(status) => Err(format!("native recorder exited unsuccessfully: {status}")),
                    None => Err("recorder status unavailable".into()),
                };
            }
            if Instant::now() >= deadline {
                return Err("recording still finalizing".into());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // Deliberately empty: the policy fork proved `screencapture -v`
        // ignores SIGINT and records to its cap, while SIGTERM leaves no
        // output file and leaks an unfinalized, real-pixels temp under
        // ~/Library/Group Containers/group.com.apple.screencapture/. v1
        // therefore never kills a running recorder: the -V cap is the only
        // terminator, and it bounds every path including ev crashing (the
        // orphaned child finalizes at its cap and init reaps it). The reaper
        // thread owns the child and reaps it at natural exit.
    }
}

/// Container metadata for a finalized recording. Every field is `None` when
/// the box is absent, truncated, or untrustworthy — the envelope reports
/// "metadata unparsed" rather than guessing. Track values come from the
/// first `hdlr`-video track only, so later tracks never overwrite them.
/// tkhd is deliberately ignored: the policy fork measured it reporting
/// width 0.0/height 0.25 while the ffprobe truth was 640x400, so
/// dimensions come from stsd.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mp4Metadata {
    /// movie duration from mvhd: the observed mvhd and mdhd differ by
    /// 0.05 s; the fork pins `duration_s` to the movie duration.
    pub duration_s: Option<f64>,
    /// encoded frame count from stts sample counts.
    pub encoded_frames: Option<u64>,
    /// the container cadence as a reduced (numerator, denominator) ratio,
    /// from the track timescale and a uniform stts delta; a track whose
    /// deltas differ has no single nominal cadence, so it is `None`.
    pub nominal_fps: Option<(u32, u32)>,
    pub codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_be_bytes(b.try_into().unwrap_or([0; 4])))
}

fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
    bytes
        .get(at..at + 8)
        .map(|b| u64::from_be_bytes(b.try_into().unwrap_or([0; 8])))
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_be_bytes(b.try_into().unwrap_or([0; 2])))
}

/// mvhd and mdhd share their header layout: version/flags, creation and
/// modification times, then timescale and duration. Version 1 widens both
/// times from 4 to 8 bytes.
fn read_timescale_duration(bytes: &[u8], body: usize) -> Option<(u64, u64)> {
    let version = *bytes.get(body)?;
    Some(match version {
        1 => (
            read_u32(bytes, body + 20)?.into(),
            read_u64(bytes, body + 24)?,
        ),
        _ => (
            read_u32(bytes, body + 12)?.into(),
            read_u32(bytes, body + 16)?.into(),
        ),
    })
}

#[derive(Default)]
struct Walker {
    movie: Option<(u64, u64)>,
    /// the committed first video track; later tracks never overwrite it.
    track: Option<Track>,
    /// the trak being collected. `walk_boxes` visits a container's children
    /// before the container itself, so the pending track is complete when
    /// its `trak` box is visited.
    pending: Option<Track>,
}

/// One trak's parsed values. A track counts as video only when its `hdlr`
/// handler type is `vide`, so an audio track's timescale, cadence, and
/// codec can never win the first-track commit.
#[derive(Default)]
struct Track {
    handler: Option<[u8; 4]>,
    mdhd: Option<(u64, u64)>,
    stsd: Option<(String, Option<(u32, u32)>)>,
    stts: Option<Vec<(u32, u32)>>,
}

impl Walker {
    fn visit(&mut self, typ: [u8; 4], body: usize, bytes: &[u8]) -> Option<()> {
        match &typ {
            b"mvhd" => self.movie = read_timescale_duration(bytes, body),
            b"trak" => {
                // the first video track wins; every later track, video or
                // not, is ignored entirely so its mdhd/stts/stsd cannot
                // overwrite the committed values.
                if let Some(track) = self.pending.take()
                    && self.track.is_none()
                    && track.handler == Some(*b"vide")
                {
                    self.track = Some(track);
                }
            }
            b"hdlr" => {
                self.pending.get_or_insert_with(Track::default).handler = bytes
                    .get(body + 8..body + 12)
                    .map(|handler| [handler[0], handler[1], handler[2], handler[3]]);
            }
            b"mdhd" => {
                self.pending.get_or_insert_with(Track::default).mdhd =
                    read_timescale_duration(bytes, body);
            }
            b"stsd" => {
                let entry_count = read_u32(bytes, body + 4)?;
                let entry = body + 8;
                let codec = bytes.get(entry + 4..entry + 8)?.to_vec();
                let codec = String::from_utf8(codec)
                    .ok()
                    .filter(|codec| codec.is_ascii())?;
                // avc1 sample entries carry the pixel dimensions in the
                // VisualSampleEntry fields (width at +32 after the three
                // 32-bit pre_defined fields the spec appends).
                let dimensions = if codec == "avc1" && entry_count >= 1 {
                    read_u16(bytes, entry + 32)
                        .zip(read_u16(bytes, entry + 34))
                        .map(|(width, height)| (u32::from(width), u32::from(height)))
                } else {
                    None
                };
                self.pending.get_or_insert_with(Track::default).stsd = Some((codec, dimensions));
            }
            b"stts" => {
                let entry_count = read_u32(bytes, body + 4)?;
                let entries: Vec<(u32, u32)> = (0..u64::from(entry_count))
                    .map(|entry| {
                        let at = body + 8 + usize::try_from(entry).ok()? * 8;
                        Some((read_u32(bytes, at)?, read_u32(bytes, at + 4)?))
                    })
                    .collect::<Option<_>>()?;
                self.pending.get_or_insert_with(Track::default).stts = Some(entries);
            }
            _ => {}
        }
        Some(())
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Parses the metadata a finalized recording reports, walking the boxes
/// the policy fork's prototype matched against ffprobe: duration from
/// mvhd, frames and cadence from the first video track (`hdlr` handler
/// `vide`) plus its track timescale, codec and dimensions from its stsd.
/// Later tracks are ignored, so a second track can never overwrite the
/// first one's values. No dependencies, no tkhd.
pub fn parse_metadata(bytes: &[u8]) -> Mp4Metadata {
    let mut walker = Walker::default();
    walk_boxes(bytes, 0, bytes.len(), &mut |typ, body, _end| {
        let _ = walker.visit(typ, body, bytes);
    });
    let frames = walker
        .track
        .as_ref()
        .and_then(|track| track.stts.as_ref())
        .map(|entries| {
            entries
                .iter()
                .map(|(count, _)| u64::from(*count))
                .sum::<u64>()
        });
    let nominal_fps = walker
        .track
        .as_ref()
        .and_then(|track| track.mdhd.as_ref())
        .zip(walker.track.as_ref().and_then(|track| track.stts.as_ref()))
        .and_then(|((timescale, _), entries)| {
            let first = entries.first()?.1;
            let uniform = entries.iter().all(|(_, delta)| *delta == first);
            (uniform && first > 0).then(|| {
                let divisor = gcd(u32::try_from(*timescale).unwrap_or(0), first);
                (
                    u32::try_from(timescale / u64::from(divisor)).unwrap_or(0),
                    first / divisor,
                )
            })
        });
    let (codec, dimensions) = walker
        .track
        .and_then(|track| track.stsd.clone())
        .map_or((None, None), |(codec, dimensions)| {
            (Some(codec), dimensions)
        });
    let (width, height) = dimensions.unwrap_or((0, 0));
    Mp4Metadata {
        // movie timescales and durations are small integers; the division
        // keeps f64 exact for any box the walker reads.
        #[allow(clippy::cast_precision_loss)]
        duration_s: walker.movie.and_then(|(timescale, duration)| {
            (timescale > 0).then(|| duration as f64 / timescale as f64)
        }),
        encoded_frames: frames,
        nominal_fps,
        codec,
        width: (width > 0).then_some(width),
        height: (height > 0).then_some(height),
    }
}

fn walk_boxes(
    bytes: &[u8],
    start: usize,
    end: usize,
    visit: &mut dyn FnMut([u8; 4], usize, usize),
) {
    let mut offset = start;
    while offset + 8 <= end {
        let Some(typ) = bytes.get(offset + 4..offset + 8) else {
            break;
        };
        let mut kind = [0u8; 4];
        kind.copy_from_slice(typ);
        let mut size = u64::from(read_u32(bytes, offset).unwrap_or(0));
        if size == 1 {
            size = read_u64(bytes, offset + 8).unwrap_or(0);
            if size < 16 {
                break;
            }
        } else if size == 0 {
            size = u64::try_from(end - offset).unwrap_or(0);
        }
        if size < 8 {
            break;
        }
        let body = offset + 8;
        let box_end = offset.saturating_add(usize::try_from(size).unwrap_or(usize::MAX));
        if box_end > end {
            break;
        }
        if matches!(&kind, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl") {
            walk_boxes(bytes, body, box_end, visit);
        }
        visit(kind, body, box_end);
        offset = box_end;
    }
}

/// In-test box writer for the fixture recordings, shared with the
/// ev-tools extension tests through the test-support feature: no
/// checked-in binary, and the layout matches the policy fork's probe of a
/// real screencapture .mov (item 2's evidence prototype).
#[cfg(any(test, feature = "test-support"))]
pub mod fixture {
    fn boxed(typ: &str, payload: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(payload.len() + 8)
            .unwrap_or(0)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(typ.as_bytes());
        out.extend_from_slice(payload);
        out
    }
    fn u32b(value: u32) -> Vec<u8> {
        value.to_be_bytes().to_vec()
    }
    fn u16b(value: u16) -> Vec<u8> {
        value.to_be_bytes().to_vec()
    }
    fn full_box(typ: &str, version: u8, payload: &[u8]) -> Vec<u8> {
        let mut body = vec![version, 0, 0, 0];
        body.extend_from_slice(payload);
        boxed(typ, &body)
    }
    /// version 0 or 1 media/movie header; both share the layout the
    /// walker reads (v1 widens the two times to 8 bytes).
    fn time_header(typ: &str, timescale: u32, duration: u32, version: u8) -> Vec<u8> {
        if version == 1 {
            let mut payload = vec![0u8; 16];
            payload.extend(u32b(timescale));
            payload.extend(u64::from(duration).to_be_bytes());
            full_box(typ, 1, &payload)
        } else {
            let mut payload = vec![0u8; 8];
            payload.extend(u32b(timescale));
            payload.extend(u32b(duration));
            full_box(typ, 0, &payload)
        }
    }
    /// tkhd with the unreliable dimensions the probe observed: a real
    /// screencapture file reported width 0.0 and height 0.25 while
    /// ffprobe said 640x400. The walker must not read them.
    fn tkhd_with_bogus_dims() -> Vec<u8> {
        let mut payload = vec![0u8; 12]; // version/flags, creation, modification
        payload.extend(u32b(1)); // track id
        payload.extend(vec![0u8; 4 + 4]); // reserved, duration
        payload.extend(vec![0u8; 8]); // reserved
        payload.extend(u16b(0)); // layer
        payload.extend(u16b(0)); // alternate group
        payload.extend(u16b(0)); // volume
        payload.extend(u16b(0)); // reserved
        payload.extend(vec![0u8; 36]); // matrix
        payload.extend(u32b(0)); // width 0.0, the probe's bogus value
        payload.extend(u32b(0x4000)); // height 0.25 in 16.16 fixed point
        full_box("tkhd", 0, &payload)
    }
    fn stsd_entry(fourcc: &str, width: u16, height: u16) -> Vec<u8> {
        let mut payload = vec![0u8; 6]; // reserved
        payload.extend(u16b(1)); // data reference index
        payload.extend(u16b(0)); // pre_defined
        payload.extend(u16b(0)); // reserved
        payload.extend(vec![0u8; 12]); // three pre_defined u32 fields
        payload.extend(u16b(width));
        payload.extend(u16b(height));
        payload.extend(vec![0u8; 48]); // rest of the visual sample entry
        boxed(fourcc, &payload)
    }
    pub fn observed_mov() -> Vec<u8> {
        build_mov(0, 0, &[(473, 100)], "avc1", 640, 400)
    }
    pub fn version_one_headers_mov() -> Vec<u8> {
        build_mov(1, 1, &[(473, 100)], "avc1", 640, 400)
    }
    pub fn multi_entry_uniform_mov() -> Vec<u8> {
        build_mov(0, 0, &[(236, 100), (237, 100)], "avc1", 640, 400)
    }
    pub fn variable_cadence_mov() -> Vec<u8> {
        build_mov(0, 0, &[(300, 100), (173, 50)], "avc1", 640, 400)
    }
    pub fn non_avc1_mov() -> Vec<u8> {
        build_mov(0, 0, &[(473, 100)], "hvc1", 640, 400)
    }
    /// The review's two-track guard fixture: the probe's video track
    /// first, then a second video track whose different mdhd/stts/stsd
    /// values must never overwrite the committed first track.
    pub fn two_track_mov() -> Vec<u8> {
        file_with(&[
            time_header("mvhd", 6000, 47000, 0),
            trak_box(0, 6000, 47300, *b"vide", &[(473, 100)], "avc1", 640, 400),
            trak_box(0, 24000, 12345, *b"vide", &[(321, 50)], "avc1", 320, 200),
        ])
    }
    /// A non-video first track must lose to a later video track: audio
    /// first (its own timescale, cadence and codec), the probe's video
    /// track second.
    pub fn audio_first_two_track_mov() -> Vec<u8> {
        file_with(&[
            time_header("mvhd", 6000, 47000, 0),
            trak_box(0, 44100, 63936, *b"soun", &[(999, 64)], "mp4a", 0, 0),
            trak_box(0, 6000, 47300, *b"vide", &[(473, 100)], "avc1", 640, 400),
        ])
    }
    #[allow(clippy::too_many_arguments)] // the builder mirrors the mp4 box layout
    fn trak_box(
        track_version: u8,
        timescale: u32,
        duration: u32,
        handler: [u8; 4],
        stts_entries: &[(u32, u32)],
        codec: &str,
        width: u16,
        height: u16,
    ) -> Vec<u8> {
        let mut stts_payload = vec![0u8; 4];
        stts_payload.extend(u32::try_from(stts_entries.len()).unwrap_or(0).to_be_bytes());
        for (count, delta) in stts_entries {
            stts_payload.extend(u32b(*count));
            stts_payload.extend(u32b(*delta));
        }
        let stbl = boxed(
            "stbl",
            &[
                boxed(
                    "stsd",
                    &[u32b(0), u32b(1), stsd_entry(codec, width, height)].concat(),
                ),
                boxed("stts", &stts_payload),
            ]
            .concat(),
        );
        let mdia = boxed(
            "mdia",
            &[
                time_header("mdhd", timescale, duration, track_version),
                full_box(
                    "hdlr",
                    0,
                    &[vec![0u8; 4], handler.to_vec(), vec![0u8; 12]].concat(),
                ),
                boxed("minf", &stbl),
            ]
            .concat(),
        );
        boxed("trak", &[tkhd_with_bogus_dims(), mdia].concat())
    }
    fn file_with(moov_body: &[Vec<u8>]) -> Vec<u8> {
        let ftyp = boxed("ftyp", b"isom\0\0\x02\0isomiso2avc1mp41");
        [ftyp, boxed("moov", &moov_body.concat())].concat()
    }
    fn build_mov(
        movie_version: u8,
        track_version: u8,
        stts_entries: &[(u32, u32)],
        codec: &str,
        width: u16,
        height: u16,
    ) -> Vec<u8> {
        file_with(&[
            time_header("mvhd", 6000, 47000, movie_version),
            trak_box(
                track_version,
                6000,
                47300,
                *b"vide",
                stts_entries,
                codec,
                width,
                height,
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The probe's ffprobe numbers, pinned as constants (fork item 2):
    /// duration 7.833333 s, 473 encoded frames, nominal cadence 60/1,
    /// codec avc1, 640x400 pixels.
    const PROBE_DURATION_S: f64 = 7.833_333;
    const PROBE_FRAMES: u64 = 473;
    const PROBE_FPS: (u32, u32) = (60, 1);
    const PROBE_DIMS: (u32, u32) = (640, 400);

    fn assert_probe_fields(metadata: &Mp4Metadata) {
        assert!(
            (metadata.duration_s.unwrap_or(0.0) - PROBE_DURATION_S).abs() < 0.0001,
            "{metadata:?}"
        );
        assert_eq!(metadata.encoded_frames, Some(PROBE_FRAMES), "{metadata:?}");
        assert_eq!(metadata.nominal_fps, Some(PROBE_FPS), "{metadata:?}");
        assert_eq!(metadata.codec.as_deref(), Some("avc1"), "{metadata:?}");
        assert_eq!(metadata.width, Some(PROBE_DIMS.0), "{metadata:?}");
        assert_eq!(metadata.height, Some(PROBE_DIMS.1), "{metadata:?}");
    }

    #[test]
    fn parser_matches_the_probe_observed_layout() {
        assert_probe_fields(&parse_metadata(&fixture::observed_mov()));
    }

    #[test]
    fn parser_reads_version_one_media_headers() {
        // fork residual R4: adversarial version-1 mvhd/mdhd variants.
        assert_probe_fields(&parse_metadata(&fixture::version_one_headers_mov()));
    }

    #[test]
    fn parser_sums_multiple_stts_entries() {
        let metadata = parse_metadata(&fixture::multi_entry_uniform_mov());
        assert_eq!(metadata.encoded_frames, Some(PROBE_FRAMES), "{metadata:?}");
        assert_eq!(metadata.nominal_fps, Some(PROBE_FPS), "{metadata:?}");
    }

    #[test]
    fn parser_reports_no_nominal_fps_without_a_uniform_delta() {
        // fork residual R5: multi-entry handling must not invent one cadence.
        let metadata = parse_metadata(&fixture::variable_cadence_mov());
        assert_eq!(metadata.encoded_frames, Some(473), "{metadata:?}");
        assert_eq!(metadata.nominal_fps, None, "{metadata:?}");
    }

    #[test]
    fn parser_leaves_dimensions_unparsed_for_other_codecs() {
        let metadata = parse_metadata(&fixture::non_avc1_mov());
        assert_eq!(metadata.codec.as_deref(), Some("hvc1"), "{metadata:?}");
        assert_eq!(metadata.width, None, "{metadata:?}");
        assert_eq!(metadata.height, None, "{metadata:?}");
    }

    #[test]
    fn parser_reports_unparsed_fields_for_a_truncated_file() {
        let truncated = fixture::observed_mov()[..20].to_vec();
        assert_eq!(parse_metadata(&truncated), Mp4Metadata::default());
    }

    #[test]
    fn parser_ignores_tkhd_dimensions() {
        // the fixture's tkhd reports the probe's bogus 0.0/0.25 pair; the
        // stsd values must win.
        assert_probe_fields(&parse_metadata(&fixture::observed_mov()));
    }

    #[test]
    fn parser_reads_the_first_video_track_only() {
        // review finding: a later track's mdhd/stts/stsd must not overwrite
        // the committed first video track, and a non-video first track with
        // its own timescale, cadence, and codec must never win.
        for bytes in [
            fixture::two_track_mov(),
            fixture::audio_first_two_track_mov(),
        ] {
            assert_probe_fields(&parse_metadata(&bytes));
        }
    }

    fn marker_command(marker: &PathBuf, delay: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(format!("sleep {delay}; echo done > \"$0\""))
            .arg(marker);
        command
    }

    #[test]
    fn finalize_deadline_fits_the_timeout_ceiling() {
        // R5: durations over MAX_DURATION_S are rejected, never clamped;
        // every call phase is charged at its stated worst case and the
        // accepted maximum must stay inside the 30 s ceiling with 1 s of
        // headroom. A margin grown past its stated worst case, or a longer
        // accepted duration, breaks this bound.
        let total =
            u64::from(MAX_DURATION_S) + BOUNDS_MARGIN_S + SPAWN_MARGIN_S + FINALIZE_MARGIN_S;
        assert_eq!(total, 29);
        // one second of headroom below the 30 s ceiling.
        assert!(total < 30);
        // the wait deadline starts after the bounds query and the spawn, so
        // bounds plus spawn plus the wait budget is the whole call's charged
        // worst case.
        assert_eq!(
            BOUNDS_MARGIN_S + SPAWN_MARGIN_S + finalize_budget(MAX_DURATION_S).as_secs(),
            total
        );
        assert_eq!(finalize_budget(1), Duration::from_secs(3));
    }

    #[test]
    fn bounds_parse_reads_the_queried_layout() {
        let bounds = Bounds::parse("0.0,0.0,1710.0,1112.0\n").unwrap();
        assert_eq!(
            bounds,
            Bounds {
                x: 0.0,
                y: 0.0,
                width: 1710.0,
                height: 1112.0
            }
        );
        assert!(Bounds::parse("not bounds").is_err());
    }

    #[test]
    fn region_on_screen_rejects_overflow_and_negative_origins() {
        let bounds = Bounds {
            x: 0.0,
            y: 0.0,
            width: 1710.0,
            height: 1112.0,
        };
        assert!(region_on_screen(0, 0, 320, 200, &bounds));
        assert!(region_on_screen(1709, 0, 1, 1, &bounds));
        assert!(!region_on_screen(1710, 0, 1, 1, &bounds));
        assert!(!region_on_screen(0, 0, 1711, 200, &bounds));
        assert!(!region_on_screen(0, 0, 320, 1113, &bounds));
        let offset = Bounds {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 100.0,
        };
        assert!(!region_on_screen(0, 0, 10, 10, &offset));
        assert!(region_on_screen(10, 20, 100, 100, &offset));
    }

    #[test]
    fn capture_command_matches_the_annex_mechanism() {
        let output = PathBuf::from("/tmp/out.mov");
        let command = capture_command(0, 0, 320, 200, MAX_DURATION_S, &output);
        assert_eq!(
            command.get_program().to_string_lossy(),
            "/usr/sbin/screencapture",
        );
        let argv: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            argv,
            [
                "-x",
                "-v",
                "-V",
                &MAX_DURATION_S.to_string(),
                "-R",
                "0,0,320,200",
                "/tmp/out.mov"
            ],
            "the recorded argv must stay -x -v -V <cap> -R x,y,w,h out.mov"
        );
    }

    #[test]
    fn recorder_reaps_natural_exit_and_reports_the_status() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let marker = std::env::temp_dir().join(format!("ev-record-reap-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let recorder = Recorder::spawn(marker_command(&marker, "0")).unwrap();
        recorder
            .wait(Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert!(!recorder.is_running());
        assert!(recorder.status().unwrap().success());
        assert_eq!(std::fs::read_to_string(&marker).unwrap().trim(), "done");
        let _ = std::fs::remove_file(&marker);
    }

    #[test]
    fn recorder_wait_times_out_without_signalling() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let mut child_command = Command::new("/bin/sh");
        child_command.args(["-c", "sleep 5"]);
        let recorder = Recorder::spawn(child_command).unwrap();
        let outcome = recorder.wait(Instant::now() + Duration::from_millis(150));
        assert_eq!(outcome, Err("recording still finalizing".into()));
        assert!(recorder.is_running());
        // nothing killed the child: the drop must not signal it.
        drop(recorder);
        std::thread::sleep(Duration::from_millis(100));
    }

    #[test]
    fn recorder_drop_never_kills_the_running_child() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let marker = std::env::temp_dir().join(format!("ev-record-drop-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let recorder = Recorder::spawn(marker_command(&marker, "1")).unwrap();
        assert!(recorder.is_running());
        drop(recorder);
        // the child must run to completion on its own: if any code path
        // signaled it, the marker would never appear.
        let end = Instant::now() + Duration::from_secs(5);
        while !marker.exists() {
            assert!(Instant::now() < end, "dropped recorder killed its child");
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_file(&marker);
    }

    #[test]
    fn recorder_status_locks_survive_poison() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let mut child_command = Command::new("/bin/sh");
        child_command.args(["-c", "sleep 0.2"]);
        let recorder = Recorder::spawn(child_command).unwrap();
        let shared = Arc::clone(&recorder.shared);
        {
            let _guard = Shared::lock(&shared.status);
            let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                std::panic::panic_any("poison the status lock");
            }))
            .is_err();
            assert!(poisoned);
        }
        recorder
            .wait(Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert!(recorder.status().unwrap().success());
    }

    #[test]
    fn bounds_query_deadline_reports_instead_of_hanging() {
        let started = Instant::now();
        assert!(
            main_display_bounds(Instant::now() + Duration::from_millis(1)).is_err(),
            "the query cannot finish in 1 ms"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
