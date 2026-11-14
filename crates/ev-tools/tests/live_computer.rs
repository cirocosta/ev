//! Opt-in native acceptance through ev's real tool admission, dispatch and blob path.
use ev_protocol::model::{Attachment, ToolCall};
use ev_tools::{ToolSet, integrations::ComputerTools};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
struct Fixture {
    root: PathBuf,
    process: Child,
    app: String,
    original_pid: Option<i32>,
    relaunched: bool,
    temporary: Option<tempfile::TempDir>,
}
fn temporary_fixture() -> tempfile::TempDir {
    #[cfg(target_os = "macos")]
    {
        // Launch Services does not resolve our bundles from the OS temporary directory.
        let base =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.agi.local/computer-fixtures");
        fs::create_dir_all(&base).unwrap();
        tempfile::tempdir_in(fs::canonicalize(base).unwrap()).unwrap()
    }
    #[cfg(not(target_os = "macos"))]
    tempfile::tempdir().unwrap()
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::write(self.root.join("quit"), "");
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            let initial_exited = matches!(self.process.try_wait(), Ok(Some(_)));
            let relaunched_exited = !self.relaunched
                || fs::read(self.root.join("state.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .and_then(|v| v["pid"].as_i64())
                    .and_then(|pid| i32::try_from(pid).ok())
                    .filter(|pid| Some(*pid) != self.original_pid)
                    .is_some_and(|pid| {
                        matches!(
                            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
                            Err(nix::errno::Errno::ESRCH)
                        )
                    });
            if initial_exited && relaunched_exited {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.process.kill();
        let _ = self.process.wait();
        // a delayed launcher/app must still find quit after an assertion unwinds.
        // never signal a detached numeric PID whose identity may have changed.
        if let Some(temporary) = self.temporary.take() {
            let _ = temporary.keep();
        }
        eprintln!(
            "fixture cleanup could not confirm exit; retained quit marker at {}",
            self.root.display()
        );
    }
}
fn state(root: &Path, predicate: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(5);
    let mut last = Value::Null;
    loop {
        if let Ok(bytes) = fs::read(root.join("state.json"))
            && let Ok(value) = serde_json::from_slice(&bytes)
            && predicate(&value)
        {
            return value;
        }
        if let Ok(bytes) = fs::read(root.join("state.json")) {
            last = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        }
        assert!(
            Instant::now() < end,
            "independent fixture readback timeout at {}: {last}",
            root.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn launch(root: &Path, kind: &str, temporary: tempfile::TempDir) -> Fixture {
    let instance = format!(
        "{}.{}",
        std::process::id(),
        root.file_name()
            .unwrap()
            .to_string_lossy()
            .trim_start_matches('.')
    );
    let app = if cfg!(target_os = "macos") {
        format!("dev.ev.accessibility.fixture.{instance}")
    } else {
        format!("dev.ev.accessibility.fixture-{instance}.desktop")
    };
    #[cfg(target_os = "macos")]
    let process = {
        assert_eq!(kind, "macos");
        let bundle = root.join("AccessibleFixture.app");
        let bin = bundle.join("Contents/MacOS");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bundle.join("Contents/Info.plist"),r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>fixture</string><key>CFBundleIdentifier</key><string>dev.ev.accessibility.fixture</string><key>CFBundleName</key><string>ev accessibility fixture</string><key>CFBundlePackageType</key><string>APPL</string><key>NSHighResolutionCapable</key><true/></dict></plist>"#).unwrap();
        let plist = bundle.join("Contents/Info.plist");
        assert!(
            Command::new("/usr/bin/plutil")
                .args(["-replace", "CFBundleIdentifier", "-string", &app])
                .arg(&plist)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("/usr/bin/plutil")
                .args(["-insert", "EVFixtureRoot", "-string"])
                .arg(root)
                .arg(&plist)
                .status()
                .unwrap()
                .success()
        );
        let source = root.join("fixture.swift");
        fs::write(&source, include_str!("support/desktop.swift")).unwrap();
        assert!(
            Command::new("/usr/bin/xcrun")
                .args(["swiftc", "-O"])
                .arg(source)
                .arg("-o")
                .arg(bin.join("fixture"))
                .status()
                .unwrap()
                .success()
        );
        // launch resolves installed identifiers; temporary bundles need explicit registration.
        assert!(Command::new("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister")
            .arg("-f").arg(&bundle).status().unwrap().success());
        Command::new("/usr/bin/open")
            .args(["-n", "-W", "-g", "-a"])
            .arg(bundle)
            .arg("--args")
            .arg(root)
            .spawn()
            .unwrap()
    };
    #[cfg(target_os = "linux")]
    let process = {
        let source = root.join("fixture.py");
        fs::write(&source, include_str!("support/desktop.py")).unwrap();
        let entries =
            PathBuf::from(std::env::var_os("HOME").unwrap()).join(".local/share/applications");
        fs::create_dir_all(&entries).unwrap();
        let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('\"', "\\\""));
        fs::write(entries.join(&app),format!("[Desktop Entry]\nType=Application\nName=ev owned accessibility fixture\nExec=/usr/bin/python3 {} {} {}\nTerminal=false\n",quote(source.to_str().unwrap()),quote(root.to_str().unwrap()),kind)).unwrap();

        Command::new("/usr/bin/python3")
            .arg(source)
            .arg(root)
            .arg(kind)
            .spawn()
            .unwrap()
    };
    let mut fixture = Fixture {
        root: root.into(),
        process,
        app,
        original_pid: None,
        relaunched: false,
        temporary: Some(temporary),
    };
    fixture.original_pid = state(root, |_| true)["pid"]
        .as_i64()
        .and_then(|pid| i32::try_from(pid).ok());
    fixture
}

#[test]
#[ignore = "launches an owned GUI fixture and proves cleanup during assertion unwind"]
fn relaunched_fixture_cleanup_survives_unwind() {
    let temporary = temporary_fixture();
    let root = temporary.path().to_path_buf();
    let kind = std::env::var("EV_COMPUTER_FIXTURE").unwrap_or_else(|_| {
        if cfg!(target_os = "macos") {
            "macos"
        } else {
            "gtk"
        }
        .into()
    });
    let mut fixture = launch(&root, &kind, temporary);
    let tools =
        ToolSet::new(root.clone(), BTreeMap::new()).with_extension(Arc::new(ComputerTools::new(
            "cleanup-probe",
            Arc::new(|_| panic!("no capture in cleanup probe")),
        )));
    let mut driver = Driver {
        tools,
        root: root.clone(),
        sequence: 0,
    };
    let title = format!(
        "ev accessible {} fixture",
        if kind == "macos" {
            "macOS"
        } else if kind == "qt" {
            "Qt"
        } else {
            "GTK"
        }
    );
    let windows = driver.call(json!({"action":"wait_window","title":title,"timeout_ms":30000}));
    driver.call(json!({"action":"close_app","window":windows["windows"][0]["window"]}));
    let end = Instant::now() + Duration::from_secs(3);
    while fixture.process.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    fixture.relaunched = true;
    driver.call(json!({"action":"launch","app":fixture.app}));
    let pid = state(&root, |v| {
        v["pid"].as_i64() != fixture.original_pid.map(i64::from)
    })["pid"]
        .as_i64()
        .unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _guard = fixture;
        panic!("owned fixture cleanup probe");
    }));
    assert!(result.is_err());
    assert!(
        matches!(
            nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap()),
                None
            ),
            Err(nix::errno::Errno::ESRCH)
        ),
        "relaunched fixture survived unwind"
    );
    assert!(
        !root.exists(),
        "successful cleanup should release temporary scratch"
    );
    driver.tools.close();
}
struct Driver {
    tools: ToolSet,
    root: PathBuf,
    sequence: usize,
}
impl Driver {
    fn call(&mut self, args: Value) -> Value {
        let result = self.invoke(args);
        assert_eq!(result["ok"], true, "computer tool failed: {result}");
        result["data"].clone()
    }
    fn error(&mut self, args: Value, code: &str) {
        let result = self.invoke(args);
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"]["code"], code);
    }
    fn invoke(&mut self, args: Value) -> Value {
        self.sequence += 1;
        let call = ToolCall {
            id: format!("computer-{}", self.sequence),
            name: "computer".into(),
            arguments: args,
        };
        let effect = self.tools.effect(&call).unwrap();
        let began = Instant::now();
        let result = self.tools.execute(&call, &AtomicBool::new(false));
        let value: Value = serde_json::from_str(&result.text)
            .unwrap_or_else(|_| panic!("non-JSON tool result: {}", result.text));
        let mut retained = value.clone();
        if call.arguments["action"] == "windows" {
            let all = retained["data"]["windows"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            retained["data"]["windows"] = all
                .into_iter()
                .filter(|w| {
                    w["title"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("ev accessible"))
                })
                .collect();
        }
        fs::write(self.root.join(format!("call-{:02}.json",self.sequence)),json!({"call":call.arguments,"effect":effect,"result":retained,"attachments":result.attachments,"elapsed_ms":began.elapsed().as_millis()}).to_string()).unwrap();
        eprintln!(
            "computer tool call {} action={} ok={} elapsed_ms={}",
            self.sequence,
            call.arguments["action"],
            value["ok"],
            began.elapsed().as_millis()
        );
        assert_eq!(result.failed, value["ok"] == false);
        value
    }
    fn find(&mut self, w: &Value, name: &str, role: Option<&str>) -> Value {
        let mut args =
            json!({"action":"find","window":w,"name":name,"match":"exact","projection":"compact"});
        if let Some(role) = role {
            args["role"] = role.into();
        }
        let data = self.call(args);
        let nodes = data["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 1, "ambiguous fixture target {name}: {data}");
        nodes[0]["ref"].clone()
    }
}
#[test]
#[ignore = "moves focus and posts real input only to a disposable owned fixture; needs graphical session and OS permissions"]
#[allow(clippy::too_many_lines)] // keep the ordered end-to-end acceptance scenario visible together.
fn accessible_workflow_through_ev_tool_calls() {
    let temporary = temporary_fixture();
    let root = std::env::var_os("EV_COMPUTER_LIVE_ARTIFACTS")
        .map_or_else(|| temporary.path().to_path_buf(), PathBuf::from);
    fs::create_dir_all(&root).unwrap();
    let root = root.join(format!(
        "run-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let kind = std::env::var("EV_COMPUTER_FIXTURE").unwrap_or_else(|_| {
        if cfg!(target_os = "macos") {
            "macos".into()
        } else {
            "gtk".into()
        }
    });
    let mut fixture = launch(&root, &kind, temporary);
    let blobs = root.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let serial = count.clone();
    let tools =
        ToolSet::new(root.clone(), BTreeMap::new()).with_extension(Arc::new(ComputerTools::new(
            "live-accessibility",
            Arc::new(move |bytes| {
                let (_, width, height) = ev_computer::clean_png(bytes)
                    .map_err(|e| ev_tools::ToolError(e.to_string()))?;
                let name = format!("capture-{}.png", serial.fetch_add(1, Ordering::Relaxed));
                fs::write(blobs.join(&name), bytes)?;
                Ok(Attachment {
                    r#ref: name,
                    mime: "image/png".into(),
                    size: i64::try_from(bytes.len()).unwrap(),
                    width: i64::from(width),
                    height: i64::from(height),
                    ..Default::default()
                })
            }),
        )));
    let mut driver = Driver {
        tools,
        root: root.clone(),
        sequence: 0,
    };
    let diagnostics = driver.call(json!({"action":"diagnostics","timeout_ms":30000}));
    fs::write(root.join("diagnostics.json"), diagnostics.to_string()).unwrap();
    let title = if kind == "macos" {
        "ev accessible macOS fixture"
    } else if kind == "qt" {
        "ev accessible Qt fixture"
    } else {
        "ev accessible GTK fixture"
    };
    let windows = driver.call(json!({"action":"wait_window","title":title,"timeout_ms":30000}));
    let listed = windows["windows"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    let window = listed[0]["window"].clone();
    // the row names the fixture's own process, and that pid alone selects it.
    let pid = state(&root, |_| true)["pid"].clone();
    assert_eq!(listed[0]["pid"], pid);
    assert!(listed[0]["app_path"].is_string(), "{}", listed[0]);
    let by_pid = driver.call(json!({"action":"wait_window","pid":pid,"timeout_ms":30000}));
    assert!(
        by_pid["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["window"] == window),
        "{by_pid}"
    );
    if kind == "macos" {
        let row = driver.find(&window, "Row 0", Some("label"));
        let row = driver.call(json!({"action":"get","ref":row}));
        assert_eq!(row["name"], "Row 0");
        assert_eq!(row["value"], "Row 0");
        assert_eq!(row["name_truncated"], false);
    }
    let original_pid = state(&root, |_| true)["pid"].clone();
    driver.call(json!({"action":"close_app","window":window}));
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        if fixture.process.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            Instant::now() < end,
            "fixture did not close after tool request"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    fixture.relaunched = true;
    driver.call(json!({"action":"launch","app":fixture.app}));
    let relaunched = state(&root, |v| v["pid"] != original_pid);
    fs::write(root.join("launch-readback.json"), relaunched.to_string()).unwrap();
    let windows = driver.call(json!({"action":"wait_window","title":title,"timeout_ms":30000}));
    let window = windows["windows"][0]["window"].clone();
    let initial = driver.call(json!({"action":"snapshot","window":window}));
    let full = driver.call(
        json!({"action":"snapshot","window":window,"depth":1,"max_nodes":20,"projection":"full"}),
    );
    let compact = driver.call(json!({"action":"snapshot","window":window,"depth":1,"max_nodes":20,"projection":"compact"}));
    for field in ["visited", "returned", "complete", "truncated", "reason"] {
        assert_eq!(compact[field], full[field]);
    }
    for (row, expected) in compact["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .zip(full["nodes"].as_array().unwrap())
    {
        let mut restored = row.clone();
        let fields = restored.as_object_mut().unwrap();
        fields.entry("name_truncated").or_insert(json!(false));
        fields.entry("value").or_insert(Value::Null);
        fields.entry("states").or_insert(json!({}));
        fields.entry("actions").or_insert(json!([]));
        restored["ref"] = expected["ref"].clone();
        assert_eq!(restored, *expected);
    }
    assert!(compact.to_string().len() < full.to_string().len());
    eprintln!(
        "owned fixed-work snapshot bytes: full={} compact={} visits={}",
        full.to_string().len(),
        compact.to_string().len(),
        compact["visited"]
    );
    if kind == "macos" {
        let area = initial["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["role"] == "scroll_area")
            .unwrap();
        assert!(
            area["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|action| action == "scroll")
        );
        let before = state(&root, |_| true)["scroll"].clone();
        let boundary =
            driver.call(json!({"action":"scroll","ref":area["ref"],"direction":"down","steps":3}));
        assert_eq!(boundary["already_satisfied"], true);
        assert_eq!(boundary["at_boundary"], true);
        assert_eq!(boundary["delivery"], "not_delivered");
        assert_eq!(boundary["retry_safe"], true);
        assert_eq!(boundary["steps_delivered"], 0);
        let replied = state(&root, |_| true)["sample"].as_u64().unwrap();
        let after = state(&root, |value| {
            value["sample"]
                .as_u64()
                .is_some_and(|sample| sample > replied)
        });
        assert_eq!(after["scroll"], before);
    }
    let button = driver.find(&window, "Activate", Some("button"));
    driver.error(json!({"action":"toggle","ref":button}), "UNSUPPORTED");
    if kind != "macos" {
        driver.error(json!({"action":"find","window":window,"role":"button","name":"Activate","state":"!expanded"}),"ELEMENT_NOT_FOUND");
    }
    assert_eq!(state(&root, |_| true)["clicks"], 0);
    driver.call(json!({"action":"click","ref":button}));
    let clicked = state(&root, |v| v["clicks"] == 1);
    fs::write(
        root.join("semantic-click-readback.json"),
        clicked.to_string(),
    )
    .unwrap();
    let editor = driver.find(&window, "Editor", None);
    driver.call(json!({"action":"set_value","ref":editor,"text":"aé😀z"}));
    state(&root, |v| v["text"] == "aé😀z");
    driver.call(json!({"action":"focus_window","window":window}));
    driver.call(json!({"action":"focus_element","ref":editor}));
    driver.call(json!({"action":"press","key":if kind=="macos"{"Cmd+A"}else{"Ctrl+A"}}));
    let selected = state(&root, |v| {
        v["selection"]
            .as_array()
            .is_some_and(|s| s.iter().any(|v| v.as_i64().is_some_and(|n| n > 0)))
    });
    fs::write(root.join("selection-readback.json"), selected.to_string()).unwrap();
    driver.call(json!({"action":"type","ref":editor,"text":"hé😀 replaced"}));
    let text = state(&root, |v| v["text"] == "hé😀 replaced");
    fs::write(
        root.join("unicode-selection-readback.json"),
        text.to_string(),
    )
    .unwrap();
    let property = driver.call(json!({"action":"get","ref":editor}));
    assert_eq!(property["value"], "hé😀 replaced");
    let check = driver.find(&window, "Option", None);
    driver.call(json!({"action":"check","ref":check}));
    state(&root, |v| v["checked"] == true);
    let noop = driver.call(json!({"action":"check","ref":check}));
    assert_eq!(noop["already_satisfied"], true);
    driver.call(json!({"action":"wait","window":window,"name":"Option","state":"checked"}));
    let bars = driver.call(json!({"action":"find","window":window,"role":"scroll_bar"}));
    let bar = bars["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| {
            n["states"]["visible"] == true
                && n["actions"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == "scroll"))
        })
        .unwrap_or_else(|| panic!("no semantic scroll bar: {bars}"))["ref"]
        .clone();
    let before = state(&root, |_| true)["scroll"].as_f64().unwrap();
    driver.call(json!({"action":"scroll","ref":bar,"direction":if kind=="macos"{"up"}else{"down"},"steps":3}));
    let scroll = state(&root, |v| {
        v["scroll"]
            .as_f64()
            .is_some_and(|n| (n - before).abs() > 0.1)
    });
    fs::write(root.join("scroll-readback.json"), scroll.to_string()).unwrap();
    let capture = driver.call(json!({"action":"screenshot","window":window}));
    assert!(capture["pixel_width"].as_u64().unwrap() > 100);
    assert_eq!(count.load(Ordering::Relaxed), 1);
    physical_workflow(&mut driver, &window, &button, &editor, &kind);
    let capture = driver.call(json!({"action":"screenshot","window":window}));
    assert!(capture["pixels_per_point_x"].as_f64().unwrap() > 0.0);
    assert_eq!(count.load(Ordering::Relaxed), 2);
    let window = long_text_and_identity(&mut driver, &window, &editor, &kind);
    paged_siblings(&mut driver, &window, &kind);
    driver.call(json!({"action":"close_app","window":window}));
    let pid = i32::try_from(relaunched["pid"].as_i64().unwrap()).unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    while nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok() {
        assert!(
            Instant::now() < end,
            "launched fixture process remained after graceful close"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    driver.tools.close();
    fs::write(root.join("acceptance.json"),json!({"passed":true,"toolkit":kind,"calls":driver.sequence,"route":"ToolSet.effect -> ToolSet.execute -> ComputerTools -> native adapter","independent_readbacks":["click count","exact Unicode text after selection replacement","checked state","scroll movement"],"capture_validated":true}).to_string()).unwrap();
    eprintln!(
        "live tool acceptance PASS toolkit={kind} artifacts={}",
        root.display()
    );
    drop(fixture);
}

fn paged_siblings(driver: &mut Driver, window: &Value, kind: &str) {
    fs::write(driver.root.join("large-tree"), "").unwrap();
    state(&driver.root, |v| v["rows"] == 600);
    let mut parent = driver.find(
        window,
        if kind == "macos" {
            "Scrollable content"
        } else {
            "Rows"
        },
        None,
    );
    let mut offset = 0;
    let mut rows = Vec::new();
    let mut target = None;
    loop {
        let page = driver.call(json!({"action":"snapshot","window":window,"mode":"subtree","root":parent,"child_offset":offset}));
        assert!(page["visited"].as_u64().unwrap() <= 500);
        parent = page["nodes"][0]["ref"].clone();
        for node in page["nodes"].as_array().unwrap().iter().skip(1) {
            let text = node["value"]
                .as_str()
                .or_else(|| node["name"].as_str())
                .unwrap_or("");
            if let Some(index) = text
                .strip_prefix("Row ")
                .and_then(|s| s.parse::<u32>().ok())
            {
                rows.push(index);
                if index == 550 {
                    target = Some(node["ref"].clone());
                }
            }
        }
        if let Some(next) = page["next_child_offset"].as_u64() {
            assert!(next > offset);
            offset = next;
        } else {
            break;
        }
    }
    assert_eq!(rows, (0..600).collect::<Vec<_>>());
    let value = driver.call(json!({"action":"get","ref":target.unwrap()}));
    assert!(value["name"] == "Row 550" || value["value"] == "Row 550");
    fs::write(driver.root.join("pagination-readback.json"), json!({"direct_rows":rows.len(),"target":550,"all_rows_in_order":true,"target_ref_get":value}).to_string()).unwrap();
}

fn physical_workflow(
    driver: &mut Driver,
    window: &Value,
    button: &Value,
    editor: &Value,
    kind: &str,
) {
    let bounds = driver.call(json!({"action":"get","ref":button}))["bounds"].clone();
    let windows = driver.call(json!({"action":"windows"}));
    let win = windows["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["window"] == *window)
        .unwrap()["bounds"]
        .clone();
    let x = bounds["x"].as_f64().unwrap() - win["x"].as_f64().unwrap()
        + bounds["width"].as_f64().unwrap() / 2.0;
    let y = bounds["y"].as_f64().unwrap() - win["y"].as_f64().unwrap()
        + bounds["height"].as_f64().unwrap() / 2.0;
    driver.call(json!({"action":"physical_click","window":window,"space":"window","x":x,"y":y}));
    state(&driver.root, |v| v["clicks"] == 2);
    driver.call(json!({"action":"focus_element","ref":editor}));
    driver.call(json!({"action":"press","key":if kind=="macos"{"Cmd+A"}else{"Ctrl+A"}}));
    driver.call(json!({"action":"physical_type","text":"physical ASCII"}));
    let result = state(&driver.root, |v| v["text"] == "physical ASCII");
    fs::write(
        driver.root.join("physical-text-readback.json"),
        result.to_string(),
    )
    .unwrap();
    if kind == "macos" {
        for (index, payload) in [
            "é😀𝄞 e\u{301}👩\u{200d}💻".to_owned(),
            format!("{}END", "x".repeat(4093)),
        ]
        .iter()
        .enumerate()
        {
            driver.call(json!({"action":"press","key":"Cmd+A"}));
            driver.call(json!({"action":"physical_type","text":payload}));
            let exact = state(&driver.root, |v| v["text"].as_str() == Some(payload));
            fs::write(
                driver.root.join(format!("physical-unicode-{index}.json")),
                exact.to_string(),
            )
            .unwrap();
        }
    }
    let pane = driver.find(window, "Scrollable content", None);
    let bounds = driver.call(json!({"action":"get","ref":pane}))["bounds"].clone();
    let x = bounds["x"].as_f64().unwrap() - win["x"].as_f64().unwrap()
        + bounds["width"].as_f64().unwrap() / 2.0;
    let y = bounds["y"].as_f64().unwrap() - win["y"].as_f64().unwrap()
        + bounds["height"].as_f64().unwrap() / 2.0;
    let before = state(&driver.root, |_| true)["scroll"].as_f64().unwrap();
    driver.call(json!({"action":"physical_scroll","window":window,"space":"window","x":x,"y":y,"direction":"down","steps":2}));
    let moved = state(&driver.root, |v| {
        v["scroll"]
            .as_f64()
            .is_some_and(|s| (s - before).abs() > 0.1)
    });
    fs::write(
        driver.root.join("physical-scroll-readback.json"),
        moved.to_string(),
    )
    .unwrap();
    // same-window guarded drag: down at the button, drop on the label surface.
    same_window_drag(driver, window, &win, button);
}

fn same_window_drag(driver: &mut Driver, window: &Value, win: &Value, button: &Value) {
    let label_name = format!("Activated {}", state(&driver.root, |_| true)["clicks"]);
    let label = driver.find(window, &label_name, None);
    // native buttons run their own tracking loop, hiding drag/up events from
    // the fixture's local monitor; the inert surface exposes every event.
    let source = if cfg!(target_os = "macos") {
        driver.find(window, "Drag source", None)
    } else {
        button.clone()
    };
    let button_bounds = driver.call(json!({"action":"get","ref":source}))["bounds"].clone();
    let label_bounds = driver.call(json!({"action":"get","ref":label}))["bounds"].clone();
    let center = |element: &Value| {
        json!({
            "x": element["x"].as_f64().unwrap() - win["x"].as_f64().unwrap()
                + element["width"].as_f64().unwrap() / 2.0,
            "y": element["y"].as_f64().unwrap() - win["y"].as_f64().unwrap()
                + element["height"].as_f64().unwrap() / 2.0,
        })
    };
    let anchor = center(&button_bounds);
    let drop = center(&label_bounds);
    let mid = json!({
        "x": anchor["x"].as_f64().unwrap().midpoint(drop["x"].as_f64().unwrap()),
        "y": anchor["y"].as_f64().unwrap().midpoint(drop["y"].as_f64().unwrap()),
    });
    let points = vec![anchor, mid, drop];
    let before = state(&driver.root, |_| true);
    let drag = driver
        .call(json!({"action":"physical_drag","window":window,"space":"window","points":points}));
    assert_eq!(drag["delivery"], "delivered_unverified");
    assert_eq!(drag["posts_delivered"], 5);
    assert_eq!(drag["pointer_moved"], true);
    let base_drops = before["drops"].as_u64().unwrap();
    let base_downs = before["downs"].as_u64().unwrap();
    let base_drags = before["drags"].as_u64().unwrap();
    let base_ups = before["ups"].as_u64().unwrap();
    let dropped = state(&driver.root, |v| {
        v["drops"].as_u64().is_some_and(|n| n == base_drops + 1)
    });
    // exactly one down, one up, and one drag per waypoint; no stranded button.
    assert_eq!(dropped["downs"].as_u64().unwrap(), base_downs + 1);
    assert_eq!(dropped["drags"].as_u64().unwrap(), base_drags + 2);
    assert_eq!(dropped["ups"].as_u64().unwrap(), base_ups + 1);
    fs::write(
        driver.root.join("physical-drag-readback.json"),
        dropped.to_string(),
    )
    .unwrap();
    // gated-cancel variant: the fixture refuses the drop, so a delivered release
    // must leave no drop side effect behind.
    fs::write(driver.root.join("cancel-drop"), b"refuse").unwrap();
    let before = dropped.clone();
    let base_drops = before["drops"].as_u64().unwrap();
    let base_downs = before["downs"].as_u64().unwrap();
    let base_drags = before["drags"].as_u64().unwrap();
    let base_ups = before["ups"].as_u64().unwrap();
    let cancelled = driver
        .call(json!({"action":"physical_drag","window":window,"space":"window","points":points}));
    assert_eq!(cancelled["delivery"], "delivered_unverified");
    let refused = state(&driver.root, |v| {
        v["ups"].as_u64().is_some_and(|n| n == base_ups + 1)
    });
    assert_eq!(refused["downs"].as_u64().unwrap(), base_downs + 1);
    assert_eq!(refused["drags"].as_u64().unwrap(), base_drags + 2);
    assert_eq!(refused["drops"].as_u64().unwrap(), base_drops);
    fs::write(
        driver.root.join("physical-drag-cancel-readback.json"),
        refused.to_string(),
    )
    .unwrap();
    let _ = fs::remove_file(driver.root.join("cancel-drop"));
    // out-of-window drop rejection: the final waypoint lies beyond the verified
    // window, so the per-event guard refuses the drop before dispatch; the
    // ledger snaps the cleanup release back to the anchor and no drop side
    // effect can occur.
    let before = state(&driver.root, |_| true);
    let base_drops = before["drops"].as_u64().unwrap();
    let base_downs = before["downs"].as_u64().unwrap();
    let base_ups = before["ups"].as_u64().unwrap();
    let outside = json!({
        "x": win["width"].as_f64().unwrap() + 40.0,
        "y": win["height"].as_f64().unwrap() / 2.0,
    });
    let start = center(&button_bounds);
    let rejected = driver.invoke(
        json!({"action":"physical_drag","window":window,"space":"window","points":[start,outside]}),
    );
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["error"]["delivery"], "uncertain");
    let message = rejected["error"]["message"].as_str().unwrap();
    assert!(message.contains("guarded drop rejected"), "{rejected}");
    assert!(
        message.contains("released at the drag anchor"),
        "{rejected}"
    );
    // move, down, and the out-of-window waypoint landed; the drop never did.
    assert_eq!(rejected["error"]["posts_delivered"], 3);
    let after = state(&driver.root, |v| {
        v["ups"].as_u64().is_some_and(|n| n == base_ups + 1)
    });
    assert_eq!(after["downs"].as_u64().unwrap(), base_downs + 1);
    assert_eq!(after["drops"].as_u64().unwrap(), base_drops);
    fs::write(
        driver.root.join("physical-drag-reject-readback.json"),
        after.to_string(),
    )
    .unwrap();
    unverified_drop_drag(driver, window, &json!([start, outside]));
}

/// consented cross-window drop: `unverified_drop` skips the release guard on
/// macOS, so the out-of-window release that was just rejected lands and the
/// envelope names the skipped check. linux refuses the field before it posts
/// anything.
fn unverified_drop_drag(driver: &mut Driver, window: &Value, points: &Value) {
    let request = json!({"action":"physical_drag","window":window,"space":"window","points":points,"unverified_drop":true});
    if cfg!(target_os = "macos") {
        let before = state(&driver.root, |_| true);
        let base_drops = before["drops"].as_u64().unwrap();
        let base_downs = before["downs"].as_u64().unwrap();
        let base_ups = before["ups"].as_u64().unwrap();
        let dropped = driver.call(request);
        assert_eq!(dropped["delivery"], "delivered_unverified");
        assert_eq!(dropped["unverified_drop"], true);
        // move, down, the out-of-window waypoint, and the release all landed.
        assert_eq!(dropped["posts_delivered"], 4);
        // the app that took the down also receives the release outside its window.
        let released = state(&driver.root, |v| {
            v["ups"].as_u64().is_some_and(|n| n == base_ups + 1)
        });
        assert_eq!(released["downs"].as_u64().unwrap(), base_downs + 1);
        assert_eq!(released["drops"].as_u64().unwrap(), base_drops);
        fs::write(
            driver.root.join("physical-drag-unverified-readback.json"),
            released.to_string(),
        )
        .unwrap();
    } else {
        driver.error(request, "INVALID_ARGS");
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs the disposable Xvfb environment; captures that owned desktop and posts no input"]
fn x11_fallback_does_not_require_an_accessibility_bus() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("screen.png");
    let helper =
        std::env::var_os("EV_COMPUTER_HELPER").expect("build ev-cli and set EV_COMPUTER_HELPER");
    let mut child = Command::new(helper)
        .arg("__computer-helper")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/ev-test-bus",
        )
        .env_remove("AT_SPI_BUS_ADDRESS")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for request in [
            json!({"op":"diagnostics","data":{}}),
            json!({"op":"capture","data":{"id":null,"path":capture}}),
            json!({"op":"prepare_input","data":{"action":"press","key":"Ctrl+A","id":null}}),
        ] {
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["data"]["accessibility_bus_connected"], false);
    assert_eq!(replies[1]["data"]["scope"], "desktop");
    assert!(replies[2]["data"].is_array());
    let (_, width, height) = ev_computer::clean_png(&fs::read(capture).unwrap()).unwrap();
    assert!(width > 100 && height > 100);
    eprintln!("X11 capture and input planning without accessibility bus PASS {width}x{height}");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Screen Recording permission; captures the main display in memory and retains no pixels"]
fn main_display_capture_reports_origin_and_retina_scale() {
    let mut computer = ev_computer::desktop::Computer::new();
    let request =
        ev_computer::desktop::Request::parse(&json!({"action":"screenshot","timeout_ms":30000}))
            .unwrap();
    let cancel = AtomicBool::new(false);
    let result = computer.execute(
        &request,
        &ev_computer::desktop::Context {
            cancelled: &cancel,
            deadline: request.deadline(),
        },
    );
    let envelope: Value = serde_json::from_str(&result.text).unwrap();
    assert!(!result.failed, "{envelope}");
    let data = &envelope["data"];
    assert_eq!(data["scope"], "display");
    assert!(data["origin"]["x"].is_number());
    assert!(data["origin"]["y"].is_number());
    let (_, width, height) = ev_computer::clean_png(&result.image).unwrap();
    let sx = data["pixels_per_point_x"].as_f64().unwrap();
    let sy = data["pixels_per_point_y"].as_f64().unwrap();
    assert!((f64::from(width) / data["logical_width"].as_f64().unwrap() - sx).abs() < 0.001);
    assert!((f64::from(height) / data["logical_height"].as_f64().unwrap() - sy).abs() < 0.001);
    computer.close();
    eprintln!("main display capture PASS {width}x{height} scale={sx}x{sy}; pixels not retained");
}

/// latest key-down count the fixture flushed into its state file; each sample
/// waits for at least one timer tick so a landed key cannot stay invisible.
#[cfg(target_os = "macos")]
fn settled_keydowns(root: &Path) -> i64 {
    let end = Instant::now() + Duration::from_millis(800);
    let mut value = 0;
    while Instant::now() < end {
        if let Ok(bytes) = fs::read(root.join("state.json"))
            && let Ok(state) = serde_json::from_slice::<Value>(&bytes)
        {
            value = state["keyDowns"].as_i64().unwrap_or(0);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    value
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "moves real focus between two owned fixtures and posts key input; needs graphical session and OS permissions"]
#[allow(clippy::too_many_lines)] // keep the two-window focus-guard scenario visible together.
fn guarded_press_never_reaches_the_wrong_window() {
    // two disposable fixtures share the desktop while one driver drives it; each
    // fixture counts the key downs it receives, so a dispatch that lands anywhere
    // wrong is observable in that fixture's own state file.
    let temporary_a = temporary_fixture();
    let root_a = temporary_a.path().to_path_buf();
    let temporary_b = temporary_fixture();
    let root_b = temporary_b.path().to_path_buf();
    fs::write(root_a.join("title"), "ev focus guard A").unwrap();
    fs::write(root_b.join("title"), "ev focus guard B").unwrap();
    let _fixture_a = launch(&root_a, "macos", temporary_a);
    let tools =
        ToolSet::new(root_a.clone(), BTreeMap::new()).with_extension(Arc::new(ComputerTools::new(
            "focus-guard-live",
            Arc::new(|_| panic!("no capture in focus guard probe")),
        )));
    let mut driver = Driver {
        tools,
        root: root_a.clone(),
        sequence: 0,
    };
    let title = "ev focus guard";
    let first = driver
        .call(json!({"action":"wait_window","title":title,"match":"contains","timeout_ms":30000}));
    let listed = first["windows"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "one fixture window first: {first}");
    let _fixture_b = launch(&root_b, "macos", temporary_b);
    let both = driver
        .call(json!({"action":"wait_window","title":title,"match":"contains","timeout_ms":30000}));
    let listed = both["windows"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "second fixture window missing: {both}");
    // distinguish the owned fixtures by title, not enumeration order.
    let handle_a = listed
        .iter()
        .find(|row| row["title"] == "ev focus guard A")
        .unwrap()["window"]
        .clone();
    let handle_b = listed
        .iter()
        .find(|row| row["title"] == "ev focus guard B")
        .unwrap()["window"]
        .clone();

    // B owns focus; the guard must refuse a chord whose named target is A.
    driver.call(json!({"action":"focus_window","window":handle_b}));
    let refused = driver.invoke(json!({"action":"press","key":"Cmd+A","window":handle_a}));
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["error"]["code"], "ACTION_FAILED", "{refused}");
    assert_eq!(refused["error"]["delivery"], "not_delivered", "{refused}");
    assert_eq!(refused["error"]["retry_safe"], true, "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("foreground"),
        "guard lost its reason: {refused}"
    );
    // the wrong-window key downs count must be zero in both fixtures.
    assert_eq!(settled_keydowns(&root_a), 0, "keys reached fixture A");
    assert_eq!(settled_keydowns(&root_b), 0, "keys reached fixture B");

    // focus moves to A, then the guarded retry succeeds.
    driver.call(json!({"action":"focus_window","window":handle_a}));
    driver.call(json!({"action":"press","key":"Cmd+A","window":handle_a}));
    let delivered = state(&root_a, |v| v["keyDowns"] == 1);
    assert_eq!(delivered["keyDowns"], 1, "guarded chord did not reach A");
    assert_eq!(settled_keydowns(&root_b), 0, "guarded chord reached B");
    fs::write(
        root_a.join("focus-guard-readback.json"),
        json!({"refused":refused,"retry":"delivered"}).to_string(),
    )
    .unwrap();
    driver.tools.close();
}

/// An interrupted chord's cleanup must leave the fixture with zero held
/// modifiers and every key down matched by a key up, wherever the interrupt
/// lands. the unit tests pin the ledger's fresh-cleanup-context semantics;
/// this ignored test proves the same invariant against the real desktop.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "interrupts a live chord against an owned fixture and posts real input; needs graphical session and OS permissions"]
fn interrupted_chord_releases_held_modifiers_in_the_fixture() {
    let temporary = temporary_fixture();
    let root = temporary.path().to_path_buf();
    let _fixture = launch(&root, "macos", temporary);
    let tools =
        ToolSet::new(root.clone(), BTreeMap::new()).with_extension(Arc::new(ComputerTools::new(
            "interrupt-chord-live",
            Arc::new(|_| panic!("no capture in the interrupt probe")),
        )));
    let mut driver = Driver {
        tools,
        root: root.clone(),
        sequence: 0,
    };
    let title = "ev accessible macOS fixture";
    let listed =
        driver.call(json!({"action":"wait_window","title":title,"timeout_ms":30000}))["windows"]
            .as_array()
            .unwrap()
            .clone();
    assert_eq!(listed.len(), 1, "one fixture window: {listed:?}");
    let window = listed[0]["window"].clone();
    driver.call(json!({"action":"focus_window","window":window}));
    // the chord runs with its own cancel flag; the main thread interrupts it
    // once the fixture observes the first key landing. the chord may already
    // have finished by then (the fixture flushes every 20 ms), in which case
    // the envelope is ok and the invariant holds trivially; when the cancel
    // lands mid-chord the ledger's cleanup posts the releases instead.
    let cancel = Arc::new(AtomicBool::new(false));
    let handle = {
        let cancel = cancel.clone();
        let Driver { tools, .. } = driver;
        std::thread::spawn(move || {
            let call = ToolCall {
                id: "interrupt-chord".into(),
                name: "computer".into(),
                arguments: json!({"action":"press","key":"Shift+A"}),
            };
            let result = tools.execute(&call, &cancel);
            tools.close();
            result
        })
    };
    state(&root, |v| v["keyDowns"].as_i64().unwrap_or(0) >= 1);
    cancel.store(true, Ordering::Release);
    let result = handle.join().unwrap();
    let envelope: Value = serde_json::from_str(&result.text).unwrap();
    assert!(
        envelope["ok"] == true || envelope["error"]["delivery"] == "uncertain",
        "unexpected envelope: {envelope}"
    );
    state(&root, |v| {
        v["heldModifiers"] == 0 && v["keyUps"] == v["keyDowns"]
    });
    fs::write(
        root.join("interrupt-chord-readback.json"),
        json!({"envelope":envelope,"held_modifiers_zero":true}).to_string(),
    )
    .unwrap();
}

/// `release_input` must recover a strand whose ledger knowledge is gone. The
/// strand is deterministic: the strand poster posts one synthetic left move
/// and down against the focused fixture and exits without the matching up -
/// the "helper dies after the down" shape the ledger tests pin. The probe
/// reads global HID state, so the pass must observe the strand, release it,
/// and the fixture must count the up. This run is also the planned G.1
/// vehicle for "`held()` observes synthetic posts": the entry probe's
/// `released` list proves the synthetic down was observed, and the follow-up
/// clean probe proves the HID state cleared. Compiled but never run in CI.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "posts real input against an owned fixture and needs a graphical session with OS permissions"]
fn strand_release_input_recovers_a_helper_that_dies_after_the_down() {
    let temporary = temporary_fixture();
    let root = temporary.path().to_path_buf();
    let _fixture = launch(&root, "macos", temporary);
    let tools =
        ToolSet::new(root.clone(), BTreeMap::new()).with_extension(Arc::new(ComputerTools::new(
            "strand-release",
            Arc::new(|_| panic!("no capture in the strand probe")),
        )));
    let mut driver = Driver {
        tools,
        root: root.clone(),
        sequence: 0,
    };
    let title = "ev accessible macOS fixture";
    let listed =
        driver.call(json!({"action":"wait_window","title":title,"timeout_ms":30000}))["windows"]
            .as_array()
            .unwrap()
            .clone();
    assert_eq!(listed.len(), 1, "one fixture window: {listed:?}");
    let bounds = listed[0]["bounds"].clone();
    driver.call(json!({"action":"focus_window","window":listed[0]["window"].clone()}));
    // the strand point sits inside the owned window so the synthesized release
    // is delivered to the fixture and counted.
    let x = bounds["x"].as_f64().unwrap() + 100.0;
    let y = bounds["y"].as_f64().unwrap() + 220.0;
    let source = root.join("strand.swift");
    fs::write(&source, include_str!("support/strand.swift")).unwrap();
    let poster = root.join("strand-poster");
    assert!(
        Command::new("/usr/bin/xcrun")
            .args(["swiftc", "-O"])
            .arg(&source)
            .arg("-o")
            .arg(&poster)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new(&poster)
            .args([x.to_string(), y.to_string()])
            .status()
            .unwrap()
            .success()
    );
    // the strand is observable and unpaired before recovery runs.
    state(&root, |v| v["downs"].as_i64().unwrap_or(0) >= 1);
    state(&root, |v| v["ups"].as_i64().unwrap_or(0) == 0);
    let envelope = driver.call(json!({"action":"release_input"}));
    assert!(
        envelope["released"]
            .as_array()
            .is_some_and(|released| released.iter().any(|control| control == "button 0")),
        "the probe must observe the synthetic strand: {envelope}"
    );
    assert!(
        envelope["posts_delivered"].as_i64().unwrap_or(0) >= 1,
        "the strand release must post: {envelope}"
    );
    state(&root, |v| v["ups"].as_i64().unwrap_or(0) >= 1);
    // the HID state cleared: a second call's probe is clean, which is the
    // observed-by-state counterpart of the fixture's counted up.
    let again = driver.call(json!({"action":"release_input"}));
    assert_eq!(again["already_released"], true, "{again}");
    fs::write(
        root.join("strand-release-readback.json"),
        json!({"envelope":envelope,"second_call":again}).to_string(),
    )
    .unwrap();
    driver.tools.close();
}

fn long_text_and_identity(
    driver: &mut Driver,
    window: &Value,
    editor: &Value,
    kind: &str,
) -> Value {
    fs::write(driver.root.join("long-text"), "").unwrap();
    state(&driver.root, |v| {
        v["text"].as_str().is_some_and(|s| s.len() == 5000)
    });
    let node = driver.call(json!({"action":"get","ref":editor}));
    assert!(node["value"].is_null());
    driver.call(json!({"action":"set_value","ref":editor,"text":""}));
    state(&driver.root, |v| v["text"] == "");
    if kind != "macos" {
        return window.clone();
    }
    fs::write(driver.root.join("change-editor"), "").unwrap();
    wait_removed(&driver.root.join("change-editor"));
    driver.error(json!({"action":"get","ref":editor}), "STALE_REF");
    let fresh = driver.find(window, "Editor", None);
    assert_ne!(fresh, *editor);
    assert_eq!(
        driver.call(json!({"action":"get","ref":fresh}))["value"],
        ""
    );
    fs::write(driver.root.join("change-window"), "").unwrap();
    wait_removed(&driver.root.join("change-window"));
    let listed = driver.call(json!({"action":"wait_window","title":"ev accessible macOS fixture"}));
    let new_window = listed["windows"][0]["window"].clone();
    assert_ne!(new_window, *window);
    driver.call(json!({"action":"snapshot","window":new_window}));
    fs::write(driver.root.join("identity-and-long-text.json"),json!({"oversized_value_omitted":true,"cleared_through_existing_ref":true,"old_identity_ref_stale":true,"rediscovery_succeeded":true}).to_string()).unwrap();
    new_window
}
fn wait_removed(path: &Path) {
    let end = Instant::now() + Duration::from_secs(3);
    while path.exists() {
        assert!(Instant::now() < end, "fixture command not consumed");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "records the owned fixture's region with the real screencapture; needs Screen Recording, a quiet desktop, and a deliberate run"]
fn fixture_click_recording_reports_container_metadata() {
    // exercise recording alongside a fixture click, then compare the envelope
    // with the saved container. This does not establish the video's contents.
    let temporary = temporary_fixture();
    let root = temporary.path().to_path_buf();
    let _fixture = launch(&root, "macos", temporary);
    let blobs: ev_tools::integrations::BlobStore =
        Arc::new(|_| panic!("no capture blobs in the record probe"));
    let tools = Arc::new(
        ToolSet::new(root.clone(), BTreeMap::new())
            .with_extension(Arc::new(ComputerTools::new("record-live", blobs)))
            .with_extension(Arc::new(ev_tools::recording::RecordingTools::new(
                "record-live",
                root.clone(),
            ))),
    );
    let call = |name: &str, arguments: Value| ToolCall {
        id: "record-live".into(),
        name: name.into(),
        arguments,
    };
    let computer = {
        let tools = Arc::clone(&tools);
        move |arguments: Value| {
            let result = tools.execute(&call("computer", arguments), &AtomicBool::new(false));
            let value: Value = serde_json::from_str(&result.text).unwrap();
            assert_eq!(value["ok"], true, "{value}");
            value["data"].clone()
        }
    };
    let windows = computer(
        json!({"action":"wait_window","title":"ev accessible macOS fixture","timeout_ms":30000}),
    );
    let window = &windows["windows"][0];
    let bounds = &window["bounds"];
    let region = {
        // the fixture window's bounds are fractional screen points; the
        // recorder takes integers, and validation re-checks on-screen.
        #[allow(clippy::cast_possible_truncation)]
        let point = (
            bounds["x"].as_f64().unwrap().max(0.0) as i64,
            bounds["y"].as_f64().unwrap().max(0.0) as i64,
        );
        #[allow(clippy::cast_possible_truncation)]
        let size = (
            bounds["width"].as_f64().unwrap() as i64,
            bounds["height"].as_f64().unwrap() as i64,
        );
        json!({"x":point.0,"y":point.1,"width":size.0,"height":size.1})
    };
    let button = computer(json!({"action":"find","window":window["window"],"name":"Activate","role":"button","projection":"compact"}))["nodes"][0]["ref"]
        .clone();
    // the record call blocks for the whole cap; click inside the window.
    let recorder = Arc::clone(&tools);
    let record_call = call("record", json!({"region":region,"duration":3}));
    let worker =
        std::thread::spawn(move || recorder.execute(&record_call, &AtomicBool::new(false)));
    std::thread::sleep(Duration::from_millis(700));
    computer(json!({"action":"click","ref":button}));
    let clicked = state(&root, |v| v["clicks"].as_i64().unwrap_or(0) >= 1);
    let clicks = clicked["clicks"].as_i64().unwrap();
    let result = worker.join().unwrap();
    assert!(
        result.attachments.is_empty(),
        "the recording is never an attachment"
    );
    let envelope: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(envelope["ok"], true, "{envelope}");
    let data = &envelope["data"];
    let saved = fs::read(data["path"].as_str().unwrap()).unwrap();
    let metadata = ev_computer::record::parse_metadata(&saved);
    assert!(
        metadata.codec.is_some(),
        "video codec must be parsed: {envelope}"
    );
    assert_eq!(data["codec"], json!(metadata.codec));
    assert_eq!(data["encoded_frames"], json!(metadata.encoded_frames));
    let cadence = metadata.nominal_fps.map(|(num, den)| {
        assert!(num > 0 && den > 0);
        format!("{num}/{den}")
    });
    assert_eq!(data["nominal_fps"], json!(cadence));
    assert_eq!(data["requested_cap_s"], 3, "{envelope}");
    assert!(
        (data["duration_s"].as_f64().unwrap() - 3.0).abs() < 0.5,
        "the container duration must match the cap: {envelope}"
    );
    assert!(
        data["encoded_frames"].as_u64().unwrap_or(0) > 0,
        "{envelope}"
    );
    assert!(data["size_bytes"].as_u64().unwrap_or(0) > 0, "{envelope}");
    assert!(
        data["path"]
            .as_str()
            .unwrap()
            .contains("/.agi.local/computer-recordings/record-live-"),
        "{envelope}"
    );
    fs::write(
        root.join("record-readback.json"),
        json!({"envelope":envelope,"fixture_clicks":clicks}).to_string(),
    )
    .unwrap();
    tools.close();
}
