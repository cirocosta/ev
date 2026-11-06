//! The `record` tool: one bounded, scoped recording per session extension.
//! Sibling to [`crate::integrations::ComputerTools`] with its own lifecycle;
//! the two share no lock. The policy fork's facts drive the shape: the child
//! is never signaled (its `-V` cap is the only terminator), so this tool
//! waits synchronously for finalization inside a budget that fits the 30 s
//! tool deadline, and a close during flight only reports — it never stops.
use crate::{Result, ToolError, ToolExtension, ToolResult, spec};
use ev_protocol::model::{ToolCall, ToolSpec};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, atomic::AtomicBool};

/// The recording destination under the session workspace root
/// (`ToolSet::directory()`), decision D1=A: the viewer composes with a
/// plain path, and the envelope must carry it plus the ignore-status
/// caveat. Files persist until the user deletes them.
const RECORDING_DIR: &str = ".agi.local/computer-recordings";

const SCOPE_LABEL: &str = "main display region; the region may include unrelated ambient content; capture can fail without Screen Recording permission";
const CADENCE_NOTE: &str = "encoded cadence is not compositor refresh; no smoothness claim";
const PERSISTENCE_NOTE: &str = "the recording is saved at the path and persists until deleted; ignore status is not guaranteed";
const DISK_NOTE: &str = "a 30 s recording is roughly 2.5 MB at 320x200 points and 40 MB at 1280x800; cost grows with region area";

/// The deadline a recording call may use, from the R5 arithmetic in
/// [`ev_computer::record::finalize_budget`]: 24 s duration + 2 s bounds +
/// 1 s spawn + 2 s finalization = 29 s, inside the 30 s `timeout_ms`
/// ceiling with 1 s of headroom for scheduler noise.
#[cfg(target_os = "macos")]
fn deadline_for(duration_s: u32) -> std::time::Instant {
    std::time::Instant::now() + ev_computer::record::finalize_budget(duration_s)
}

fn failure_envelope(
    code: &str,
    message: impl std::fmt::Display,
    delivery: &str,
    retry_safe: bool,
) -> ToolResult {
    ToolResult {
        failed: true,
        text: json!({"error":{"code":code,"message":message.to_string(),"delivery":delivery,"retry_safe":retry_safe}}).to_string(),
        ..ToolResult::default()
    }
}

type FakeBuilder = Arc<dyn Fn(&std::path::Path, u32) -> std::process::Command + Send + Sync>;

pub struct RecordingTools {
    directory: PathBuf,
    session: String,
    state: Mutex<RecordingState>,
    #[cfg(target_os = "macos")]
    fake: Option<FakeBuilder>,
    #[cfg(target_os = "macos")]
    bounds_override: Option<std::result::Result<ev_computer::record::Bounds, String>>,
}

/// One recording slot. `run` stays set while the child is finalizing even
/// after the call returned, so `in_use()` stays honest and idle unload
/// waits for the cap; a completed call removes it so a restart can begin.
#[cfg(target_os = "macos")]
#[derive(Clone)]
struct Run {
    recorder: ev_computer::record::Recorder,
    path: PathBuf,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct RecordingState {
    run: Option<Run>,
    report: Option<String>,
}
#[cfg(not(target_os = "macos"))]
#[derive(Default)]
struct RecordingState;

/// Where a start can honestly fail; each maps to one failure code.
#[cfg(target_os = "macos")]
#[derive(Debug)]
enum StartError {
    /// the model's arguments are wrong and it can fix them.
    InvalidArgs(String),
    /// a precondition of the host failed; retrying later may work.
    Unavailable(String),
    /// the single recording slot is taken by a still-finalizing child.
    InFlight,
    /// the child did not start.
    Spawn(String),
}

#[cfg(target_os = "macos")]
impl StartError {
    fn envelope(&self) -> ToolResult {
        match self {
            Self::InvalidArgs(message) => {
                failure_envelope("INVALID_ARGS", message, "not_delivered", true)
            }
            // a precondition of the host failed or the child did not start;
            // both are retriable once the host recovers.
            Self::Unavailable(message) | Self::Spawn(message) => {
                failure_envelope("ACTION_FAILED", message, "not_delivered", true)
            }
            Self::InFlight => failure_envelope(
                "ACTION_FAILED",
                "a recording is already in flight; it finalizes at its cap",
                "not_delivered",
                true,
            ),
        }
    }
}

impl RecordingTools {
    pub fn new(session: &str, directory: PathBuf) -> Self {
        Self {
            directory,
            session: session.to_owned(),
            state: Mutex::new(RecordingState::default()),
            #[cfg(target_os = "macos")]
            fake: None,
            #[cfg(target_os = "macos")]
            bounds_override: None,
        }
    }

