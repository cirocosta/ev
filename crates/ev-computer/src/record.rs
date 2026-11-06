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
pub const MAX_DURATION_S: u32 = 25;

/// The tool's own synchronous budget: launch, wait for finalization, and
/// parse the envelope inside one call.
///
/// ```text
/// deadline = duration + SPAWN_MARGIN_S + FINALIZE_MARGIN_S
///          <= 25 + 2 + 2 = 29 s <= 30 s timeout_ms ceiling (R5, reviewer-checked)
/// ```
///
/// `SPAWN_MARGIN_S` covers the on-display-bounds query and the child spawn:
/// the one-shot `swift -e` bounds read measured ~1.0 s on the probe machine,
/// leaving 1 s of slack. `FINALIZE_MARGIN_S` covers finalization past the cap:
/// the policy fork measured the child reaping ~0.4 s after an 8 s cap. Both
/// margins keep the accepted maximum strictly inside the 30 s ceiling, with
/// the headroom (1 s) left over for scheduler noise.
pub const SPAWN_MARGIN_S: u64 = 2;
pub const FINALIZE_MARGIN_S: u64 = 2;

/// The deadline a recording of `duration_s` must meet; a slower
/// finalization is reported honestly, never killed.
pub fn finalize_budget(duration_s: u32) -> Duration {
    Duration::from_secs(u64::from(duration_s) + SPAWN_MARGIN_S + FINALIZE_MARGIN_S)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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
        // R5: durations over 25 s are rejected, never clamped; the accepted
        // maximum must finalize synchronously inside the 30 s ceiling with
        // the margins above and 1 s of headroom.
        assert_eq!(finalize_budget(MAX_DURATION_S), Duration::from_secs(29));
        assert!(finalize_budget(MAX_DURATION_S) <= Duration::from_secs(30));
        assert_eq!(finalize_budget(1), Duration::from_secs(5));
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
        let command = capture_command(0, 0, 320, 200, 25, &output);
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
            ["-x", "-v", "-V", "25", "-R", "0,0,320,200", "/tmp/out.mov"],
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
