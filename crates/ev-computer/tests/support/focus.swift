var failures = 0
func test(_ name: String, _ body: () throws -> Void) {
    do { try body(); print("test \(name) ... ok") }
    catch { failures += 1; print("test \(name) ... FAILED: \(error)") }
}

func expect(_ condition: Bool, _ message: String) throws {
    guard condition else { throw Failure(message) }
}

func rejects(_ body: () throws -> Void) throws -> String {
    do { try body() }
    catch let error as Failure { return error.message }
    throw Failure("verification unexpectedly succeeded")
}

test("foreground disagreement rejects otherwise successful AX verification") {
    var queriedAX = false
    let error = try rejects {
        try verifyFocus(123, foreground: { 456 }) { queriedAX = true }
    }
    try expect(error.contains("foreground"), "missing foreground diagnostic: \(error)")
    try expect(!queriedAX, "AX must not override foreground disagreement")
}

test("missing foreground fails closed") {
    _ = try rejects { try verifyFocus(123, foreground: { nil }) {} }
}

test("agreement accepts AX verification") {
    var queriedAX = false
    try verifyFocus(123, foreground: { 123 }) { queriedAX = true }
    try expect(queriedAX, "AX verification was skipped")
}

test("focus theft during AX verification fails closed") {
    var foreground: Int32 = 123
    _ = try rejects { try verifyFocus(123, foreground: { foreground }) { foreground = 456 } }
}

test("AX verification error is preserved") {
    let error = try rejects {
        try verifyFocus(123, foreground: { 123 }) { throw Failure("ambiguous AX window match") }
    }
    try expect(error == "ambiguous AX window match", "AX failure was discarded")
}

test("actual NSWorkspace foreground is required even if AX says yes") {
    let actual = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let other: Int32 = actual == 123 ? 456 : 123
    _ = try rejects { try verifyFocus(other) {} }
}

test("bounded focus wait keeps the last verification error") {
    var calls = 0; var pauses = 0
    let error = try rejects {
        try waitForFocus(attempts: 3, pause: { pauses += 1 }) {
            calls += 1
            throw Failure(calls == 3 ? "target window has sheets" : "foreground mismatch")
        }
    }
    try expect(calls == 3 && pauses == 2, "focus wait was not bounded")
    try expect(error == "target window has sheets", "last useful error was lost: \(error)")
}

test("focus wait services workspace notification delivery") {
    var delivered = false
    DispatchQueue.main.async { delivered = true }
    try waitForFocus(attempts: 3) {
        if !delivered {
            throw Failure("workspace notification pending")
        }
    }
    try expect(delivered, "focus wait starved the main run loop")
}

test("focus wait stops on first agreement") {
    var calls = 0
    try waitForFocus(attempts: 3, pause: {}) {
        calls += 1
        if calls == 1 {
            throw Failure("activation pending")
        }
    }
    try expect(calls == 2, "focus wait continued after verification")
}

test("stale launch identity refuses focus before any activation") {
    let stale = Window(id: 0, pid: ProcessInfo.processInfo.processIdentifier, app: "fixture", title: "", bounds: Rect(.zero), birth: "stale", layer: 0, alpha: 1, cursor: false)
    let error = try rejects { try focus(stale) }
    try expect(error.contains("process identity changed"), "stale identity was not rejected: \(error)")
}

test("missing process refuses focus before any activation") {
    let missing = Window(id: 0, pid: Int32.max, app: "fixture", title: "", bounds: Rect(.zero), birth: "missing", layer: 0, alpha: 1, cursor: false)
    let error = try rejects { try focus(missing) }
    try expect(error.contains("process identity changed"), "missing process was not rejected: \(error)")
}

test("checked post refuses focus theft at the dispatch boundary") {
    let window = Window(id: 0, pid: 123, app: "fixture", title: "", bounds: Rect(.zero), birth: "fixture", layer: 0, alpha: 1, cursor: false)
    let input = Input(kind: "key_down", point: Point(x: 0, y: 0), button: 0, count: 0, key: 0, flags: 0, text: "", dx: 0, dy: 0)
    var dispatched = false
    let result = checkedPost(window, input, verify: { _ in
        try verifyFocus(123, foreground: { 456 }) {}
    }, dispatch: { _ in dispatched = true })
    try expect(!result.posted && !dispatched, "focus theft reached dispatch")
    try expect(result.error?.contains("foreground") == true, "preflight refusal lost its diagnostic")
}