    /// Test-only backend injection: the command builder replaces the
    /// screencapture argv and `bounds` replaces the live display query, so
    /// unit tests never record real pixels. `Some(Err(_))` simulates an
    /// unavailable display source, exercising the reject path.
    #[cfg(all(target_os = "macos", any(test, feature = "test-support")))]
    #[doc(hidden)]
    pub fn for_tests(
        session: &str,
        directory: PathBuf,
        fake: FakeBuilder,
        bounds: Option<std::result::Result<ev_computer::record::Bounds, String>>,
    ) -> Self {
        Self {
            fake: Some(fake),
            bounds_override: bounds,
            ..Self::new(session, directory)
        }
    }

    /// Test-only: what `close()` reported while a recording was in flight.
    #[cfg(all(target_os = "macos", any(test, feature = "test-support")))]
    #[doc(hidden)]
    pub fn in_flight_report(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .report
            .clone()
    }
}

#[cfg(target_os = "macos")]
impl RecordingTools {
    /// Structural validation: the R5 duration policy plus integer region
    /// fields within the child's coordinate space. The on-screen check
    /// needs live bounds and runs with them.
    fn validate(args: &RecordArgs) -> std::result::Result<(), String> {
        if !(1..=ev_computer::record::MAX_DURATION_S).contains(&args.duration) {
            return Err(format!(
                "duration must be an integer in 1..{}; out-of-policy values are rejected, never clamped",
                ev_computer::record::MAX_DURATION_S
            ));
        }
        let region = &args.region;
        for (value, name) in [
            (region.x, "x"),
            (region.y, "y"),
            (region.width, "width"),
            (region.height, "height"),
        ] {
            if value < i64::from(i32::MIN) || value > i64::from(i32::MAX) {
                return Err(format!(
                    "region {name} must fit the recorder's coordinate space"
                ));
            }
        }
        if region.x < 0 || region.y < 0 {
            return Err(
                "region x and y must not be negative; screencapture would clamp them silently"
                    .into(),
            );
        }
        if region.width <= 0 || region.height <= 0 {
            return Err(
                "region width and height must be positive; screencapture would clamp them silently"
                    .into(),
            );
        }
        Ok(())
    }

    /// The display-bounds source: live by default, injected by tests. The
    /// region is checked against the bounds the capture will actually be
    /// clamped against, queried at admission time.
    fn bounds(&self) -> std::result::Result<ev_computer::record::Bounds, StartError> {
        match &self.bounds_override {
            Some(result) => result.clone().map_err(|error| {
                StartError::Unavailable(format!(
                    "main display bounds unavailable, so the region cannot be validated: {error}"
                ))
            }),
            None => ev_computer::record::main_display_bounds(
                std::time::Instant::now() + std::time::Duration::from_secs(2),
            )
            .map_err(|error| {
                StartError::Unavailable(format!(
                    "main display bounds unavailable, so the region cannot be validated: {error}"
                ))
            }),
        }
    }

    fn on_screen(
        args: &RecordArgs,
        bounds: &ev_computer::record::Bounds,
    ) -> std::result::Result<(), String> {
        let region = &args.region;
        if ev_computer::record::region_on_screen(
            region.x,
            region.y,
            region.width,
            region.height,
            bounds,
        ) {
            Ok(())
        } else {
            Err(format!(
                "region {},{} {}x{} lies outside the main display bounds {}x{}; screencapture would clamp it silently",
                region.x, region.y, region.width, region.height, bounds.width, bounds.height
            ))
        }
    }

