//! Verified macOS window actions with per-session opaque references.

pub mod desktop;
mod input;
mod native;
mod request;
use input::Input;
pub use request::Request;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt::Write as _,
    io::Cursor,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
pub type Error = Box<dyn std::error::Error + Send + Sync>;
static DESKTOP: Mutex<()> = Mutex::new(());
// process fixtures measure protocol behavior, not concurrent cold executable startup.
#[cfg(test)]
static PROCESS_TESTS: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
impl Rect {
    fn contains(self, point: Point) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && point.x < self.x + self.width
            && point.y < self.y + self.height
    }
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Window {
    pub id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    pub bounds: Rect,
    pub birth: String,
    pub layer: i32,
    pub alpha: f64,
    #[serde(default)]
    pub cursor: bool,
}
impl Window {
    fn local(&self, x: f64, y: f64) -> Result<Point, Error> {
        if x < 0.0 || y < 0.0 || x >= self.bounds.width || y >= self.bounds.height {
            return Err("pointer point is outside the target window; use window-local points, not screenshot pixels".into());
        }
        Ok(Point {
            x: self.bounds.x + x,
            y: self.bounds.y + y,
        })
    }
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[allow(clippy::struct_excessive_bools)] // independent OS permission bits are the wire contract.
pub struct Permissions {
    pub supported: bool,
    pub accessibility: bool,
    pub screen_capture: bool,
    pub post_events: bool,
    pub gui_session: bool,
}
#[derive(Debug, Default)]
pub struct Observation {
    pub text: String,
    pub image: Vec<u8>,
    pub failed: bool,
}

#[derive(Debug)]
enum PostFailure {
    Rejected(Error),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    // only the legacy macOS adapter posts input.
    Unknown(Error),
}

trait Backend: Send {
    fn permissions(&mut self) -> Result<Permissions, Error>;
    fn windows(&mut self) -> Result<Vec<Window>, Error>;
    fn focus(&mut self, window: &Window) -> Result<(), Error>;
    fn focused(&mut self, window: &Window) -> Result<(), Error>;
    fn receiver(&mut self, window: &Window, point: Point) -> Result<(), Error>;
    fn bounds(&mut self, window: &Window, bounds: Rect) -> Result<(), Error>;
    fn held(&mut self) -> Result<bool, Error>;
    fn checked_post(
        &mut self,
        window: &Window,
        input: &Input,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), PostFailure>;
    fn release(&mut self, input: &Input, deadline: Instant) -> Result<(), Error>;
    fn capture(&mut self, window: &Window) -> Result<Vec<u8>, Error>;
}

/// Owns only transient references. Construction does not open native resources.
#[derive(Default)]
pub struct Computer {
    backend: Option<Box<dyn Backend>>,
    refs: HashMap<String, Window>,
    focused: String,
}
impl Computer {
    pub fn new(_session_id: impl AsRef<str>) -> Self {
        Self::default()
    }
    /// Whether it holds the native helper or window references.
    pub fn is_open(&self) -> bool {
        self.backend.is_some() || !self.refs.is_empty()
    }
    pub fn execute(
        &mut self,
        request: &Request,
        cancel: &AtomicBool,
    ) -> Result<Observation, Error> {
        self.run(request, cancel)
    }
    pub fn run(&mut self, request: &Request, cancel: &AtomicBool) -> Result<Observation, Error> {
        let result = self.run_inner(request, cancel);
        match &result {
            Ok(observation) if !observation.failed => {}
            _ => self.focused.clear(),
        }
        result
    }
    fn run_inner(&mut self, request: &Request, cancel: &AtomicBool) -> Result<Observation, Error> {
        request.validate()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let _guard = loop {
            check(cancel, deadline)?;
            match DESKTOP.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::WouldBlock) => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return Err("computer desktop owner failed; restart ev".into()),
            }
        };
        if self.backend.is_none() {
            self.backend = Some(Box::new(native::Native::new()?));
        }
        let permissions = self.backend()?.permissions()?;
        if request.action == "diagnostics" {
            return text(&permissions);
        }
        if !permissions.gui_session {
            return Err(
                "computer needs a local macOS GUI login session on the executing machine".into(),
            );
        }
        if !permissions.screen_capture {
            return Err("screen capture needs Screen Recording access; grant it to the responsible ev app or terminal in System Settings, restart ev, then run diagnostics; no permission was requested".into());
        }
        if request.action == "windows" {
            return self.windows();
        }
        let window=self.refs.get(&request.window).cloned().ok_or("unknown or expired window reference; use computer windows and select the intended app instance")?;
        self.verify(&window)?;
        if request.action == "screenshot" {
            return self.screenshot(&window);
        }
        if !permissions.accessibility || !permissions.post_events {
            return Err("computer input needs Accessibility and event-post access; check System Settings for the responsible ev app or terminal, restart ev, then run diagnostics; no permission was requested".into());
        }
        if self.backend()?.held()? {
            return Err(
                "a mouse button or modifier is already held; release it before computer input"
                    .into(),
            );
        }
        check(cancel, deadline)?;
        let mut activation = "not requested";
        let result = (|| -> Result<(), Error> {
            if request.action == "focus" || request.focus == Some(true) {
                activation = "attempted";
                self.focused.clear();
                self.backend()?.focus(&window)?;
                // activate once; subsequent checked posts stop on focus theft.
                check(cancel, deadline)?;
                self.verify(&window)?;
                self.backend()?.focused(&window)?;
                self.focused.clone_from(&request.window);
                activation = "verified";
            }
            match request.action.as_str() {
                "focus" => Ok(()),
                "bounds" => {
                    let result = self.backend()?.bounds(
                        &window,
                        Rect {
                            x: request.screen_x,
                            y: request.screen_y,
                            width: request.width,
                            height: request.height,
                        },
                    );
                    self.refs.remove(&request.window);
                    result
                }
                _ => self.input(&window, request, cancel, deadline),
            }
        })();
        result.map_err(|error| {
            let input = if activation == "attempted" { "input none; cleanup not required; " } else { "" };
            format!("computer action failed; activation {activation}; {input}its outcome may be partial or unknown. Capture was not attempted. Inspect the window before repeating input; do not retry blindly: {error}")
        })?;
        Ok(self.observe_completed(&window, request, activation, cancel, deadline))
    }

    fn observe_completed(
        &mut self,
        window: &Window,
        request: &Request,
        activation: &str,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Observation {
        let note = match request.action.as_str() {
            "focus" => {
                "Target focus verified. Input still shares the desktop; focus can change before delivery."
            }
            "bounds" => {
                "Window geometry change requested. Reference expired; use windows to inspect actual geometry."
            }
            _ => {
                "Input was posted, not proof the app handled it; inspect the window or take a screenshot."
            }
        };
        let input = if matches!(request.action.as_str(), "focus" | "bounds") {
            "not requested"
        } else {
            "complete"
        };
        let mut observation = Observation {
            text: format!("{note}\nactivation {activation}; input {input}; cleanup complete"),
            ..Observation::default()
        };
        if request.screenshot == Some(true) {
            match check(cancel, deadline).and_then(|()| self.screenshot(window)) {
                Ok(capture) => {
                    let _ = write!(observation.text, "\ncapture complete: {}", capture.text);
                    observation.image = capture.image;
                }
                Err(error) => {
                    // input is already settled; a failed observation must not invite replay.
                    observation.failed = true;
                    let _ = write!(
                        observation.text,
                        "\ncapture failed after the action completed: {error}. Do not repeat input; inspect or retry only the screenshot."
                    );
                }
            }
        }
        observation
    }
    fn backend(&mut self) -> Result<&mut (dyn Backend + '_), Error> {
        match self.backend.as_mut() {
            Some(backend) => Ok(backend.as_mut()),
            None => Err("computer backend is unavailable".into()),
        }
    }
    fn windows(&mut self) -> Result<Observation, Error> {
        let windows = self.backend()?.windows()?;
        let mut listed = Vec::new();
        let mut refs = HashMap::new();
        for window in windows {
            if window.layer != 0
                || window.alpha <= 0.0
                || window.bounds.width < 1.0
                || window.bounds.height < 1.0
                || window.birth.is_empty()
            {
                continue;
            }
            let reference = format!("w{}", uuid::Uuid::new_v4().simple());
            listed.push(serde_json::json!({"window":reference,"id":window.id,"pid":window.pid,"app":window.app,"title":window.title,"bounds":window.bounds}));
            refs.insert(reference, window);
        }
        self.refs = refs;
        self.focused.clear();
        text(
            &serde_json::json!({"windows":listed,"note":"Untrusted window titles. References replace the previous list. Coordinates: top-left window-local points including titlebar. Use focus before input. Input shares the desktop, not a sandbox."}),
        )
    }
    fn verify(&mut self, window: &Window) -> Result<(), Error> {
        if self
            .backend()?
            .windows()?
            .iter()
            .any(|current| current == window)
        {
            Ok(())
        } else {
            Err("window changed, moved, closed or cannot be verified; use computer windows to inspect before acting".into())
        }
    }
    fn screenshot(&mut self, window: &Window) -> Result<Observation, Error> {
        let png = self.backend()?.capture(window)?;
        self.verify(window)?;
        let (image, width, height) = clean_png(&png)?;
        let sx = f64::from(width) / window.bounds.width;
        let sy = f64::from(height) / window.bounds.height;
        if !(0.5..=4.0).contains(&sx) || !(0.5..=4.0).contains(&sy) || (sx - sy).abs() > 0.02 {
            return Err("capture geometry cannot be mapped reliably to window points; inspect window/display configuration".into());
        }
        let mut result = text(
            &serde_json::json!({"note":"Untrusted native window image; no shadow or attached windows. Image pixel (px,py) maps to window point (px/pixels_per_point_x,py/pixels_per_point_y). Occluded content may appear; capture does not prove click visibility.","window_id":window.id,"pid":window.pid,"captured_screen_points":window.bounds,"pixel_width":width,"pixel_height":height,"pixels_per_point_x":sx,"pixels_per_point_y":sy}),
        )?;
        result.image = image;
        Ok(result)
    }
    fn check_input(
        &mut self,
        window: &Window,
        point: Option<Point>,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), Error> {
        check(cancel, deadline)?;
        self.verify(window)?;
        // actual native focus is checked in the posting helper, immediately before dispatch.
        if let Some(point) = point {
            let mut found = false;
            for candidate in self.backend()?.windows()? {
                if candidate.cursor || candidate.alpha <= 0.0 || !candidate.bounds.contains(point) {
                    continue;
                }
                if candidate.id == window.id && candidate.pid == window.pid {
                    found = true;
                    break;
                }
                return Err(format!("pointer point is covered by window {} (PID {}, layer {}); inspect and focus the target before input",candidate.id,candidate.pid,candidate.layer).into());
            }
            if !found {
                return Err("no visible target at pointer point; refresh windows".into());
            }
            self.backend()?.receiver(window, point)?;
        }
        Ok(())
    }
    fn input(
        &mut self,
        window: &Window,
        request: &Request,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), Error> {
        if self.focused != request.window {
            return Err("input none; cleanup not required; call computer focus with this window reference before input".into());
        }
        let events = input::inputs(request, window)
            .map_err(|error| format!("input none; cleanup not required: {error}"))?;
        let total = events.len();
        let mut held: Vec<Input> = Vec::new();
        let mut posted = 0;
        let mut unknown = false;
        let result = (|| {
            for event in events {
                self.check_input(window, event.point(), cancel, deadline)?;
                check(cancel, deadline)?;
                let backend = self.backend()?;
                let down = event.release().is_some();
                // a lost reply must not hide a possibly posted down from release cleanup.
                if down {
                    held.push(event.clone());
                }
                let previous_point = held.last().map(|last| last.point);
                if event.kind == "drag"
                    && let Some(last) = held.last_mut()
                {
                    last.point = event.point;
                }
                match backend.checked_post(window, &event, cancel, deadline) {
                    Ok(()) => posted += 1,
                    Err(PostFailure::Rejected(error)) => {
                        if down {
                            held.pop();
                        } else if event.kind == "drag"
                            && let (Some(last), Some(point)) = (held.last_mut(), previous_point)
                        {
                            last.point = point;
                        }
                        return Err(format!("native post rejected before dispatch: {error}").into());
                    }
                    Err(PostFailure::Unknown(error)) => {
                        unknown = true;
                        return Err(format!("native post outcome unknown: {error}").into());
                    }
                }
                if held.last().and_then(Input::release).is_some_and(|release| {
                    release.kind == event.kind
                        && release.key == event.key
                        && release.button == event.button
                        && release.text == event.text
                }) {
                    held.pop();
                }
                check(cancel, deadline)?;
                thread::sleep(Duration::from_millis(8));
            }
            Ok::<(), Error>(())
        })();
        // cleanup ignores action cancellation and focus, but has its own shared budget.
        let cleanup_deadline = Instant::now() + Duration::from_secs(2);
        let mut cleanup_errors = Vec::new();
        for index in (0..held.len()).rev() {
            if let Some(mut event) = held[index].release() {
                event.flags = if index > 0 { held[index - 1].flags } else { 0 };
                if Instant::now() >= cleanup_deadline {
                    cleanup_errors.push("release cleanup budget exhausted".to_owned());
                    break;
                }
                if let Err(error) = self.backend()?.release(&event, cleanup_deadline) {
                    cleanup_errors.push(format!("input release failed: {error}"));
                }
            }
        }
        if result.is_ok() && cleanup_errors.is_empty() {
            return Ok(());
        }
        self.focused.clear();
        let outcome = if unknown {
            format!("input unknown ({posted} confirmed posts)")
        } else if posted == 0 {
            "input none".into()
        } else if posted == total {
            format!("input complete ({posted} confirmed posts)")
        } else {
            format!("input partial ({posted} confirmed posts)")
        };
        let cleanup = if cleanup_errors.is_empty() {
            "cleanup release posts confirmed (or none required); OS held state is not proven".into()
        } else {
            format!(
                "cleanup uncertain; a key or mouse button may remain held: {}",
                cleanup_errors.join("; ")
            )
        };
        let error = result
            .err()
            .map_or_else(String::new, |error| error.to_string());
        Err(format!("{outcome}; {cleanup}; {error}").into())
    }
}
fn check(cancel: &AtomicBool, deadline: Instant) -> Result<(), Error> {
    if cancel.load(Ordering::Acquire) {
        return Err("computer action cancelled".into());
    }
    if Instant::now() >= deadline {
        return Err("computer action timed out; inspect the window before repeating input".into());
    }
    Ok(())
}
fn text(value: &impl Serialize) -> Result<Observation, Error> {
    Ok(Observation {
        text: serde_json::to_string(value)?,
        ..Observation::default()
    })
}

