use crate::{Backend, Error, Input, Permissions, Point, PostFailure, Rect, Window};
use std::{sync::atomic::AtomicBool, time::Instant};
pub(crate) struct Native {
    #[cfg(target_os = "macos")]
    helper: std::path::PathBuf,
}
impl Native {
    pub fn new() -> Result<Self, Error> {
        #[cfg(not(target_os = "macos"))]
        {
            Err("computer control is supported only on macOS; run ev on a macOS GUI session".into())
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self {
                helper: macos::helper()?,
            })
        }
    }
    #[cfg_attr(not(target_os = "macos"), allow(clippy::unused_self))]
    fn call(&self, method: &str, data: &serde_json::Value) -> Result<serde_json::Value, Error> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (method, data);
            Err("computer control is supported only on macOS; run ev on a macOS GUI session".into())
        }
        #[cfg(target_os = "macos")]
        {
            macos::call(&self.helper, method, data)
        }
    }
}
impl Backend for Native {
    fn permissions(&mut self) -> Result<Permissions, Error> {
        Ok(serde_json::from_value(
            self.call("permissions", &serde_json::Value::Null)?,
        )?)
    }
    fn windows(&mut self) -> Result<Vec<Window>, Error> {
        Ok(serde_json::from_value(
            self.call("windows", &serde_json::Value::Null)?,
        )?)
    }
    fn focus(&mut self, window: &Window) -> Result<(), Error> {
        self.call("focus", &serde_json::json!({"window":window}))?;
        Ok(())
    }
    fn focused(&mut self, window: &Window) -> Result<(), Error> {
        self.call("focused", &serde_json::json!({"window":window}))?;
        Ok(())
    }
    fn receiver(&mut self, window: &Window, point: Point) -> Result<(), Error> {
        self.call(
            "receiver",
            &serde_json::json!({"window":window,"point":point}),
        )?;
        Ok(())
    }
    fn bounds(&mut self, window: &Window, bounds: Rect) -> Result<(), Error> {
        self.call(
            "bounds",
            &serde_json::json!({"window":window,"bounds":bounds}),
        )?;
        Ok(())
    }
    fn held(&mut self) -> Result<bool, Error> {
        Ok(serde_json::from_value(
            self.call("held", &serde_json::Value::Null)?,
        )?)
    }
    fn checked_post(
        &mut self,
        window: &Window,
        input: &Input,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Result<(), PostFailure> {
        crate::check(cancel, deadline).map_err(PostFailure::Rejected)?;
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (window, input);
            Err(PostFailure::Rejected(
                "computer control is supported only on macOS".into(),
            ))
        }
        #[cfg(target_os = "macos")]
        {
            let response = macos::post_call(
                &self.helper,
                "checked_post",
                &serde_json::json!({"window":window,"input":input}),
                Some(cancel),
                deadline,
            )
            .map_err(PostFailure::Unknown)?;
            classify_post(&response)
        }
    }
    fn release(&mut self, input: &Input, deadline: Instant) -> Result<(), Error> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (input, deadline);
            Err("computer control is supported only on macOS".into())
        }
        #[cfg(target_os = "macos")]
        {
            let response = macos::post_call(
                &self.helper,
                "release",
                &serde_json::to_value(input)?,
                None,
                deadline,
            )?;
            if response == true {
                Ok(())
            } else if let Some(error) = response.get("error").and_then(serde_json::Value::as_str) {
                Err(format!("native release failed: {error}").into())
            } else {
                Err("native release was not confirmed".into())
            }
        }
    }
    fn capture(&mut self, window: &Window) -> Result<Vec<u8>, Error> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            Err("computer control is supported only on macOS; run ev on a macOS GUI session".into())
        }
        #[cfg(target_os = "macos")]
        {
            use std::{io::Read, process::Command};
            let directory = crate::private_tempdir()?;
            let image = directory.path().join("window.png");
            let mut command = Command::new("/usr/sbin/screencapture");
            command
                .args(["-x", "-o", "-a", "-t", "png", "-l", &window.id.to_string()])
                .arg(&image)
                .current_dir(directory.path());
            command
                .env_clear()
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env("HOME", directory.path())
                .env("TMPDIR", directory.path());
            macos::run(command, std::time::Duration::from_secs(5))?;
            let mut bytes = Vec::new();
            std::fs::File::open(image)?
                .take((8 << 20) + 1)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        }
    }
}