    /// The recording path for one call: `<workspace>/.agi.local/
    /// computer-recordings/<session>-<unix-ms>.mov`. Millisecond timestamps
    /// keep two same-session calls from sharing a name.
    fn path_for(&self) -> std::result::Result<PathBuf, ToolError> {
        let unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let directory = self.directory.join(RECORDING_DIR);
        std::fs::create_dir_all(&directory)?;
        Ok(directory.join(format!(
            "{}-{unix_ms}.mov",
            Self::sanitize_session(&self.session)
        )))
    }

    /// Session ids are tool-internal labels; keep them filesystem-safe.
    fn sanitize_session(session: &str) -> String {
        let safe: String = session
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if safe.is_empty() {
            "session".into()
        } else {
            safe
        }
    }

    fn start(&self, args: &RecordArgs) -> std::result::Result<Run, StartError> {
        Self::validate(args).map_err(StartError::InvalidArgs)?;
        let bounds = self.bounds()?;
        Self::on_screen(args, &bounds).map_err(StartError::InvalidArgs)?;
        let path = self
            .path_for()
            .map_err(|error| StartError::Spawn(error.to_string()))?;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // one recorder at a time; a still-finalizing earlier run blocks the
        // slot until the reaper observes its natural exit.
        if state
            .run
            .as_ref()
            .is_some_and(|run| run.recorder.is_running())
        {
            return Err(StartError::InFlight);
        }
        let command = match &self.fake {
            Some(fake) => fake(&path, args.duration),
            None => ev_computer::record::capture_command(
                args.region.x,
                args.region.y,
                args.region.width,
                args.region.height,
                args.duration,
                &path,
            ),
        };
        let recorder = ev_computer::record::Recorder::spawn(command).map_err(StartError::Spawn)?;
        let run = Run {
            recorder: recorder.clone(),
            path: path.clone(),
        };
        state.run = Some(run.clone());
        drop(state);
        // start honesty: the child is launched with accepted args; nothing
        // here claims frames are flowing.
        Ok(run)
    }

    fn clear(&self, path: &std::path::Path) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.run.as_ref().is_some_and(|run| run.path == path) {
            state.run = None;
        }
    }

    /// The synchronous wait: launch, finalize, and report inside one call.
    /// Cancellation after the launch cannot stop the child (the fork proved
    /// signaling loses the whole recording), so the wait runs to the cap and
    /// the envelope reports the real state when it returns.
    fn record(&self, call: &ToolCall) -> ToolResult {
        let args: RecordArgs = match crate::decode(&call.arguments) {
            Ok(args) => args,
            Err(error) => {
                return failure_envelope("INVALID_ARGS", error, "not_delivered", true);
            }
        };
        let run = match self.start(&args) {
            Ok(run) => run,
            Err(error) => return error.envelope(),
        };
        let deadline = deadline_for(args.duration);
        match run.recorder.wait(deadline) {
            Ok(()) => self.finished(&run, &args),
            Err(error) if error == "recording still finalizing" => {
                // the run stays in state, so in_use() keeps blocking idle
                // unload until the reaper observes the cap.
                failure_envelope(
                    "TIMEOUT",
                    format!(
                        "the recording was launched and is still finalizing; {PERSISTENCE_NOTE}"
                    ),
                    "uncertain",
                    false,
                )
            }
            Err(error) => {
                self.clear(&run.path);
                failure_envelope(
                    "ACTION_FAILED",
                    format!("{error}; no output file was finalized"),
                    "not_delivered",
                    true,
                )
            }
        }
    }

