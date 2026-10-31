#![cfg(target_os = "macos")]

use std::{
    io::{BufRead, BufReader, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Helper {
    child: Child,
    io: BufReader<UnixStream>,
}
impl Helper {
    fn start(binary: &Path) -> Self {
        let (parent, child) = UnixStream::pair().unwrap();
        parent
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        parent
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let child = Command::new(binary)
            .stdin(Stdio::from(OwnedFd::from(child.try_clone().unwrap())))
            .stdout(Stdio::from(OwnedFd::from(child)))
            .spawn()
            .unwrap();
        Self {
            child,
            io: BufReader::new(parent),
        }
    }
    fn write(&mut self, bytes: &[u8]) {
        self.io.get_mut().write_all(bytes).unwrap();
    }
    fn response(&mut self) -> serde_json::Value {
        let mut line = String::new();
        self.io.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
    fn reply(&mut self) {
        assert_eq!(self.response(), serde_json::json!({"data":true}));
    }
    fn finish(&mut self, code: i32) {
        self.io
            .get_mut()
            .shutdown(std::net::Shutdown::Write)
            .unwrap();
        let mut remaining = Vec::new();
        self.io.read_to_end(&mut remaining).unwrap();
        assert!(
            remaining.is_empty(),
            "unexpected extra reply: {remaining:?}"
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert_eq!(status.code(), Some(code));
                break;
            }
            assert!(Instant::now() < deadline, "helper did not exit");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn compiled_helper() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("main.swift");
    let binary = directory.path().join("ax-helper");
    std::fs::write(
        &source,
        format!(
            "{}\n{}",
            include_str!("../assets/computer.swift"),
            include_str!("../assets/accessibility.swift")
        ),
    )
    .unwrap();
    assert!(
        Command::new("/usr/bin/xcrun")
            .args(["swiftc", "-O", "-D", "COMPUTER_FOCUS_TESTS"])
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    (directory, binary)
}

#[test]
fn production_accessibility_preserves_native_failure_diagnostics() {
    let (_directory, binary) = compiled_helper();
    let mut helper = Helper::start(&binary);
    let request = serde_json::json!({
        "op":"input_event",
        "data":{"input":{"kind":"unsupported","point":{"x":0,"y":0},
            "button":0,"count":0,"key":0,"flags":0,"text":"","dx":0,"dy":0}}
    });
    helper.write(format!("{request}\n").as_bytes());
    let error = helper.response();
    assert_eq!(error["error"]["code"], "ACTION_FAILED");
    assert_eq!(error["error"]["message"], "unsupported native input");
    assert_eq!(error["error"]["dispatched"], false);
    helper.finish(0);
}

#[test]
fn production_accessibility_framing_is_bounded_and_preserves_message_order() {
    let (_directory, binary) = compiled_helper();
    // retain touches only the helper's empty object store, never the desktop.
    let request = br#"{"op":"retain","data":{"ids":[]}}"#;
    let frame = |size: usize| {
        let mut frame = request.to_vec();
        frame.resize(size, b' ');
        frame.push(b'\n');
        frame
    };
    let mut helper = Helper::start(&binary);
    helper.write(&frame(request.len()));
    helper.reply(); // stdin stays open: a short request must not wait to fill a chunk.
    let mut pipelined = frame(request.len());
    pipelined.extend_from_slice(b"{\"op\":\"unknown\"}\n");
    pipelined.extend_from_slice(&frame(request.len()));
    helper.write(&pipelined);
    helper.reply();
    let error = helper.response();
    assert_eq!(error["error"]["code"], "INVALID_ARGS");
    assert_eq!(error["error"]["dispatched"], false);
    helper.reply();
    helper.write(&frame(150_000));
    helper.write(&frame(150_000));
    helper.reply();
    helper.reply();
    helper.finish(0);

    let mut helper = Helper::start(&binary);
    for chunk in request.chunks(3) {
        helper.write(chunk);
    }
    helper
        .io
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let error = helper.io.read(&mut [0]).unwrap_err();
    assert!(matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ));
    helper
        .io
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    helper.write(b"\n");
    helper.reply();
    helper.write(&frame(256 * 1024));
    helper.reply();
    helper.finish(0);

    for trailing_newline in [false, true] {
        let mut helper = Helper::start(&binary);
        helper.write(&frame(request.len()));
        helper.reply();
        let mut oversized = frame(256 * 1024 + 1);
        if !trailing_newline {
            oversized.pop();
        }
        helper.write(&oversized);
        helper.finish(2);
    }
    for size in [request.len(), 256 * 1024] {
        let mut helper = Helper::start(&binary);
        helper.write(&frame(request.len()));
        helper.reply();
        let mut partial = frame(size);
        partial.pop();
        helper.write(&partial);
        helper.finish(0);
    }
}