#[cfg(target_os = "macos")]
fn classify_post(response: &serde_json::Value) -> Result<(), PostFailure> {
    match response.get("posted").and_then(serde_json::Value::as_bool) {
        Some(true) if response.get("error").is_none() => Ok(()),
        Some(false) => Err(PostFailure::Rejected(
            response
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("native preflight rejected input")
                .to_owned()
                .into(),
        )),
        _ => Err(PostFailure::Unknown("invalid native post response".into())),
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod macos {
    use crate::Error;
    use std::{
        io::Read,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        sync::OnceLock,
        time::{Duration, Instant},
    };
    struct Helper {
        _directory: tempfile::TempDir,
        path: PathBuf,
    }
    static HELPER: OnceLock<Result<Helper, String>> = OnceLock::new();
    pub fn helper() -> Result<PathBuf, Error> {
        let result = HELPER.get_or_init(|| build_helper().map_err(|error| error.to_string()));
        match result {
            Ok(helper) => Ok(helper.path.clone()),
            Err(error) => Err(format!("computer native helper is unavailable; install the Xcode command line tools: {error}").into()),
        }
    }
    fn build_helper() -> Result<Helper, Error> {
        let directory = crate::private_tempdir()?;
        let script = directory.path().join("computer.swift");
        let path = directory.path().join("computer-helper");
        std::fs::write(&script, include_str!("../assets/computer.swift"))?;
        let mut command = Command::new("/usr/bin/xcrun");
        command
            .args(["swiftc", "-O"])
            .arg(&script)
            .arg("-o")
            .arg(&path);
        run(command, Duration::from_secs(15))?;
        Ok(Helper {
            _directory: directory,
            path,
        })
    }
    pub fn run(mut command: Command, timeout: Duration) -> Result<Vec<u8>, Error> {
        use std::os::unix::process::CommandExt;
        command
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or("native helper stdout is unavailable")?;
        let stderr = child
            .stderr
            .take()
            .ok_or("native helper stderr is unavailable")?;
        let output = std::thread::spawn(move || collect(stdout, 8 << 20));
        let diagnostic = std::thread::spawn(move || collect(stderr, 2048));
        let began = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if began.elapsed() >= timeout {
                if let Ok(pid) = i32::try_from(child.id()) {
                    let _ = nix::sys::signal::killpg(
                        nix::unistd::Pid::from_raw(pid),
                        nix::sys::signal::Signal::SIGKILL,
                    );
                }
                let _ = child.kill();
                let _ = child.wait();
                let _ = output.join();
                let _ = diagnostic.join();
                return Err(
                    "computer native action timed out; inspect the window before repeating input"
                        .into(),
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let bytes = output.join().map_err(|_| "native output worker failed")??;
        let errors = diagnostic
            .join()
            .map_err(|_| "native diagnostic worker failed")??;
        if !status.success() {
            return Err(format!(
                "computer native action failed: {}",
                String::from_utf8_lossy(&errors)
            )
            .into());
        }
        Ok(bytes)
    }
    fn collect(mut stream: impl Read, bound: usize) -> std::io::Result<Vec<u8>> {
        let mut retained = Vec::new();
        let mut chunk = [0; 8192];
        loop {
            let count = stream.read(&mut chunk)?;
            if count == 0 {
                return Ok(retained);
            }
            let keep = count.min(bound.saturating_sub(retained.len()));
            retained.extend_from_slice(&chunk[..keep]);
        }
    }
    pub fn run_post(
        mut command: Command,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        deadline: Instant,
    ) -> Result<Vec<u8>, Error> {
        use std::os::unix::process::CommandExt;
        check_post_wait(cancel, deadline)?;
        command
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let result = (|| {
            let mut stdout = child
                .stdout
                .take()
                .ok_or("native helper stdout is unavailable")?;
            let mut stderr = child
                .stderr
                .take()
                .ok_or("native helper stderr is unavailable")?;
            nonblocking(&stdout)?;
            nonblocking(&stderr)?;
            let mut output = Vec::new();
            let mut diagnostic = Vec::new();
            let mut output_done = false;
            let mut diagnostic_done = false;
            let mut status = None;
            loop {
                check_post_wait(cancel, deadline)?;
                if !output_done {
                    output_done = drain(&mut stdout, &mut output, 64 << 10)?;
                }
                if !diagnostic_done {
                    diagnostic_done = drain(&mut stderr, &mut diagnostic, 2048)?;
                }
                if status.is_none() {
                    status = child.try_wait()?;
                }
                if let Some(status) = status
                    && output_done
                    && diagnostic_done
                {
                    if !status.success() {
                        // no request payload or typed text is included in transport diagnostics.
                        return Err("computer native post helper exited unsuccessfully; dispatch may have occurred".into());
                    }
                    return Ok(output);
                }
                thread_sleep(deadline);
            }
        })();
        if let Err(error) = result {
            // kill only this owned helper group; a kill never proves that no event was posted.
            if let Ok(pid) = i32::try_from(child.id()) {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
            let _ = child.kill();
            let reap_deadline = Instant::now() + Duration::from_millis(250);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < reap_deadline => thread_sleep(reap_deadline),
                    _ => {
                        return Err(format!(
                            "{error}; native helper reaping unconfirmed; cleanup remains uncertain"
                        )
                        .into());
                    }
                }
            }
            return Err(error);
        }
        result
    }
    fn check_post_wait(
        cancel: Option<&std::sync::atomic::AtomicBool>,
        deadline: Instant,
    ) -> Result<(), Error> {
        if let Some(cancel) = cancel {
            crate::check(cancel, deadline)
        } else if Instant::now() >= deadline {
            Err("computer native release timed out; cleanup remains uncertain".into())
        } else {
            Ok(())
        }
    }
    fn thread_sleep(deadline: Instant) {
        std::thread::sleep(
            Duration::from_millis(2).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    fn nonblocking(pipe: &impl std::os::fd::AsFd) -> Result<(), Error> {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        let flags = OFlag::from_bits_truncate(fcntl(pipe, FcntlArg::F_GETFL)?);
        fcntl(pipe, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        Ok(())
    }
    fn drain(stream: &mut impl Read, retained: &mut Vec<u8>, bound: usize) -> Result<bool, Error> {
        let mut chunk = [0; 8192];
        // bound work per poll even if a broken helper continuously writes.
        for _ in 0..8 {
            match stream.read(&mut chunk) {
                Ok(0) => return Ok(true),
                Ok(count) => {
                    if count > bound.saturating_sub(retained.len()) {
                        return Err(
                            "native post output exceeds limit; dispatch may have occurred".into(),
                        );
                    }
                    retained.extend_from_slice(&chunk[..count]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(false)
    }
    pub fn post_call(
        helper: &Path,
        method: &str,
        data: &serde_json::Value,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        deadline: Instant,
    ) -> Result<serde_json::Value, Error> {
        let directory = crate::private_tempdir()?;
        let request = directory.path().join("request.json");
        std::fs::write(&request, serde_json::to_vec(data)?)?;
        let mut command = Command::new(helper);
        command.arg(method).arg(request);
        let bytes = run_post(command, cancel, deadline)?;
        serde_json::from_slice(&bytes).map_err(|_| "invalid native post response".into())
    }
    pub fn call(
        helper: &Path,
        method: &str,
        data: &serde_json::Value,
    ) -> Result<serde_json::Value, Error> {
        let directory = crate::private_tempdir()?;
        let request = directory.path().join("request.json");
        std::fs::write(&request, serde_json::to_vec(data)?)?;
        let mut command = Command::new(helper);
        command.arg(method).arg(request);
        let bytes = run(command, Duration::from_secs(5))?;
        let response: serde_json::Value = serde_json::from_slice(&bytes)?;
        if let Some(error) = response.get("error").and_then(serde_json::Value::as_str) {
            return Err(error.to_owned().into());
        }
        Ok(response)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::{Native, macos::run_post};
    use crate::{Backend, Input, PostFailure, Window};
    use std::{
        process::Command,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    #[test]
    fn checked_post_wait_observes_inflight_cancellation() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let setter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            signal.store(true, Ordering::Release);
        });
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 1"]);
        let began = Instant::now();
        let result = run_post(command, Some(&cancel), began + Duration::from_secs(3));
        setter.join().unwrap();
        eprintln!(
            "in-flight cancellation plus owned-helper reaping: {:?}",
            began.elapsed()
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("cancelled"), "{error}");
        assert!(began.elapsed() < Duration::from_millis(750));
    }

    #[test]
    fn post_wait_bounds_inherited_pipe_and_terminates_owned_group() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "sleep 1 & exit 0"]);
        let began = Instant::now();
        let result = run_post(command, None, began + Duration::from_millis(40));
        eprintln!(
            "inherited pipe timeout plus owned-helper reaping: {:?}",
            began.elapsed()
        );
        let error = result.unwrap_err().to_string();
        assert!(error.contains("timed out"), "{error}");
        assert!(began.elapsed() < Duration::from_millis(750));
    }

    #[test]
    fn release_wait_has_its_own_deadline_without_action_cancellation() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf true"]);
        let output = run_post(command, None, Instant::now() + Duration::from_secs(1)).unwrap();
        assert_eq!(output, b"true");
    }
    fn fixture(directory: &std::path::Path, body: &str) -> Native {
        use std::os::unix::fs::PermissionsExt;
        let helper = directory.join("post-helper");
        std::fs::write(&helper, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        Native { helper }
    }

    #[test]
    fn native_post_protocol_distinguishes_rejection_from_uncertain_transport() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let directory = crate::private_tempdir().unwrap();
        let input = Input {
            text: "private typed text".into(),
            ..Input::default()
        };
        assert!(super::classify_post(&serde_json::json!({"posted":true})).is_ok());
        match super::classify_post(&serde_json::json!({"posted":false,"error":"stale target"})) {
            Err(PostFailure::Rejected(error)) => assert_eq!(error.to_string(), "stale target"),
            other => panic!("unexpected classification: {other:?}"),
        }
        for value in [
            serde_json::json!({"error":"not an explicit rejection"}),
            serde_json::json!({"posted":true,"error":"contradictory response"}),
        ] {
            assert!(matches!(
                super::classify_post(&value),
                Err(PostFailure::Unknown(_))
            ));
        }
        // process startup has its own deadline tests; transport failures remain uncertain.
        for response in [
            "printf '%s' '{truncated'",
            "printf '%s' 'private typed text' >&2; exit 1",
            r#"printf '%s' '{"posted":false}'; printf '%70000s' ''"#,
        ]
        .iter()
        .enumerate()
        {
            let (index, body) = response;
            let mut native = fixture(directory.path(), body);
            let result = native.checked_post(
                &Window::default(),
                &input,
                &AtomicBool::new(false),
                Instant::now() + Duration::from_secs(1),
            );
            assert!(
                matches!(result,Err(PostFailure::Unknown(ref error)) if !error.to_string().contains(&input.text)),
                "transport case {index}: {result:?}"
            );
        }
    }

    #[test]
    fn native_release_requires_explicit_confirmation() {
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let directory = crate::private_tempdir().unwrap();
        let input = Input {
            kind: "key_up".into(),
            ..Input::default()
        };
        let mut native = fixture(directory.path(), "printf false");
        assert!(
            native
                .release(&input, Instant::now() + Duration::from_secs(1))
                .is_err()
        );
        let mut native = fixture(directory.path(), "printf true");
        native
            .release(&input, Instant::now() + Duration::from_secs(1))
            .unwrap();
    }
    #[test]
    fn native_driver_helper_counts_are_per_event_not_per_action() {
        use crate::{Computer, Request};
        use std::collections::HashMap;
        let _processes = crate::PROCESS_TESTS.lock().unwrap();
        let directory = crate::private_tempdir().unwrap();
        let window = Window {
            id: 1,
            pid: 123,
            birth: "fixture".into(),
            alpha: 1.,
            bounds: crate::Rect {
                x: 0.,
                y: 0.,
                width: 200.,
                height: 100.,
            },
            ..Window::default()
        };
        let body = format!(
            r#"
            printf '%s\n' "$1" >> "$0.calls"
            case "$1" in
            permissions) printf '%s' '{{"supported":true,"accessibility":true,"screen_capture":true,"post_events":true,"gui_session":true}}' ;;
            windows) printf '%s' '[{}]' ;;
            held) printf false ;;
            checked_post) printf '%s' '{{"posted":true}}' ;;
            *) printf true ;;
            esac
        "#,
            serde_json::to_string(&window).unwrap()
        );
        for (action, expected, posts) in [("click", 15, 3), ("type", 7, 2), ("press", 11, 4)] {
            let mut computer = Computer {
                backend: Some(Box::new(fixture(directory.path(), &body))),
                refs: HashMap::from([("owned".into(), window.clone())]),
                focused: "owned".into(),
            };
            let request = Request {
                action: action.into(),
                window: "owned".into(),
                text: if action == "type" {
                    "ab".into()
                } else {
                    String::new()
                },
                key: if action == "press" {
                    "Cmd+A".into()
                } else {
                    String::new()
                },
                ..Request::default()
            };
            let calls = directory.path().join("post-helper.calls");
            std::fs::write(&calls, "").unwrap();
            let began = Instant::now();
            computer.run(&request, &AtomicBool::new(false)).unwrap();
            let methods = std::fs::read_to_string(calls).unwrap();
            let methods = methods.lines().collect::<Vec<_>>();
            eprintln!(
                "owned protocol fixture {action}: {} helper launches, {posts} checked posts, {:?}; not native input latency",
                methods.len(),
                began.elapsed()
            );
            assert_eq!(methods.len(), expected);
            assert_eq!(
                methods
                    .iter()
                    .filter(|method| **method == "checked_post")
                    .count(),
                posts
            );
            assert!(!methods.contains(&"focused"));
        }
    }
}