    /// Builds the success envelope from the finalized file: size from the
    /// filesystem, the rest from the box walker, with honest nulls.
    fn finished(&self, run: &Run, args: &RecordArgs) -> ToolResult {
        self.clear(&run.path);
        let size_bytes = match std::fs::metadata(&run.path) {
            Ok(meta) => meta.len(),
            Err(error) => {
                return failure_envelope(
                    "ACTION_FAILED",
                    format!("the recorder finalized but the output file is missing: {error}"),
                    "not_delivered",
                    true,
                );
            }
        };
        let bytes = std::fs::read(&run.path).unwrap_or_default();
        let metadata = ev_computer::record::parse_metadata(&bytes);
        let region = &args.region;
        let nominal = metadata
            .nominal_fps
            .map(|(numerator, denominator)| json!(format!("{numerator}/{denominator}")));
        let mut data = json!({
            "path": run.path.display().to_string(),
            "size_bytes": size_bytes,
            "requested_cap_s": args.duration,
            "region": {"x": region.x, "y": region.y, "width": region.width, "height": region.height},
            "duration_s": metadata.duration_s,
            "nominal_fps": nominal,
            "encoded_frames": metadata.encoded_frames,
            "codec": metadata.codec,
            "scope": SCOPE_LABEL,
            "note": PERSISTENCE_NOTE,
            "cadence_note": CADENCE_NOTE,
            "disk_note": DISK_NOTE,
        });
        let unparsed = [
            ("duration_s", metadata.duration_s.is_none()),
            ("nominal_fps", metadata.nominal_fps.is_none()),
            ("encoded_frames", metadata.encoded_frames.is_none()),
            ("codec", metadata.codec.is_none()),
        ];
        if unparsed.iter().any(|(_, missing)| *missing) {
            let fields: Vec<&str> = unparsed
                .iter()
                .filter(|(_, missing)| *missing)
                .map(|(field, _)| *field)
                .collect();
            data["metadata_note"] = json!(format!("metadata unparsed: {}", fields.join(", ")));
        }
        // the recording is never an attachment: the envelope is the delivery.
        ToolResult {
            text: json!({"ok":true,"action":"record","data":data}).to_string(),
            ..ToolResult::default()
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordArgs {
    region: Region,
    duration: u32,
}

#[cfg(target_os = "macos")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Region {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

impl ToolExtension for RecordingTools {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![spec(
            "record",
            "Record a region of the main display to a video file and return its envelope. macOS only; Linux replies UNSUPPORTED. region is in screen points; negative, zero-dimension, and off-screen regions are rejected against live display bounds, never clamped. duration is 1..24 s; out-of-policy values are rejected, never clamped. The call is synchronous: it waits for the recording to finalize at its cap (about duration plus 2 s after the child spawns) and never signals the running recorder, so there is no stop; a recording finalizes at its cap even if ev exits. One recording runs at a time; restart after completion. The recording lands in .agi.local/computer-recordings/<session>-<unix-ts>.mov, persists until deleted, and its ignore status is not guaranteed. The envelope is JSON only: the recording is never an attachment. It carries path, size_bytes, requested_cap_s, duration_s, nominal_fps, encoded_frames, and codec from the container; unparsable fields are null with a metadata unparsed note. The region may include unrelated ambient content, and capture can fail without Screen Recording permission. A 30 s recording is roughly 2.5 MB at 320x200 points and 40 MB at 1280x800. Encoded cadence is not compositor refresh; no smoothness claim.",
            json!({
                "region":{"type":"object","description":"screen rectangle in points on the main display; x and y are the top-left corner","properties":{"x":{"type":"integer","minimum":0},"y":{"type":"integer","minimum":0},"width":{"type":"integer","minimum":1},"height":{"type":"integer","minimum":1}},"required":["x","y","width","height"],"additionalProperties":false},
                "duration":{"type":"integer","minimum":1,"maximum":ev_computer::record::MAX_DURATION_S,"description":"recording length in seconds; 1..24; out-of-policy values are rejected, never clamped"}
            }),
            &["region", "duration"],
        )]
    }

    fn effect(&self, call: &ToolCall) -> Option<Result<Option<String>>> {
        (call.name == "record").then(|| {
            #[cfg(target_os = "macos")]
            {
                let args: RecordArgs = crate::decode(&call.arguments)?;
                let bounds = self.bounds().map_err(|error| match error {
                    StartError::Unavailable(message) => ToolError(message),
                    other => ToolError(format!("region validation failed: {other:?}")),
                })?;
                Self::validate(&args).map_err(ToolError)?;
                Self::on_screen(&args, &bounds).map_err(ToolError)?;
                let region = &args.region;
                Ok(Some(format!(
                    "record region {},{} {}x{} for {} s into {RECORDING_DIR}/",
                    region.x, region.y, region.width, region.height, args.duration
                )))
            }
            #[cfg(not(target_os = "macos"))]
            {
                // nothing will be recorded, so no approval effect is claimed.
                Ok(None)
            }
        })
    }

    fn execute(&self, call: &ToolCall, cancelled: &AtomicBool) -> Option<ToolResult> {
        if call.name != "record" {
            return None;
        }
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            // a cancelled start is never silent success: nothing launched.
            return Some(failure_envelope(
                "CANCELLED",
                "the turn was interrupted before the recording started",
                "not_delivered",
                false,
            ));
        }
        #[cfg(target_os = "macos")]
        {
            Some(self.record(call))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Some(failure_envelope(
                "UNSUPPORTED",
                "record is macOS-only on this ev build; Linux replies UNSUPPORTED",
                "not_delivered",
                true,
            ))
        }
    }

    #[cfg(target_os = "macos")]
    fn in_use(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .run
            .as_ref()
            .is_some_and(|run| run.recorder.is_running())
    }

    #[cfg(target_os = "macos")]
    fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // fork fact: the running child finalizes at its cap no matter what;
        // close must not signal it. Report the in-flight recording honestly.
        if state
            .run
            .as_ref()
            .is_some_and(|run| run.recorder.is_running())
        {
            state.report = Some(
                "recording still in flight: it finalizes at its cap and the file appears at its path"
                    .into(),
            );
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::{CADENCE_NOTE, RecordingTools, SCOPE_LABEL, deadline_for};
    use crate::ToolExtension;
    use ev_protocol::model::ToolCall;
    use serde_json::{Value, json};
    use std::path::Path;
    use std::sync::{Arc, atomic::AtomicBool};

    fn recording(directory: &Path) -> RecordingTools {
        let fixture =
            std::env::temp_dir().join(format!("ev-record-fixture-{}.mov", std::process::id()));
        std::fs::write(&fixture, ev_computer::record::fixture::observed_mov()).unwrap();
        RecordingTools::for_tests(
            "e22",
            directory.to_path_buf(),
            Arc::new(move |path, cap| {
                let mut command = std::process::Command::new("/bin/sh");
                command
                    .args(["-c", "sleep 0.2; cat \"$1\" > \"$0\""])
                    .arg(path)
                    .arg(&fixture);
                let _ = cap;
                command
            }),
            Some(Ok(ev_computer::record::Bounds {
                x: 0.0,
                y: 0.0,
                width: 1710.0,
                height: 1112.0,
            })),
        )
    }

    fn call(arguments: Value) -> ToolCall {
        ToolCall {
            id: "record".into(),
            name: "record".into(),
            arguments,
        }
    }

    const REGION: &str = "region";

    #[test]
    fn record_completes_reports_metadata_and_never_attaches() {
        let workspace = tempfile::tempdir().unwrap();
        let tools = recording(workspace.path());
        let result = tools
            .execute(
                &call(json!({REGION:{"x":0,"y":0,"width":320,"height":200},"duration":2})),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(!result.failed, "{}", result.text);
        assert!(
            result.attachments.is_empty(),
            "the recording is never an attachment"
        );
        let envelope: Value = serde_json::from_str(&result.text).unwrap();
        let data = &envelope["data"];
        assert_eq!(data["requested_cap_s"], 2);
        assert_eq!(data["codec"], "avc1");
        assert_eq!(data["nominal_fps"], "60/1");
        assert_eq!(data["encoded_frames"], 473);
        assert!(
            (data["duration_s"].as_f64().unwrap() - 47000.0 / 6000.0).abs() < 0.001,
            "the mvhd duration is the probe's 7.833333 s: {data}"
        );
        assert_eq!(
            data["size_bytes"],
            ev_computer::record::fixture::observed_mov().len() as u64
        );
        assert!(
            data["path"]
                .as_str()
                .unwrap()
                .contains(".agi.local/computer-recordings/e22-")
                && std::path::Path::new(data["path"].as_str().unwrap())
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("mov")),
            "{data}"
        );
        assert_eq!(data["cadence_note"], CADENCE_NOTE);
        assert_eq!(data["scope"], SCOPE_LABEL);
        assert!(
            data.get("metadata_note").is_none(),
            "parsed fields are not unparsed: {data}"
        );
        assert!(!tools.in_use());
        // restart is allowed after completion.
        let again = tools
            .execute(
                &call(json!({REGION:{"x":0,"y":0,"width":320,"height":200},"duration":2})),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(!again.failed, "{}", again.text);
    }

    #[test]
    fn record_rejects_a_second_start_while_one_is_in_flight() {
        let workspace = tempfile::tempdir().unwrap();
        let tools = Arc::new(RecordingTools::for_tests(
            "e22",
            workspace.path().to_path_buf(),
            Arc::new(|path, cap| {
                let mut command = std::process::Command::new("/bin/sh");
                command.args(["-c", "sleep 2; touch \"$0\""]).arg(path);
                let _ = cap;
                command
            }),
            Some(Ok(ev_computer::record::Bounds {
                x: 0.0,
                y: 0.0,
                width: 1710.0,
                height: 1112.0,
            })),
        ));
        let worker = {
            let handle = Arc::clone(&tools);
            std::thread::spawn(move || {
                handle.execute(
                    &call(json!({REGION:{"x":0,"y":0,"width":1,"height":1},"duration":1})),
                    &AtomicBool::new(false),
                )
            })
        };
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !tools.in_use() {
            assert!(
                std::time::Instant::now() < until,
                "the recording never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let second = tools
            .execute(
                &call(json!({REGION:{"x":0,"y":0,"width":1,"height":1},"duration":1})),
                &AtomicBool::new(false),
            )
            .unwrap();
        let envelope: Value = serde_json::from_str(&second.text).unwrap();
        assert!(second.failed);
        assert_eq!(envelope["error"]["code"], "ACTION_FAILED", "{envelope}");
        assert!(
            envelope["error"]["message"]
                .as_str()
                .unwrap()
                .contains("already in flight"),
            "{envelope}"
        );
        worker.join().unwrap();
        // the slot frees once the fake child exits.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while tools.in_use() {
            assert!(std::time::Instant::now() < until, "in_use never cleared");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn record_validates_region_and_duration_before_starting() {
        let workspace = tempfile::tempdir().unwrap();
        let tools = recording(workspace.path());
        for (arguments, code, message) in [
            (
                json!({REGION:{"x":0,"y":0,"width":0,"height":200},"duration":2}),
                "INVALID_ARGS",
                "must be positive",
            ),
            (
                json!({REGION:{"x":-10,"y":0,"width":100,"height":100},"duration":2}),
                "INVALID_ARGS",
                "negative",
            ),
            (
                json!({REGION:{"x":1600,"y":0,"width":200,"height":200},"duration":2}),
                "INVALID_ARGS",
                "outside the main display",
            ),
            (
                json!({REGION:{"x":0,"y":0,"width":100,"height":100},"duration":26}),
                "INVALID_ARGS",
                "rejected, never clamped",
            ),
            (
                json!({REGION:{"x":0,"y":0,"width":100,"height":100},"duration":0}),
                "INVALID_ARGS",
                "rejected, never clamped",
            ),
        ] {
            let result = tools
                .execute(&call(arguments), &AtomicBool::new(false))
                .unwrap();
            let envelope: Value = serde_json::from_str(&result.text).unwrap();
            assert!(result.failed, "{envelope}");
            assert_eq!(envelope["error"]["code"], code, "{envelope}");
            assert!(
                envelope["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains(message),
                "{envelope}"
            );
            assert_eq!(envelope["error"]["delivery"], "not_delivered");
        }
        assert!(!tools.in_use(), "no recorder may have started");
    }

    #[test]
    fn record_rejects_when_bounds_are_unavailable() {
        let workspace = tempfile::tempdir().unwrap();
        let tools = RecordingTools::for_tests(
            "e22",
            workspace.path().to_path_buf(),
            Arc::new(|_, _| panic!("no recording may start without validated bounds")),
            Some(Err("the display source failed".into())),
        );
        let result = tools
            .execute(
                &call(json!({REGION:{"x":0,"y":0,"width":100,"height":100},"duration":2})),
                &AtomicBool::new(false),
            )
            .unwrap();
        let envelope: Value = serde_json::from_str(&result.text).unwrap();
        assert!(result.failed, "{envelope}");
        assert_eq!(envelope["error"]["code"], "ACTION_FAILED", "{envelope}");
        assert!(
            envelope["error"]["message"]
                .as_str()
                .unwrap()
                .contains("main display bounds unavailable"),
            "{envelope}"
        );
    }

    #[test]
    fn record_reports_metadata_unparsed_for_an_unfinalized_file() {
        let workspace = tempfile::tempdir().unwrap();
        let bytes = ev_computer::record::fixture::observed_mov();
        let truncated = std::env::temp_dir().join("ev-record-truncated");
        std::fs::write(&truncated, &bytes[..40.min(bytes.len())]).unwrap();
        let source = truncated.clone();
        let tools = RecordingTools::for_tests(
            "e22",
            workspace.path().to_path_buf(),
            Arc::new(move |path, cap| {
                let mut command = std::process::Command::new("/bin/sh");
                command
                    .args(["-c", "sleep 0.2; cat \"$1\" > \"$0\""])
                    .arg(path)
                    .arg(source.display().to_string());
                let _ = cap;
                command
            }),
            Some(Ok(ev_computer::record::Bounds {
                x: 0.0,
                y: 0.0,
                width: 1710.0,
                height: 1112.0,
            })),
        );
        let result = tools
            .execute(
                &call(json!({REGION:{"x":0,"y":0,"width":320,"height":200},"duration":2})),
                &AtomicBool::new(false),
            )
            .unwrap();
        let envelope: Value = serde_json::from_str(&result.text).unwrap();
        assert!(!result.failed, "{envelope}");
        assert!(
            envelope["data"]["metadata_note"]
                .as_str()
                .unwrap_or_default()
                .starts_with("metadata unparsed"),
            "{envelope}"
        );
        assert_eq!(envelope["data"]["codec"], Value::Null);
        assert_eq!(envelope["data"]["nominal_fps"], Value::Null);
        let _ = std::fs::remove_file(&truncated);
    }

    #[test]
    fn record_state_lock_survives_a_panicking_start() {
        let workspace = tempfile::tempdir().unwrap();
        let tools = RecordingTools::for_tests(
            "e22",
            workspace.path().to_path_buf(),
            Arc::new(|_, _| panic!("spawn failure poisons the state lock")),
            Some(Ok(ev_computer::record::Bounds {
                x: 0.0,
                y: 0.0,
                width: 1710.0,
                height: 1112.0,
            })),
        );
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = tools.execute(
                &call(json!({REGION:{"x":0,"y":0,"width":100,"height":100},"duration":2})),
                &AtomicBool::new(false),
            );
        }))
        .is_err();
        assert!(panicked, "the fake spawn must panic to poison the lock");
        // the poisoned lock must not wedge later calls.
        let result = tools
            .execute(
                &call(json!({REGION:{"x":0,"y":0,"width":0,"height":0},"duration":2})),
                &AtomicBool::new(false),
            )
            .unwrap();
        let envelope: Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(envelope["error"]["code"], "INVALID_ARGS", "{envelope}");
    }

    #[test]
    fn close_reports_an_in_flight_recording_and_never_stops_it() {
        let workspace = tempfile::tempdir().unwrap();
        let tools = Arc::new(RecordingTools::for_tests(
            "e22",
            workspace.path().to_path_buf(),
            Arc::new(|path, cap| {
                let mut command = std::process::Command::new("/bin/sh");
                command.args(["-c", "sleep 1; touch \"$0\""]).arg(path);
                let _ = cap;
                command
            }),
            Some(Ok(ev_computer::record::Bounds {
                x: 0.0,
                y: 0.0,
                width: 1710.0,
                height: 1112.0,
            })),
        ));
        let worker = {
            let tools = Arc::clone(&tools);
            std::thread::spawn(move || {
                tools.execute(
                    &call(json!({REGION:{"x":0,"y":0,"width":1,"height":1},"duration":1})),
                    &AtomicBool::new(false),
                )
            })
        };
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !tools.in_use() {
            assert!(
                std::time::Instant::now() < until,
                "the recording never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        tools.close();
        assert!(tools.in_use(), "close must not claim the recording ended");
        assert!(
            tools
                .in_flight_report()
                .unwrap_or_default()
                .contains("still in flight"),
            "close must report the recording still in flight"
        );
        worker.join().unwrap();
    }

    #[test]
    fn cancelled_starts_report_not_delivered() {
        let workspace = tempfile::tempdir().unwrap();
        let tools = recording(workspace.path());
        let cancelled = AtomicBool::new(true);
        let result = tools
            .execute(
                &call(json!({REGION:{"x":0,"y":0,"width":100,"height":100},"duration":2})),
                &cancelled,
            )
            .unwrap();
        let envelope: Value = serde_json::from_str(&result.text).unwrap();
        assert!(result.failed);
        assert_eq!(envelope["error"]["code"], "CANCELLED", "{envelope}");
        assert_eq!(envelope["error"]["delivery"], "not_delivered", "{envelope}");
    }

    #[test]
    fn deadline_arithmetic_fits_the_tool_ceiling() {
        use ev_computer::record::{
            BOUNDS_MARGIN_S, FINALIZE_MARGIN_S, MAX_DURATION_S, SPAWN_MARGIN_S,
        };
        // R5: the synchronous call is bounded by the 30 s timeout_ms
        // ceiling with every phase charged: 24 + 2 + 1 + 2 = 29 s. The
        // wait deadline itself starts after the bounds query and spawn.
        assert_eq!(BOUNDS_MARGIN_S + SPAWN_MARGIN_S + FINALIZE_MARGIN_S, 5);
        assert!(
            u64::from(MAX_DURATION_S) + BOUNDS_MARGIN_S + SPAWN_MARGIN_S + FINALIZE_MARGIN_S <= 30
        );
        let began = std::time::Instant::now();
        let deadline = deadline_for(MAX_DURATION_S);
        assert!(
            deadline - began <= std::time::Duration::from_secs(30),
            "the accepted maximum must fit the ceiling"
        );
    }

    /// The docs contract keeps the description and the guide honest about
    /// the recorder's scope, cap, and cadence; rewrap freely, keep the
    /// collapsed word sequences.
    #[test]
    fn record_documentation_contract_carries_the_honesty_rules() {
        let tools = RecordingTools::new("docs", std::env::temp_dir());
        let spec = tools.specs().remove(0);
        for phrase in [
            "macOS only; Linux replies UNSUPPORTED",
            "out-of-policy values are rejected, never clamped",
            "the recording is never an attachment",
            "unparsable fields are null with a metadata unparsed note",
            "Encoded cadence is not compositor refresh; no smoothness claim",
            "The region may include unrelated ambient content",
            "capture can fail without Screen Recording permission",
        ] {
            assert!(
                spec.description.contains(phrase),
                "description missing: {phrase}"
            );
        }
        assert_eq!(
            spec.parameters["properties"]["duration"]["maximum"],
            json!(ev_computer::record::MAX_DURATION_S)
        );
        assert_eq!(
            spec.parameters["properties"]["duration"]["description"],
            "recording length in seconds; 1..24; out-of-policy values are rejected, never clamped"
        );
        let guide = include_str!("../../../docs/computer.md")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for phrase in [
            "Linux replies `UNSUPPORTED`",
            "out-of-policy values are rejected, never clamped",
            "`duration` is 1..24 s",
            "the recording is never an attachment",
            "`nominal_fps`, `encoded_frames`, and `codec`",
            "\"metadata unparsed\" note",
            CADENCE_NOTE,
            "The region may include unrelated ambient content",
            "capture can fail without Screen Recording permission",
            "ignore status is not guaranteed",
            "roughly 2.5 MB at 320x200 points and 40 MB at 1280x800",
            ".agi.local/computer-recordings/<session>-<unix-ts>.mov",
        ] {
            assert!(guide.contains(phrase), "docs missing: {phrase}");
        }
    }
}