test("checked post dispatches only after successful preflight") {
    let window = Window(id: 0, pid: 123, app: "fixture", title: "", bounds: Rect(.zero), birth: "fixture", layer: 0, alpha: 1, cursor: false)
    let input = Input(kind: "key_down", point: Point(x: 0, y: 0), button: 0, count: 0, key: 0, flags: 0, text: "", dx: 0, dy: 0)
    var verified = false; var dispatched = false
    let result = checkedPost(window, input, verify: { _ in verified = true }, dispatch: { _ in dispatched = verified })
    try expect(result.posted && dispatched, "dispatch preceded or skipped successful preflight")
}

test("checked post construction failure is explicitly not posted") {
    let window = Window(id: 0, pid: 123, app: "fixture", title: "", bounds: Rect(.zero), birth: "fixture", layer: 0, alpha: 1, cursor: false)
    let input = Input(kind: "invalid", point: Point(x: 0, y: 0), button: 0, count: 0, key: 0, flags: 0, text: "private typed text", dx: 0, dy: 0)
    var dispatched = false
    let result = checkedPost(window, input, verify: { _ in throw Failure("unexpected preflight") }, dispatch: { _ in dispatched = true })
    try expect(!result.posted && !dispatched, "invalid event reached dispatch")
    try expect(result.error == "unsupported native input", "construction failure leaked request or lost diagnostic")
}

test("maximum Unicode event preserves its exact payload") {
    let text = String(repeating: "x", count: 4093) + "end"
    let input = Input(kind: "text_down", point: Point(x: 0, y: 0), button: 0, count: 0, key: 0, flags: 0, text: text, dx: 0, dy: 0)
    let event = try inputEvent(input)
    var count = 0
    event.keyboardGetUnicodeString(maxStringLength: 0, actualStringLength: &count, unicodeString: nil)
    var units = [UniChar](repeating: 0, count: count)
    units.withUnsafeMutableBufferPointer { event.keyboardGetUnicodeString(maxStringLength: $0.count, actualStringLength: &count, unicodeString: $0.baseAddress) }
    try expect(String(decoding: units, as: UTF16.self) == text, "native event truncated the Unicode string")
}

test("text release event contains no prompt payload") {
    let input = Input(kind: "text_up", point: Point(x: 0, y: 0), button: 0, count: 0, key: 0, flags: 0, text: "", dx: 0, dy: 0)
    let event = try inputEvent(input)
    var count = 0
    event.keyboardGetUnicodeString(maxStringLength: 0, actualStringLength: &count, unicodeString: nil)
    try expect(count == 0, "release event retained Unicode text")
}

func fixtureWindow(pid: Int32) -> Window {
    Window(id: 0, pid: pid, app: "fixture", title: "", bounds: Rect(.zero), birth: "fixture", layer: 0, alpha: 1, cursor: false)
}

test("keyboard guard skips requests without a named window") {
    var resolved = false; var verified = false
    try axKeyboardGuard(["action": "press"], resolve: { _ in
        resolved = true; throw Failure("resolve should not run")
    }, focused: { _ in verified = true })
    try expect(!resolved && !verified, "unguarded request reached the focus check")
}

test("keyboard guard resolves the named window then verifies focus") {
    var order = [String]()
    try axKeyboardGuard(["action": "physical_type", "window": "w"], resolve: { id in
        order.append("resolve:\(id)")
        return fixtureWindow(pid: 123)
    }, focused: { window in
        order.append("verify:\(window.pid)")
    })
    try expect(order == ["resolve:w", "verify:123"], "guard ordering was \(order)")
}

test("keyboard guard refuses focus theft with the verification error") {
    var resolved = 0
    let error = try rejects {
        try axKeyboardGuard(["action": "press", "window": "w"], resolve: { _ in
            resolved += 1
            return fixtureWindow(pid: 123)
        }, focused: { _ in throw Failure("target window is not focused; retry only after re-verifying focus") })
    }
    try expect(error == "target window is not focused; retry only after re-verifying focus", "guard diagnostic was lost: \(error)")
    try expect(resolved == 1, "resolve ran \(resolved) times")
}

test("keyboard guard refuses a foreground mismatch before AX verification") {
    var queriedAX = false
    let error = try rejects {
        try axKeyboardGuard(["action": "press", "window": "w"], resolve: { _ in fixtureWindow(pid: 123) }, focused: { window in
            try verifyFocus(window.pid, foreground: { 456 }) { queriedAX = true }
        })
    }
    try expect(error.contains("foreground"), "missing foreground diagnostic: \(error)")
    try expect(!queriedAX, "AX must not override foreground disagreement")
}

if failures > 0 {
    exit(1)
}