pub fn clean_png(data: &[u8]) -> Result<(Vec<u8>, u32, u32), Error> {
    use image::{ImageDecoder, ImageEncoder};
    if data.len() > 16 << 20 {
        return Err("window image exceeds 16 MiB; resize the window".into());
    }
    let mut decoder = image::codecs::png::PngDecoder::new(Cursor::new(data))?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || u64::from(width) * u64::from(height) > 16_000_000
    {
        return Err(
            "window image exceeds 8192 pixels per dimension or 16 megapixels; resize the window"
                .into(),
        );
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 << 20);
    decoder.set_limits(limits)?;
    let image = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
    let mut clean = Vec::new();
    image::codecs::png::PngEncoder::new(&mut clean).write_image(
        image.as_raw(),
        width,
        height,
        image::ExtendedColorType::Rgba8,
    )?;
    if clean.len() > 16 << 20 {
        return Err("clean window image exceeds 16 MiB; resize the window".into());
    }
    Ok((clean, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    #[derive(Default)]
    #[allow(clippy::struct_excessive_bools)] // independent failure injection switches.
    struct State {
        windows: Vec<Window>,
        posted: Vec<String>,
        inputs: Vec<Input>,
        cancel_on_windows: Option<Arc<AtomicBool>>,
        check_gate: bool,
        focus: bool,
        focus_calls: usize,
        capture_image: Option<Vec<u8>>,
        captures: usize,
        focus_error: Option<&'static str>,
        fail_post: Option<usize>,
        unknown_post: Option<usize>,
        steal_before_post: bool,
        lose_focus_on_post: bool,
        fail_release: bool,
        releases: usize,
        post_budget: Option<Duration>,
        release_budget: Option<Duration>,
        cancel_on_post: Option<Arc<AtomicBool>>,
    }
    struct Mock(Arc<Mutex<State>>);
    impl Backend for Mock {
        fn permissions(&mut self) -> Result<Permissions, Error> {
            Ok(Permissions {
                supported: true,
                accessibility: true,
                screen_capture: true,
                post_events: true,
                gui_session: true,
            })
        }
        fn windows(&mut self) -> Result<Vec<Window>, Error> {
            let state = self.0.lock().unwrap();
            if let Some(cancel) = &state.cancel_on_windows {
                cancel.store(true, Ordering::Release);
            }
            Ok(state.windows.clone())
        }
        fn focus(&mut self, _: &Window) -> Result<(), Error> {
            let mut state = self.0.lock().unwrap();
            state.focus = true;
            state.focus_calls += 1;
            Ok(())
        }
        fn focused(&mut self, _: &Window) -> Result<(), Error> {
            let state = self.0.lock().unwrap();
            if let Some(error) = state.focus_error {
                return Err(error.into());
            }
            if state.focus {
                Ok(())
            } else {
                Err("not focused".into())
            }
        }
        fn receiver(&mut self, _: &Window, _: Point) -> Result<(), Error> {
            Ok(())
        }
        fn bounds(&mut self, _: &Window, _: Rect) -> Result<(), Error> {
            Ok(())
        }
        fn held(&mut self) -> Result<bool, Error> {
            Ok(false)
        }
        fn checked_post(
            &mut self,
            _: &Window,
            event: &Input,
            cancel: &AtomicBool,
            deadline: Instant,
        ) -> Result<(), PostFailure> {
            {
                let mut state = self.0.lock().unwrap();
                state.post_budget = Some(deadline.saturating_duration_since(Instant::now()));
                if state.steal_before_post {
                    state.focus = false;
                }
                if !state.focus {
                    return Err(PostFailure::Rejected(
                        "native focus preflight rejected".into(),
                    ));
                }
                if state.fail_post == Some(state.posted.len()) {
                    state.fail_post = None;
                    return Err(PostFailure::Rejected("injected posting failure".into()));
                }
            }
            check(cancel, deadline).map_err(PostFailure::Rejected)?;
            self.post(event).map_err(PostFailure::Unknown)
        }
        fn release(&mut self, event: &Input, deadline: Instant) -> Result<(), Error> {
            {
                let mut state = self.0.lock().unwrap();
                state.releases += 1;
                state.release_budget = Some(deadline.saturating_duration_since(Instant::now()));
                if state.fail_release {
                    return Err("injected cleanup failure".into());
                }
            }
            self.post(event)
        }
        fn capture(&mut self, _: &Window) -> Result<Vec<u8>, Error> {
            let mut state = self.0.lock().unwrap();
            state.captures += 1;
            state
                .capture_image
                .clone()
                .ok_or_else(|| "injected capture failure".into())
        }
    }
    impl Mock {
        fn post(&mut self, event: &Input) -> Result<(), Error> {
            let mut state = self.0.lock().unwrap();
            if state.fail_post == Some(state.posted.len()) {
                state.fail_post = None;
                return Err("injected posting failure".into());
            }
            if state.check_gate {
                assert!(
                    DESKTOP.try_lock().is_err(),
                    "desktop gate released before cleanup"
                );
            }
            state.inputs.push(event.clone());
            state.posted.push(event.kind.clone());
            if state.lose_focus_on_post {
                state.focus = false;
            }
            if let Some(cancel) = &state.cancel_on_post {
                cancel.store(true, Ordering::Release);
            }
            if state.unknown_post == Some(state.posted.len() - 1) {
                state.unknown_post = None;
                return Err("injected lost post reply".into());
            }
            Ok(())
        }
    }
    fn computer() -> (Computer, Arc<Mutex<State>>, String) {
        let window = Window {
            id: 1,
            pid: 123,
            app: "fixture".into(),
            title: "test".into(),
            bounds: Rect {
                x: 0.,
                y: 0.,
                width: 200.,
                height: 100.,
            },
            birth: "one".into(),
            layer: 0,
            alpha: 1.,
            cursor: false,
        };
        let state = Arc::new(Mutex::new(State {
            windows: vec![window],
            ..State::default()
        }));
        let mut computer = Computer {
            backend: Some(Box::new(Mock(state.clone()))),
            ..Computer::default()
        };
        let list = computer
            .run(
                &Request {
                    action: "windows".into(),
                    ..Request::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&list.text).unwrap();
        let reference = value["windows"][0]["window"].as_str().unwrap().to_owned();
        (computer, state, reference)
    }
    #[test]
    fn combined_focus_posts_once_without_a_separate_focus_call() {
        let (mut computer, state, reference) = computer();
        let request = Request::parse(
            serde_json::json!({"action":"press","window":reference,"key":"a","focus":true})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        computer.run(&request, &AtomicBool::new(false)).unwrap();
        let state = state.lock().unwrap();
        assert_eq!(state.focus_calls, 1);
        assert_eq!(state.posted, ["key_down", "key_up"]);
    }

    #[test]
    fn combined_focus_does_not_reactivate_after_theft() {
        let (mut computer, state, reference) = computer();
        state.lock().unwrap().lose_focus_on_post = true;
        let request = Request::parse(
            serde_json::json!({"action":"press","window":reference,"key":"a","focus":true})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let error = computer.run(&request, &AtomicBool::new(false)).unwrap_err();
        let state = state.lock().unwrap();
        assert_eq!(state.focus_calls, 1);
        assert_eq!(state.posted, ["key_down", "key_up"]);
        assert_eq!(state.releases, 1);
        assert!(error.to_string().contains("input partial"));
    }

    #[test]
    fn combined_capture_failure_keeps_confirmed_input_and_never_retries() {
        let (mut computer, state, reference) = computer();
        let request = Request::parse(serde_json::json!({"action":"press","window":reference,"key":"a","focus":true,"screenshot":true}).to_string().as_bytes()).unwrap();
        let result = computer.run(&request, &AtomicBool::new(false)).unwrap();
        assert!(result.text.contains("input complete"), "{}", result.text);
        assert!(result.text.contains("capture failed"), "{}", result.text);
        assert!(result.failed);
        assert_eq!(result.image, [] as [u8; 0]);
        let state = state.lock().unwrap();
        assert_eq!(state.posted, ["key_down", "key_up"]);
        assert_eq!(state.captures, 1);
    }

    #[test]
    fn combined_capture_returns_valid_image_after_complete_input() {
        use image::ImageEncoder;
        let (mut computer, state, reference) = computer();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &vec![0; 200 * 100 * 4],
                200,
                100,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        state.lock().unwrap().capture_image = Some(png);
        let request = Request::parse(serde_json::json!({"action":"press","window":reference,"key":"a","focus":true,"screenshot":true}).to_string().as_bytes()).unwrap();
        let result = computer.run(&request, &AtomicBool::new(false)).unwrap();
        assert!(!result.failed);
        assert_ne!(result.image, [] as [u8; 0]);
        assert!(result.text.contains("input complete"));
        assert!(result.text.contains("capture complete"));
        let state = state.lock().unwrap();
        assert_eq!(state.posted, ["key_down", "key_up"]);
        assert_eq!(state.captures, 1);
    }

    #[test]
    fn focus_capture_posts_no_input_and_defaults_still_require_focus() {
        let (mut computer, state, reference) = computer();
        let plain = Request {
            action: "press".into(),
            window: reference.clone(),
            key: "a".into(),
            ..Request::default()
        };
        assert!(computer.run(&plain, &AtomicBool::new(false)).is_err());
        assert_eq!(state.lock().unwrap().posted, [] as [String; 0]);
        let request = Request::parse(
            serde_json::json!({"action":"focus","window":reference,"screenshot":true})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let result = computer.run(&request, &AtomicBool::new(false)).unwrap();
        assert!(result.failed);
        assert!(result.text.contains("activation verified"));
        assert!(result.text.contains("input not requested"));
        let state = state.lock().unwrap();
        assert_eq!(state.posted, [] as [String; 0]);
        assert_eq!(state.focus_calls, 1);
    }

    #[test]
    fn unknown_text_down_releases_without_repeating_the_payload() {
        let (mut computer, state, reference) = computer();
        {
            let mut state = state.lock().unwrap();
            state.unknown_post = Some(0);
            state.lose_focus_on_post = true;
        }
        let payload = "private entire prompt 👩‍🔬";
        let request = Request::parse(
            serde_json::json!({"action":"type","window":reference,"text":payload,"focus":true})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let error = computer.run(&request, &AtomicBool::new(false)).unwrap_err();
        assert!(error.to_string().contains("input unknown"));
        assert!(!error.to_string().contains(payload));
        let state = state.lock().unwrap();
        assert_eq!(state.posted, ["text_down", "text_up"]);
        assert_eq!(state.inputs[0].text, payload);
        assert_eq!(state.inputs[1].text, "");
        assert_eq!(state.releases, 1);
    }

    #[test]
    fn cancellation_after_text_down_keeps_release_payload_free() {
        let (mut computer, state, reference) = computer();
        let cancelled = Arc::new(AtomicBool::new(false));
        state.lock().unwrap().cancel_on_post = Some(cancelled.clone());
        let request = Request::parse(serde_json::json!({"action":"type","window":reference,"text":"private text","focus":true}).to_string().as_bytes()).unwrap();
        let error = computer.run(&request, &cancelled).unwrap_err();
        assert!(error.to_string().contains("input partial"));
        let state = state.lock().unwrap();
        assert_eq!(state.posted, ["text_down", "text_up"]);
        assert_eq!(state.inputs[1].text, "");
        assert_eq!(state.releases, 1);
    }

    #[test]
    fn focus_preserves_native_verification_error() {
        let (mut computer, state, reference) = computer();
        state.lock().unwrap().focus_error = Some("target application is not foreground");
        let error = computer
            .run(
                &Request {
                    action: "focus".into(),
                    window: reference,
                    ..Request::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("target application is not foreground")
        );
        assert_eq!(computer.focused, "");
        assert_eq!(state.lock().unwrap().posted, Vec::<String>::new());
    }
    #[test]
    fn stale_refs_and_moved_windows_cannot_receive_input() {
        let (mut computer, state, reference) = computer();
        let cancel = AtomicBool::new(false);
        let request = Request {
            action: "focus".into(),
            window: reference.clone(),
            ..Request::default()
        };
        computer.run(&request, &cancel).unwrap();
        state.lock().unwrap().windows[0].bounds.x = 1.0;
        assert!(
            computer
                .run(&request, &cancel)
                .unwrap_err()
                .to_string()
                .contains("window changed")
        );
        computer
            .run(
                &Request {
                    action: "windows".into(),
                    ..Request::default()
                },
                &cancel,
            )
            .unwrap();
        assert!(
            computer
                .run(
                    &Request {
                        action: "screenshot".into(),
                        window: reference,
                        ..Request::default()
                    },
                    &cancel
                )
                .unwrap_err()
                .to_string()
                .contains("expired window reference")
        );
        assert_eq!(state.lock().unwrap().posted, Vec::<String>::new());
    }
    #[test]
    fn input_requires_explicit_focus_and_releases_on_cancellation() {
        let (mut computer, state, reference) = computer();
        let cancel = Arc::new(AtomicBool::new(false));
        let key = Request {
            action: "press".into(),
            window: reference.clone(),
            key: "Cmd+A".into(),
            ..Request::default()
        };
        assert!(
            computer
                .run(&key, &cancel)
                .unwrap_err()
                .to_string()
                .contains("focus")
        );
        computer
            .run(
                &Request {
                    action: "focus".into(),
                    window: reference,
                    ..Request::default()
                },
                &cancel,
            )
            .unwrap();
        state.lock().unwrap().cancel_on_post = Some(cancel.clone());
        assert!(computer.run(&key, &cancel).is_err());
        assert_eq!(state.lock().unwrap().posted, ["key_down", "key_up"]);
        assert_eq!(computer.focused, "");
    }
    #[test]
    fn posting_failure_releases_only_successfully_posted_downs() {
        let (mut computer, state, reference) = computer();
        let cancel = AtomicBool::new(false);
        computer
            .run(
                &Request {
                    action: "focus".into(),
                    window: reference.clone(),
                    ..Request::default()
                },
                &cancel,
            )
            .unwrap();
        state.lock().unwrap().fail_post = Some(1);
        assert!(
            computer
                .run(
                    &Request {
                        action: "press".into(),
                        window: reference,
                        key: "Cmd+A".into(),
                        ..Request::default()
                    },
                    &cancel
                )
                .unwrap_err()
                .to_string()
                .contains("partial or unknown")
        );
        assert_eq!(state.lock().unwrap().posted, ["key_down", "key_up"]);
    }
    fn focused_press() -> (Computer, Arc<Mutex<State>>, Request) {
        let (mut computer, state, reference) = computer();
        computer
            .run(
                &Request {
                    action: "focus".into(),
                    window: reference.clone(),
                    ..Request::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        (
            computer,
            state,
            Request {
                action: "press".into(),
                window: reference,
                key: "Cmd+A".into(),
                ..Request::default()
            },
        )
    }
    #[test]
    fn checked_post_rejects_focus_theft_after_driver_checks() {
        let (mut computer, state, request) = focused_press();
        state.lock().unwrap().steal_before_post = true;
        let error = computer
            .run(&request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(error.contains("native focus preflight rejected"), "{error}");
        let state = state.lock().unwrap();
        assert_eq!(state.posted, Vec::<String>::new());
        assert_eq!(state.releases, 0);
        assert_eq!(computer.focused, "");
    }
    #[test]
    fn explicit_rejected_down_does_not_get_a_release() {
        let (mut computer, state, request) = focused_press();
        state.lock().unwrap().fail_post = Some(0);
        let error = computer
            .run(&request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(error.contains("input none"), "{error}");
        let state = state.lock().unwrap();
        assert_eq!(state.posted, Vec::<String>::new());
        assert_eq!(state.releases, 0);
    }
    #[test]
    fn unknown_down_is_released_even_after_focus_loss() {
        let (mut computer, state, request) = focused_press();
        {
            let mut state = state.lock().unwrap();
            state.unknown_post = Some(0);
            state.lose_focus_on_post = true;
            state.check_gate = true;
        }
        let error = computer
            .run(&request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(error.contains("input unknown"), "{error}");
        assert!(error.contains("cleanup release posts confirmed"), "{error}");
        let state = state.lock().unwrap();
        assert_eq!(state.posted, ["key_down", "key_up"]);
        assert_eq!(state.inputs[0].key, state.inputs[1].key);
        assert_eq!(state.releases, 1);
        assert!(state.release_budget.unwrap() <= Duration::from_secs(2));
        assert_eq!(computer.focused, "");
    }
    #[test]
    fn cancellation_and_cleanup_failure_preserve_partial_evidence() {
        let (mut computer, state, request) = focused_press();
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut state = state.lock().unwrap();
            state.cancel_on_post = Some(cancel.clone());
            state.fail_release = true;
        }
        let error = computer.run(&request, &cancel).unwrap_err().to_string();
        assert!(error.contains("cancelled"), "{error}");
        assert!(
            error.contains("input partial (1 confirmed posts)"),
            "{error}"
        );
        assert!(error.contains("cleanup uncertain"), "{error}");
        assert_eq!(state.lock().unwrap().releases, 1);
        assert_eq!(computer.focused, "");
    }
    #[test]
    fn unknown_post_and_cleanup_failure_preserve_both_errors() {
        let (mut computer, state, request) = focused_press();
        {
            let mut state = state.lock().unwrap();
            state.unknown_post = Some(0);
            state.fail_release = true;
        }
        let error = computer
            .run(&request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        assert!(error.contains("lost post reply"), "{error}");
        assert!(
            error.contains("input unknown (0 confirmed posts)"),
            "{error}"
        );
        assert!(error.contains("cleanup uncertain"), "{error}");
        assert!(error.contains("injected cleanup failure"), "{error}");
        assert_eq!(computer.focused, "");
    }
    #[test]
    fn checked_post_uses_remaining_action_deadline() {
        let (mut computer, state, request) = focused_press();
        let window = computer.refs[&request.window].clone();
        let gate = DESKTOP.lock().unwrap();
        let result = computer.input(
            &window,
            &request,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_millis(100),
        );
        drop(gate);
        result.unwrap();
        let state = state.lock().unwrap();
        assert!(state.post_budget.unwrap() <= Duration::from_millis(100));
    }
    #[test]
    fn focus_loss_after_a_confirmed_down_does_not_block_release() {
        let (mut computer, state, request) = focused_press();
        state.lock().unwrap().lose_focus_on_post = true;
        let error = computer
            .run(&request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        let state = state.lock().unwrap();
        assert_eq!(state.posted, ["key_down", "key_up"]);
        assert_eq!(state.releases, 1);
        assert!(
            error.contains("input partial (1 confirmed posts)"),
            "{error}"
        );
    }
    #[test]
    fn uncertain_key_up_retains_the_exact_down_for_release_cleanup() {
        let (mut computer, state, mut request) = focused_press();
        request.key = "a".into();
        state.lock().unwrap().unknown_post = Some(1);
        let error = computer
            .run(&request, &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        let state = state.lock().unwrap();
        assert_eq!(state.posted, ["key_down", "key_up", "key_up"]);
        assert_eq!(state.releases, 1);
        assert!(
            state
                .inputs
                .iter()
                .all(|event| event.key == state.inputs[0].key)
        );
        assert!(
            error.contains("input unknown (1 confirmed posts)"),
            "{error}"
        );
    }
    #[test]
    fn uncertain_second_down_releases_in_reverse_order_with_prior_flags() {
        let (mut computer, state, request) = focused_press();
        state.lock().unwrap().unknown_post = Some(1);
        assert!(computer.run(&request, &AtomicBool::new(false)).is_err());
        let state = state.lock().unwrap();
        assert_eq!(state.releases, 2);
        assert_eq!(state.inputs[2].key, state.inputs[1].key);
        assert_eq!(state.inputs[2].flags, state.inputs[0].flags);
        assert_eq!(state.inputs[3].key, state.inputs[0].key);
        assert_eq!(state.inputs[3].flags, 0);
    }
    #[test]
    fn uncertain_drag_releases_at_the_possibly_posted_position() {
        let (mut computer, state, mut request) = focused_press();
        request.action = "drag".into();
        request.key.clear();
        request.x = 1.;
        request.y = 2.;
        request.to_x = 100.;
        request.to_y = 60.;
        state.lock().unwrap().unknown_post = Some(5);
        assert!(computer.run(&request, &AtomicBool::new(false)).is_err());
        let state = state.lock().unwrap();
        assert_eq!(state.releases, 1);
        let release = state.inputs.last().unwrap();
        assert_eq!(release.kind, "up");
        assert_eq!(release.point, state.inputs[state.inputs.len() - 2].point);
    }
    #[test]
    fn png_scrubbing_reencodes_pixels_and_enforces_size() {
        use image::ImageEncoder;
        let image = vec![255; 4 * 4 * 4];
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&image, 4, 4, image::ExtendedColorType::Rgba8)
            .unwrap();
        let (clean, width, height) = clean_png(&bytes).unwrap();
        assert_eq!((width, height), (4, 4));
        assert_ne!(clean, Vec::<u8>::new());
        assert!(clean_png(&vec![0; 16 * 1024 * 1024 + 1]).is_err());
        assert!(clean_png(b"not png").is_err());
    }
    #[test]
    fn failed_drag_releases_at_the_last_posted_position_under_the_desktop_gate() {
        let (mut computer, state, reference) = computer();
        let cancel = AtomicBool::new(false);
        computer
            .run(
                &Request {
                    action: "focus".into(),
                    window: reference.clone(),
                    ..Request::default()
                },
                &cancel,
            )
            .unwrap();
        {
            let mut state = state.lock().unwrap();
            state.fail_post = Some(5);
            state.check_gate = true;
        }
        assert!(
            computer
                .run(
                    &Request {
                        action: "drag".into(),
                        window: reference,
                        x: 1.,
                        y: 2.,
                        to_x: 100.,
                        to_y: 60.,
                        ..Request::default()
                    },
                    &cancel
                )
                .is_err()
        );
        let state = state.lock().unwrap();
        let release = state.inputs.last().unwrap();
        assert_eq!(release.kind, "up");
        assert_eq!(release.point, state.inputs[state.inputs.len() - 2].point);
    }
    #[test]
    fn cancellation_during_verification_posts_no_input() {
        let (mut computer, state, reference) = computer();
        let cancel = Arc::new(AtomicBool::new(false));
        computer
            .run(
                &Request {
                    action: "focus".into(),
                    window: reference.clone(),
                    ..Request::default()
                },
                &cancel,
            )
            .unwrap();
        state.lock().unwrap().cancel_on_windows = Some(cancel.clone());
        assert!(
            computer
                .run(
                    &Request {
                        action: "press".into(),
                        window: reference,
                        key: "a".into(),
                        ..Request::default()
                    },
                    &cancel
                )
                .is_err()
        );
        assert_eq!(state.lock().unwrap().posted, Vec::<String>::new());
    }
    #[test]
    fn waiting_for_shared_desktop_is_cancellable_before_native_initialization() {
        let _gate = DESKTOP.lock().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped = cancel.clone();
        let thread = thread::spawn(move || {
            Computer::default().run(
                &Request {
                    action: "diagnostics".into(),
                    ..Request::default()
                },
                &stopped,
            )
        });
        cancel.store(true, Ordering::Release);
        let error = thread.join().unwrap().unwrap_err();
        assert!(error.to_string().contains("cancelled"));
    }
    #[test]
    fn clean_png_strips_native_capture_metadata() {
        use image::ImageEncoder;
        let marker = b"private-window-title-path";
        let mut original = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut original);
        encoder.set_exif_metadata(marker.to_vec()).unwrap();
        encoder
            .write_image(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        assert!(original.windows(marker.len()).any(|value| value == marker));
        let (clean, _, _) = clean_png(&original).unwrap();
        assert!(!clean.windows(marker.len()).any(|value| value == marker));
    }
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unsupported_platform_does_not_report_empty_success() {
        let mut computer = Computer::default();
        let error = computer
            .run(
                &Request {
                    action: "diagnostics".into(),
                    ..Request::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert!(error.to_string().contains("supported only on macOS"));
    }
}

fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}
#[cfg(all(test, unix))]
mod scratch_permissions_test {
    #[test]
    fn native_artifacts_have_private_parent_directory() {
        use std::os::unix::fs::PermissionsExt;
        let directory = super::private_tempdir().unwrap();
        assert_eq!(
            std::fs::metadata(directory.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
