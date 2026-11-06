#![cfg(target_os = "macos")]

#[test]
fn accessibility_display_text_is_bounded_without_splitting_unicode() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("main.swift");
    let binary = directory.path().join("accessibility-tests");
    let accessibility = include_str!("../assets/accessibility.swift")
        .split("// newline-delimited bounded messages;")
        .next()
        .unwrap();
    std::fs::write(
        &script,
        format!(
            "{}\n{}\n{}",
            include_str!("../assets/computer.swift"),
            accessibility,
            r#"
        assert(axBoundedText("short") == "short")
        assert(axBoundedText(String(repeating: "a", count: 512)).utf8.count == 512)
        let listedWindows = (0..<256).map { _ in
            ["id": UUID().uuidString, "role": "window", "title": String(repeating: "\u{0001}", count: 512), "app": String(repeating: "\u{0002}", count: 512), "title_truncated": true] as [String: Any]
        }
        let encoded = try JSONSerialization.data(withJSONObject: ["data": listedWindows])
        assert(encoded.count > 64 * 1024)
        assert(encoded.count < axReplyLimit("windows"))
        assert(axReplyLimit("read") == 64 * 1024)
        let label = axDisplayText("", role: "AXStaticText", protected: false, value: "Row 0" as CFString)
        assert(label.name == "Row 0" && label.value == "Row 0")
        assert(axDisplayText("Explicit", role: "AXStaticText", protected: false, value: "Value" as CFString).name == "Explicit")
        for role in ["AXTextField", "AXTextArea", "AXSecureTextField", "AXButton"] {
            assert(axDisplayText("", role: role, protected: false, value: "private" as CFString).name.isEmpty)
        }
        let secure = axDisplayText("", role: "AXStaticText", protected: true, value: "secret" as CFString)
        assert(secure.name.isEmpty && secure.value == nil)
        assert(axDisplayText("", role: "AXStaticText", protected: false, value: NSNumber(value: 42)).name.isEmpty)
        for size in [512, 513, 4096, 4097] {
            let value = String(repeating: "a", count: size)
            let text = axDisplayText("", role: "AXStaticText", protected: false, value: value as CFString)
            assert(text.name == (size <= 4096 ? value : ""))
            assert(text.value == (size <= 4096 ? value : nil))
            assert(axBoundedText(text.name).utf8.count <= 512)
        }
        let unicode = String(repeating: "é😀", count: 100)
        let text = axDisplayText("", role: "AXStaticText", protected: false, value: unicode as CFString)
        assert(text.name == unicode && text.value == unicode)
        assert(axBoundedText(text.name).hasSuffix("..."))
        for text in [String(repeating: "a", count: 600), String(repeating: "é😀", count: 200)] {
            let bounded = axBoundedText(text)
            assert(bounded.utf8.count <= 512)
            assert(bounded.hasSuffix("..."))
            assert(text.hasPrefix(String(bounded.dropLast(3))))
        }
        "#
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
    assert!(status.success());
    assert!(
        std::process::Command::new(binary)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn accessibility_scroll_boundaries_are_verified_no_ops() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("main.swift");
    let binary = directory.path().join("scroll-tests");
    let accessibility = include_str!("../assets/accessibility.swift")
        .split("// newline-delimited bounded messages;")
        .next()
        .unwrap();
    let cases = r#"
        for (current, direction, target, boundary) in [
            (1.0, "down", 1.0, true), (1.0, "right", 1.0, true),
            (0.0, "up", 0.0, true), (0.0, "left", 0.0, true),
            (1.0, "up", 0.7, false), (0.0, "down", 0.3, false),
            (1.0, "left", 0.7, false), (0.0, "right", 0.3, false),
            (0.5, "up", 0.2, false), (0.5, "down", 0.8, false),
            (0.95, "down", 1.0, false), (0.05, "up", 0.0, false)
        ] {
            var writes = [Double]()
            let reply = try axScroll(current, direction: direction, steps: 3) { writes.append($0) }
            if boundary {
                assert(writes.isEmpty, "boundary dispatched an unchanged value")
                assert(reply["delivery"] as? String == "not_delivered")
                assert(reply["retry_safe"] as? Bool == true)
                assert(reply["already_satisfied"] as? Bool == true)
                assert(reply["at_boundary"] as? Bool == true)
                assert(reply["steps_delivered"] as? Int == 0)
            } else {
                assert(writes.count == 1 && abs(writes[0] - target) < 0.00001)
                assert(reply["delivery"] as? String == "delivered_unverified")
                assert(reply["retry_safe"] as? Bool == false)
                assert(reply["position_before"] as? Double == current)
                assert(abs((reply["position_requested"] as! Double) - target) < 0.00001)
                assert(reply["at_boundary"] == nil)
            }
        }
        for current in [Double.nan, Double.infinity, -Double.infinity, -0.1, 1.1] {
            var writes = 0
            do {
                _ = try axScroll(current, direction: "down", steps: 1) { _ in writes += 1 }
                assertionFailure("invalid native position was accepted")
            } catch let error as AXFailure { assert(error.code == "UNSUPPORTED" && writes == 0) }
        }
        for steps in [0, 11] {
            do {
                _ = try axScroll(0.5, direction: "down", steps: steps) { _ in assertionFailure("invalid steps dispatched") }
                assertionFailure("invalid steps accepted")
            } catch {}
        }
        axDispatched = false
        do {
            _ = try axScroll(0.5, direction: "down", steps: 1) { _ in
                axDispatched = true
                throw Failure("setter failed after dispatch")
            }
            assertionFailure("setter failure was swallowed")
        } catch let error as Failure { assert(error.message == "setter failed after dispatch" && axDispatched) }
        do {
            _ = try axScroll(0.5, direction: "invalid", steps: 1) { _ in assertionFailure("invalid direction dispatched") }
            assertionFailure("invalid direction accepted")
        } catch let error as AXFailure { assert(error.code == "INVALID_ARGS") }
    "#;
    std::fs::write(
        &script,
        format!(
            "{}\n{}\n{}",
            include_str!("../assets/computer.swift"),
            accessibility,
            cases
        ),
    )
    .unwrap();
    assert!(
        std::process::Command::new("/usr/bin/xcrun")
            .args(["swiftc", "-D", "COMPUTER_FOCUS_TESTS"])
            .arg(script)
            .arg("-o")
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        std::process::Command::new(binary)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn native_focus_verification() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("main.swift");
    let binary = directory.path().join("focus-tests");
    // the keyboard guard lives in the AX helper, so the fixture compiles the
    // helper's pre-session section together with computer.swift's primitives.
    let accessibility = include_str!("../assets/accessibility.swift")
        .split("// newline-delimited bounded messages;")
        .next()
        .unwrap();
    std::fs::write(
        &script,
        format!(
            "{}\n{}\n{}",
            include_str!("../assets/computer.swift"),
            accessibility,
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
    let window = stale_window(0);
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

fn stale_window(id: u32) -> serde_json::Value {
    serde_json::json!({"id":id,"pid":std::process::id(),"app":"","title":"",
        "bounds":{"x":0.0,"y":0.0,"width":0.0,"height":0.0},
        "birth":"stale launch identity","layer":0,"alpha":0.0,"cursor":false})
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
    let window = stale_window(u32::MAX);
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
