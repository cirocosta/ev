#![cfg(target_os = "macos")]

use ev_computer::{Computer, Observation, Request};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Fixture {
    directory: PathBuf,
    launcher: Child,
    identity: Value,
    sequence: u32,
}
impl Fixture {
    fn launch(root: &Path, bundle: &Path, name: &str) -> Self {
        let directory = root.join(name);
        fs::create_dir(&directory).unwrap();
        let launcher = Command::new("/usr/bin/open")
            .args(["-n", "-W", "-g", "-a"])
            .arg(bundle)
            .arg("--args")
            .arg(&directory)
            .spawn()
            .unwrap();
        let mut fixture = Self {
            directory,
            launcher,
            identity: Value::Null,
            sequence: 0,
        };
        fixture.identity = wait_json(&fixture.directory.join("ready.json"), |_| true);
        assert_eq!(fixture.identity["bundle"], bundle.to_str().unwrap());
        assert_eq!(
            fixture.identity["executable"],
            bundle.join("Contents/MacOS/fixture").to_str().unwrap()
        );
        assert_ne!(fixture.identity["birth"].as_str().unwrap(), "");
        let deadline = Instant::now() + Duration::from_secs(5);
        while fixture.command(json!({"op":"inspect"}))["finished"] != true {
            assert!(Instant::now() < deadline, "fixture did not finish launch");
        }
        fixture
    }
    fn command(&mut self, mut command: Value) -> Value {
        self.sequence += 1;
        command["sequence"] = self.sequence.into();
        let pending = self.directory.join("pending.json");
        fs::write(&pending, command.to_string()).unwrap();
        fs::rename(pending, self.directory.join("command.json")).unwrap();
        let reply = wait_json(&self.directory.join("reply.json"), |reply| {
            reply["sequence"] == self.sequence
        });
        for field in ["pid", "birth", "executable", "bundle", "window_id"] {
            assert_eq!(reply[field], self.identity[field], "owned {field} changed");
        }
        reply
    }
    fn assert_foreground(&mut self, window: &Value) {
        let state = self.command(json!({"op":"inspect"}));
        assert_eq!(
            state["foreground"], self.identity["pid"],
            "desktop interference"
        );
        assert_eq!(state["ax_pid"], self.identity["pid"]);
        assert_eq!(state["ax_x"].as_f64(), window["bounds"]["x"].as_f64());
        assert_eq!(state["ax_y"].as_f64(), window["bounds"]["y"].as_f64());
    }
    fn observe_readback(&mut self, expected: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let state = self.command(json!({"op":"inspect"}));
            if state["text"].as_str() == Some(expected) || Instant::now() >= deadline {
                return state;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn readback(&mut self, expected: &str) -> Value {
        let state = self.observe_readback(expected);
        let actual = state["text"].as_str().unwrap();
        assert_eq!(actual.len(), expected.len(), "readback byte length");
        assert_eq!(actual, expected, "exact UTF-8 readback");
        state
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        // quit is fixture-local IPC; never signal an app selected by name or title.
        let _ = fs::write(
            self.directory.join("command.json"),
            json!({"op":"quit","sequence":u32::MAX}).to_string(),
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = self.launcher.try_wait() {
                eprintln!(
                    "owned fixture PID={} stopped; open reaped {status}",
                    self.identity["pid"]
                );
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        eprintln!("fixture cleanup uncertain PID={}", self.identity["pid"]);
        let _ = self.launcher.kill();
        let _ = self.launcher.wait();
    }
}
fn wait_json(path: &Path, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Ok(bytes) = fs::read(path)
            && let Ok(value) = serde_json::from_slice(&bytes)
            && ready(&value)
        {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "fixture IPC deadline: {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}
fn execute(computer: &mut Computer, request: &Value) -> Observation {
    let request = Request::parse(request.to_string().as_bytes()).unwrap();
    let started = Instant::now();
    let result = computer.execute(&request, &AtomicBool::new(false)).unwrap();
    eprintln!(
        "native action={} focus={:?} screenshot={:?} bytes={} elapsed_ms={:.3}: {}",
        request.action,
        request.focus,
        request.screenshot,
        request.text.len(),
        started.elapsed().as_secs_f64() * 1000.0,
        if request.action == "windows" {
            "window discovery (unrelated titles omitted)"
        } else {
            &result.text
        }
    );
    assert!(!result.failed, "{}", result.text);
    result
}
fn own_window(windows: &Value, fixture: &Fixture) -> Value {
    let matches: Vec<_> = windows["windows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|window| window["pid"] == fixture.identity["pid"])
        .collect();
    assert_eq!(matches.len(), 1, "owned PID window unavailable/ambiguous");
    assert_eq!(matches[0]["id"], fixture.identity["window_id"]);
    matches[0].clone()
}

fn unicode_readbacks(
    computer: &mut Computer,
    first: &mut Fixture,
    second: &mut Fixture,
    a: &Value,
    root: &Path,
) -> Vec<&'static str> {
    let maximum_ascii = format!("{}END", "x".repeat(4093));
    let maximum_mixed = format!(
        "{}{}END",
        "🙂e\u{301}👩\u{200d}💻\n".repeat(214),
        "x".repeat(27)
    );
    assert_eq!(maximum_mixed.len(), 4096);
    let mut mismatches = Vec::new();
    for (trial, (label, text)) in [
        ("ascii", "native ASCII sentinel"),
        ("non-BMP", "🙂𝄞𐐷 END"),
        (
            "combining-ZWJ",
            "e\u{301} 👩\u{200d}💻 👨\u{200d}👩\u{200d}👧\u{200d}👦 END",
        ),
        ("newlines", "first\nsecond\nthird END"),
        ("maximum-ascii", maximum_ascii.as_str()),
        ("maximum-mixed", maximum_mixed.as_str()),
    ]
    .into_iter()
    .enumerate()
    {
        eprintln!("independent native trial {trial}: {label}");
        first.command(json!({"op":"clear"}));
        let result = execute(
            computer,
            &json!({"action":"type","window":a["window"],"focus":true,"screenshot":true,"text":text}),
        );
        assert_ne!(result.image, [] as [u8; 0]);
        assert!(image::load_from_memory(&result.image).is_ok());
        fs::write(root.join(format!("{trial}-{label}.png")), &result.image).unwrap();
        first.assert_foreground(a);
        let state = first.observe_readback(text);
        fs::write(
            root.join(format!("{trial}-{label}.json")),
            state.to_string(),
        )
        .unwrap();
        second.readback("");
        let actual = state["text"].as_str().unwrap();
        eprintln!(
            "app ingress {label}: count={} editor_first={} key_window={} app_active={}",
            state["ingress"].as_array().map_or(0, Vec::len),
            state["editor_first"],
            state["key_window"],
            state["app_active"]
        );
        let matches = actual == text;
        if !matches {
            mismatches.push(label);
        }
        eprintln!(
            "exact AppKit readback {label}: expected_bytes={} actual_bytes={} events={} {}",
            text.len(),
            actual.len(),
            state["events"].as_array().unwrap().len(),
            if matches { "PASS" } else { "FAIL" }
        );
    }
    mismatches
}

/// Real shared-desktop input. Run only with an idle desktop and OS permissions:
/// cargo test -p ev-computer --test native -- --ignored --nocapture --test-threads=1
#[test]
#[ignore = "takes focus and posts real input to two disposable owned AppKit apps"]
fn owned_native_unicode_and_combined_actions() {
    let temporary = tempfile::tempdir().unwrap();
    let root = if let Ok(path) = std::env::var("EV_COMPUTER_NATIVE_ARTIFACTS") {
        fs::create_dir_all(&path).unwrap();
        fs::canonicalize(path).unwrap()
    } else {
        temporary.path().to_path_buf()
    };
    let bundle = root.join("NativeFixture.app");
    fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    fs::write(bundle.join("Contents/Info.plist"), r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>fixture</string><key>CFBundleIdentifier</key><string>dev.ev.owned-native-fixture</string><key>CFBundleName</key><string>ev native fixture</string><key>CFBundlePackageType</key><string>APPL</string><key>NSHighResolutionCapable</key><true/></dict></plist>"#).unwrap();
    let source = root.join("native.swift");
    fs::write(&source, include_str!("support/native.swift")).unwrap();
    assert!(
        Command::new("/usr/bin/xcrun")
            .args(["swiftc", "-O"])
            .arg(source)
            .arg("-o")
            .arg(bundle.join("Contents/MacOS/fixture"))
            .status()
            .unwrap()
            .success()
    );
    let mut computer = Computer::new("owned-native-acceptance");
    let diagnostics = execute(&mut computer, &json!({"action":"diagnostics"}));
    let permissions: Value = serde_json::from_str(&diagnostics.text).unwrap();
    for permission in [
        "supported",
        "accessibility",
        "screen_capture",
        "post_events",
        "gui_session",
    ] {
        assert_eq!(permissions[permission], true, "missing {permission}");
    }
    let mut first = Fixture::launch(&root, &bundle, "first");
    let mut second = Fixture::launch(&root, &bundle, "second");
    let listed = execute(&mut computer, &json!({"action":"windows"}));
    let windows: Value = serde_json::from_str(&listed.text).unwrap();
    let a = own_window(&windows, &first);
    let b = own_window(&windows, &second);
    let capture = execute(
        &mut computer,
        &json!({"action":"screenshot","window":a["window"]}),
    );
    assert_ne!(capture.image, [] as [u8; 0]);
    fs::write(root.join("initial.png"), &capture.image).unwrap();
    let mismatches = unicode_readbacks(&mut computer, &mut first, &mut second, &a, &root);
    click_and_shortcut(&mut computer, &mut first, &a);
    cancel_after_ingress(&mut computer, &mut first, &a, &root);
    focus_theft(&mut computer, &mut first, &mut second, &a, &b, &root);
    assert!(
        mismatches == Vec::<&str>::new(),
        "exact native readback failed: {mismatches:?}"
    );
}

fn click_and_shortcut(computer: &mut Computer, first: &mut Fixture, a: &Value) {
    // a fixed current-only workload; this is not a before/after benchmark.
    let button = first.command(json!({"op":"inspect"}));
    execute(
        computer,
        &json!({"action":"click","window":a["window"],"x":button["button_x"],"y":button["button_y"]}),
    );
    first.assert_foreground(a);
    assert_eq!(first.command(json!({"op":"inspect"}))["clicks"], 1);
    first.command(json!({"op":"clear"}));
    execute(
        computer,
        &json!({"action":"type","window":a["window"],"text":"ab"}),
    );
    first.readback("ab");
    execute(
        computer,
        &json!({"action":"press","window":a["window"],"key":"Cmd+A"}),
    );
    first.assert_foreground(a);
    let selected = first.command(json!({"op":"inspect"}));
    assert_eq!(selected["text"], "ab");
    assert_eq!(selected["selection_location"], 0);
    assert_eq!(selected["selection_length"], 2);
}

fn cancel_after_ingress(computer: &mut Computer, first: &mut Fixture, a: &Value, root: &Path) {
    first.command(json!({"op":"clear"}));
    let sentinel = format!("cancel-{}-🙂", std::process::id());
    first.command(json!({"op":"sentinel", "text":sentinel}));
    let marker = first.directory.join("ingress-marker");
    let cancelled = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&cancelled);
    let expected = sentinel.clone();
    let watcher = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if fs::read_to_string(&marker).ok().as_deref() == Some(expected.as_str()) {
                signal.store(true, Ordering::Release);
                return true;
            }
            thread::sleep(Duration::from_millis(1));
        }
        false
    });
    let request = Request::parse(
        json!({"action":"type","window":a["window"],"text":sentinel})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let result = computer.execute(&request, &cancelled);
    assert!(watcher.join().unwrap(), "ingress marker not observed");
    let error = result.unwrap_err().to_string();
    eprintln!("ingress-driven cancellation: {error}");
    assert!(error.contains("input unknown"), "{error}");
    assert!(error.contains("cleanup release posts confirmed"), "{error}");
    first.assert_foreground(a);
    let state = first.readback(&sentinel);
    let ingress = state["ingress"].as_array().unwrap();
    assert!(
        ingress
            .iter()
            .any(|event| event["kind"] == "down" && event["text"] == sentinel)
    );
    assert!(ingress.iter().any(|event| event["kind"] == "up"));
    fs::write(root.join("cancellation.json"), state.to_string()).unwrap();
}

fn focus_theft(
    computer: &mut Computer,
    first: &mut Fixture,
    second: &mut Fixture,
    a: &Value,
    b: &Value,
    root: &Path,
) {
    first.command(json!({"op":"clear"}));
    second.command(json!({"op":"clear"}));
    first.command(
        json!({"op":"theft","pid":second.identity["pid"],"birth":second.identity["birth"]}),
    );
    let payload = "steal🙂END";
    let request = Request::parse(
        json!({"action":"type","window":a["window"],"focus":true,"text":payload})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let result = computer.execute(&request, &AtomicBool::new(false));
    let error = result.unwrap_err().to_string();
    eprintln!("deliberate owned focus theft: {error}");
    assert!(error.contains("input partial"), "{error}");
    assert!(error.contains("cleanup release posts confirmed"), "{error}");
    second.assert_foreground(b);
    first.readback(payload);
    let other = second.readback("");
    for event in other["events"].as_array().unwrap() {
        assert_ne!(
            event["text"], payload,
            "cleanup leaked prompt to other fixture"
        );
    }
    fs::write(root.join("focus-theft-other.json"), other.to_string()).unwrap();
    eprintln!("owned focus theft cleanup: other fixture text empty, no payload event PASS");
}
