use crate::{Backend, Error, Input, Permissions, Point, Rect, Window};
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
    fn post(&mut self, input: &Input) -> Result<(), Error> {
        self.call("post", &serde_json::to_value(input)?)?;
        Ok(())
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
mod macos {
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
