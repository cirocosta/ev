#![cfg(target_os = "macos")]

#[test]
fn native_focus_verification() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("main.swift");
    let binary = directory.path().join("focus-tests");
    std::fs::write(
        &script,
        format!(
            "{}\n{}",
            include_str!("../assets/computer.swift"),
            include_str!("support/focus.swift")
        ),
    )
    .unwrap();
    let status = std::process::Command::new("/usr/bin/xcrun")
        .args(["swiftc", "-D", "COMPUTER_FOCUS_TESTS"])
        .arg(&script)
        .arg("-o")
        .arg(&binary)
        .status()
        .unwrap();
    assert!(status.success(), "compile Swift focus behavior tests");
    let status = std::process::Command::new(binary).status().unwrap();
    assert!(status.success(), "Swift focus behavior tests failed");
}

#[test]
fn production_helper_refuses_stale_focus() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("computer.swift");
    let binary = directory.path().join("computer-helper");
    let request = directory.path().join("request.json");
    std::fs::write(&script, include_str!("../assets/computer.swift")).unwrap();
    let status = std::process::Command::new("/usr/bin/xcrun")
        .args(["swiftc", "-O"])
        .arg(&script)
        .arg("-o")
        .arg(&binary)
        .status()
        .unwrap();
    assert!(status.success(), "compile production Swift helper");
    let window = ev_computer::Window {
        pid: i32::try_from(std::process::id()).unwrap(),
        birth: "stale launch identity".into(),
        ..ev_computer::Window::default()
    };
    std::fs::write(&request, serde_json::json!({"window":window}).to_string()).unwrap();
    let output = std::process::Command::new(binary)
        .arg("focus")
        .arg(request)
        .output()
        .unwrap();
    assert!(output.status.success());
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        response["error"],
        "window process identity changed; refresh windows"
    );
}

#[test]
fn production_checked_post_refuses_stale_id_without_dispatch() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("computer.swift");
    let binary = directory.path().join("computer-helper");
    let request = directory.path().join("request.json");
    std::fs::write(&script, include_str!("../assets/computer.swift")).unwrap();
    let status = std::process::Command::new("/usr/bin/xcrun")
        .args(["swiftc", "-O"])
        .arg(&script)
        .arg("-o")
        .arg(&binary)
        .status()
        .unwrap();
    assert!(status.success(), "compile production checked-post helper");
    let window = ev_computer::Window {
        id: u32::MAX,
        pid: i32::try_from(std::process::id()).unwrap(),
        birth: "stale launch identity".into(),
        ..ev_computer::Window::default()
    };
    // a supported event must never reach dispatch with this stale target.
    let input = serde_json::json!({"kind":"key_down","point":{"x":0,"y":0},
        "button":0,"count":0,"key":0,"flags":0,"text":"","dx":0,"dy":0});
    std::fs::write(
        &request,
        serde_json::json!({"window":window,"input":input}).to_string(),
    )
    .unwrap();
    let output = std::process::Command::new(binary)
        .arg("checked_post")
        .arg(request)
        .output()
        .unwrap();
    assert!(output.status.success());
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["posted"], false, "{response}");
    assert!(
        response["error"].as_str().unwrap().contains("window"),
        "{response}"
    );
}
