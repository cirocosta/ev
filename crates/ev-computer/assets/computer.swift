import AppKit
import ApplicationServices
import Foundation

struct Failure: Error { let message: String; init(_ message: String) {
    self.message = message
} }
struct Point: Codable { let x: Double; let y: Double; var cg: CGPoint {
    CGPoint(x: x, y: y)
} }
struct Rect: Codable, Equatable {
    let x: Double; let y: Double; let width: Double; let height: Double
    init(_ rectangle: CGRect) {
        x = rectangle.origin.x; y = rectangle.origin.y; width = rectangle.width; height = rectangle.height
    }
}

struct Window: Codable, Equatable {
    let id: UInt32; let pid: Int32; let app: String; let title: String; let bounds: Rect
    let birth: String; let layer: Int; let alpha: Double; let cursor: Bool
}

struct Request: Decodable { let window: Window?; let point: Point?; let bounds: Rect? }
struct PostRequest: Decodable { let window: Window; let input: Input }
struct PostResult: Encodable { let posted: Bool; let error: String? }
struct Input: Decodable {
    let kind: String; let point: Point; let button: UInt32; let count: Int; let key: UInt16; let flags: UInt64
    let text: String; let dx: Int32; let dy: Int32
}

func write(_ value: some Encodable) throws {
    let encoder = JSONEncoder(); encoder.outputFormatting = [.sortedKeys]
    try FileHandle.standardOutput.write(encoder.encode(value))
}

func attr(_ element: AXUIElement, _ name: CFString) throws -> CFTypeRef {
    var value: CFTypeRef?
    let status = AXUIElementCopyAttributeValue(element, name, &value)
    guard status == .success, let result = value else { throw Failure("read \(name): AX error \(status.rawValue)") }
    return result
}

func set(_ element: AXUIElement, _ name: CFString, _ value: CFTypeRef) throws {
    let status = AXUIElementSetAttributeValue(element, name, value)
    guard status == .success else { throw Failure("set \(name): AX error \(status.rawValue)") }
}

func short(_ element: AXUIElement) throws {
    let status = AXUIElementSetMessagingTimeout(element, 0.3)
    guard status == .success else { throw Failure("set AX timeout: \(status.rawValue)") }
}

func geometry(_ element: AXUIElement) throws -> Rect {
    let origin = try attr(element, kAXPositionAttribute as CFString)
    let dimensions = try attr(element, kAXSizeAttribute as CFString)
    guard CFGetTypeID(origin) == AXValueGetTypeID(), CFGetTypeID(dimensions) == AXValueGetTypeID() else { throw Failure("invalid AX geometry") }
    var point = CGPoint.zero; var size = CGSize.zero
    guard AXValueGetValue(origin as! AXValue, .cgPoint, &point), AXValueGetValue(dimensions as! AXValue, .cgSize, &size) else { throw Failure("invalid AX geometry") }
    return Rect(CGRect(origin: point, size: size))
}

func matches(_ element: AXUIElement, _ window: Window) throws -> Bool {
    try short(element)
    guard try geometry(element) == window.bounds else { return false }
    var title: CFTypeRef?
    let status = AXUIElementCopyAttributeValue(element, kAXTitleAttribute as CFString, &title)
    if status == .noValue || status == .attributeUnsupported {
        return window.title.isEmpty
    }
    guard status == .success, let text = title as? String else { throw Failure("invalid AX title") }
    return text == window.title
}

func noModal(_ element: AXUIElement) throws {
    for (name, condition) in [("AXSheets" as CFString, "sheets"), (kAXModalAttribute as CFString, "modal")] {
        var value: CFTypeRef?
        let status = AXUIElementCopyAttributeValue(element, name, &value)
        if status == .noValue || status == .attributeUnsupported {
            continue
        }
        guard status == .success else { throw Failure("invalid AX modal state") }
        if condition == "sheets" {
            guard let array = value as? [AXUIElement], array.isEmpty else { throw Failure("window has sheets or invalid sheet state") }
        } else {
            guard let modal = value as? Bool,!modal else { throw Failure("modal window is not supported") }
        }
    }
}

func runningApplication(_ window: Window) throws -> NSRunningApplication {
    guard let running = NSRunningApplication(processIdentifier: window.pid), !running.isTerminated,
          running.launchDate.map({ String(format: "%.6f", $0.timeIntervalSince1970) }) == window.birth else { throw Failure("window process identity changed; refresh windows") }
    return running
}

func target(_ window: Window) throws -> (AXUIElement, AXUIElement) {
    _ = try runningApplication(window)
    let application = AXUIElementCreateApplication(window.pid); try short(application)
    guard let windows = try attr(application, kAXWindowsAttribute as CFString) as? [AXUIElement], windows.count <= 2048 else { throw Failure("invalid AX windows") }
    var found: AXUIElement?
    for candidate in windows {
        if try matches(candidate, window) {
            guard found == nil else { throw Failure("ambiguous AX window match") }
            found = candidate
        }
    }
    guard let result = found else { throw Failure("no exact AX geometry and title match") }
    try noModal(result); return (application, result)
}

func verifyFocus(_ pid: Int32, foreground: () -> Int32? = { NSWorkspace.shared.frontmostApplication?.processIdentifier }, ax: () throws -> Void) throws {
    func checkForeground() throws {
        let actual = foreground()
        guard actual == pid else { throw Failure("target application is not foreground (expected PID \(pid), actual \(actual.map(String.init) ?? "none"))") }
    }
    try checkForeground()
    try ax()
    // AX can report frontmost even when another application owns the desktop.
    try checkForeground()
}

func focused(_ window: Window) throws {
    try verifyFocus(window.pid) {
        let (application, native) = try target(window)
        guard let front = try attr(application, kAXFrontmostAttribute as CFString) as? Bool, front else { throw Failure("target application is not frontmost") }
        let candidate = try attr(application, kAXFocusedWindowAttribute as CFString)
        guard CFGetTypeID(candidate) == AXUIElementGetTypeID(), CFEqual(candidate, native), try matches(candidate as! AXUIElement, window) else { throw Failure("target window is not focused") }
        try noModal(candidate as! AXUIElement)
    }
}

func waitForFocus(attempts: Int = 10, pause: () -> Void = { RunLoop.current.run(until: Date().addingTimeInterval(0.05)) }, verify: () throws -> Void) throws {
    let deadline = ProcessInfo.processInfo.systemUptime + 1
    var lastError: Error = Failure("target focus could not be verified")
    for attempt in 0 ..< attempts {
        do { try verify(); return }
        catch { lastError = error }
        if attempt + 1 == attempts || ProcessInfo.processInfo.systemUptime >= deadline {
            break
        }
        pause()
    }
    throw lastError
}

func focus(_ window: Window) throws {
    let (_, native) = try target(window)
    // resolve identity again immediately before activation; never reactivate while polling.
    let running = try runningApplication(window)
    guard running.activate(options: []) else { throw Failure("target application activation was refused") }
    let status = AXUIElementPerformAction(native, kAXRaiseAction as CFString)
    guard status == .success else { throw Failure("raise window: AX error \(status.rawValue)") }
    try waitForFocus { try focused(window) }
}

func windows() throws -> [Window] {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]], list.count <= 8192 else { throw Failure("could not enumerate on-screen windows") }
    var output = [Window]()
    for row in list {
        guard let id = row[kCGWindowNumber as String] as? UInt32,
              let pid = row[kCGWindowOwnerPID as String] as? Int32,
              let nativeBounds = row[kCGWindowBounds as String] as? [String: Any],
              let bounds = CGRect(dictionaryRepresentation: nativeBounds as CFDictionary),
              let layer = row[kCGWindowLayer as String] as? Int,
              let alpha = row[kCGWindowAlpha as String] as? Double else { continue }
        let app = row[kCGWindowOwnerName as String] as? String ?? ""
        let title = row[kCGWindowName as String] as? String ?? ""
        let birth = NSRunningApplication(processIdentifier: pid)?.launchDate.map { String(format: "%.6f", $0.timeIntervalSince1970) } ?? ""
        let cursor = app == "Window Server" && layer == Int(CGWindowLevelForKey(.cursorWindow))
        output.append(Window(id: id, pid: pid, app: app, title: title, bounds: Rect(bounds), birth: birth, layer: layer, alpha: alpha, cursor: cursor))
    }
    return output
}

func permissions() -> [String: Bool] {
    let session = CGSessionCopyCurrentDictionary() as? [String: Any]
    let gui = (session?["kCGSSessionOnConsoleKey"] as? Bool ?? false) && (session?["kCGSessionLoginDoneKey"] as? Bool ?? false)
    return ["supported": true, "accessibility": AXIsProcessTrusted(), "screen_capture": CGPreflightScreenCaptureAccess(), "post_events": CGPreflightPostEventAccess(), "gui_session": gui]
}

func receiver(_ window: Window, _ point: Point) throws {
    let system = AXUIElementCreateSystemWide(); var candidate: AXUIElement?
    let status = AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &candidate)
    guard status == .success, let element = candidate else { throw Failure("determine pointer receiver: AX error \(status.rawValue)") }
    try short(element)
    var pid: pid_t = 0
    guard AXUIElementGetPid(element, &pid) == .success, pid == window.pid else { throw Failure("pointer receiver PID does not match target") }
    let role = try attr(element, kAXRoleAttribute as CFString) as? String
    let actual: CFTypeRef = role == kAXWindowRole ? element : try attr(element, kAXWindowAttribute as CFString)
    guard CFGetTypeID(actual) == AXUIElementGetTypeID(), try matches(actual as! AXUIElement, window) else { throw Failure("pointer receiver window does not match target") }
    _ = try target(window)
}

func held() -> Bool {
    let flags = CGEventSource.flagsState(.combinedSessionState)
    // Caps Lock is latched state, not a held modifier.
    let modifiers: CGEventFlags = [.maskCommand, .maskShift, .maskAlternate, .maskControl, .maskSecondaryFn]
    if !flags.intersection(modifiers).isEmpty {
        return true
    }
    for button: UInt32 in 0 ..< 32 {
        if let native = CGMouseButton(rawValue: button), CGEventSource.buttonState(.combinedSessionState, button: native) {
            return true
        }
    }
    return false
}

func inputEvent(_ input: Input) throws -> CGEvent {
    guard let source = CGEventSource(stateID: .privateState) else { throw Failure("create private input event source") }
    source.localEventsSuppressionInterval = 0
    let event: CGEvent?
    let button: CGMouseButton = input.button == 1 ? .right : .left
    switch input.kind {
    case "move": event = CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: input.point.cg, mouseButton: button)
    case "down": event = CGEvent(mouseEventSource: source, mouseType: input.button == 1 ? .rightMouseDown : .leftMouseDown, mouseCursorPosition: input.point.cg, mouseButton: button)
    case "up": event = CGEvent(mouseEventSource: source, mouseType: input.button == 1 ? .rightMouseUp : .leftMouseUp, mouseCursorPosition: input.point.cg, mouseButton: button)
    case "drag": event = CGEvent(mouseEventSource: source, mouseType: .leftMouseDragged, mouseCursorPosition: input.point.cg, mouseButton: .left)
    case "key_down", "key_up": event = CGEvent(keyboardEventSource: source, virtualKey: input.key, keyDown: input.kind == "key_down")
    case "text_down", "text_up":
        event = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: input.kind == "text_down")
        let characters = Array(input.text.utf16)
        characters.withUnsafeBufferPointer { pointer in event?.keyboardSetUnicodeString(stringLength: characters.count, unicodeString: pointer.baseAddress) }
    case "scroll": event = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2, wheel1: input.dy, wheel2: input.dx, wheel3: 0)
    default: throw Failure("unsupported native input")
    }
    guard let value = event else { throw Failure("create input event") }
    value.flags = CGEventFlags(rawValue: input.flags)
    if ["move", "down", "up", "drag", "scroll"].contains(input.kind) {
        value.location = input.point.cg
    }
    if ["down", "up", "drag"].contains(input.kind) {
        value.setIntegerValueField(.mouseEventClickState, value: Int64(input.count))
    }
    return value
}

func postTarget(_ window: Window) throws {
    guard try windows().contains(window) else { throw Failure("window identity or geometry changed; refresh windows") }
    guard AXIsProcessTrusted(), CGPreflightPostEventAccess() else { throw Failure("native input permission is unavailable") }
    try focused(window)
}

func dispatchEvent(_ event: CGEvent) {
    event.post(tap: .cghidEventTap)
    // immediate helper exit lost queued events in owned-app native tests.
    Thread.sleep(forTimeInterval: 0.25)
}

func checkedPost(_ window: Window, _ input: Input,
                 verify: (Window) throws -> Void = postTarget,
                 dispatch: (CGEvent) -> Void = dispatchEvent) -> PostResult
{
    do {
        let event = try inputEvent(input)
        // keep exact identity and actual focus verification adjacent to dispatch.
        try verify(window)
        dispatch(event)
        return PostResult(posted: true, error: nil)
    } catch let error as Failure {
        return PostResult(posted: false, error: error.message)
    } catch {
        return PostResult(posted: false, error: "native input preflight failed")
    }
}

func release(_ input: Input) throws {
    guard ["up", "key_up", "text_up"].contains(input.kind) else { throw Failure("cleanup accepts only tracked release events") }
    try dispatchEvent(inputEvent(input))
}

#if !COMPUTER_FOCUS_TESTS
    do {
        guard CommandLine.arguments.count == 3 else { throw Failure("invalid helper command") }
        let method = CommandLine.arguments[1]
        let bytes = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2]))
        guard bytes.count <= 64 * 1024 else { throw Failure("native request exceeds limit") }
        if method == "permissions" {
            try write(permissions())
        } else if method == "windows" {
            try write(windows())
        } else if method == "held" {
            try write(held())
        } else if method == "checked_post" {
            if let request = try? JSONDecoder().decode(PostRequest.self, from: bytes) {
                try write(checkedPost(request.window, request.input))
            } else {
                try write(PostResult(posted: false, error: "invalid checked-post request"))
            }
        } else if method == "release" {
            try release(JSONDecoder().decode(Input.self, from: bytes)); try write(true)
        } else {
            let request = try JSONDecoder().decode(Request.self, from: bytes)
            guard let window = request.window else { throw Failure("native request lacks window") }
            if method == "focused" {
                try focused(window)
            } else if method == "receiver" {
                guard let point = request.point else { throw Failure("native request lacks point") }; try receiver(window, point)
            } else if method == "focus" {
                try focus(window)
            } else if method == "bounds" {
                guard let bounds = request.bounds else { throw Failure("native request lacks bounds") }
                let (_, native) = try target(window)
                var point = CGPoint(x: bounds.x, y: bounds.y); var size = CGSize(width: bounds.width, height: bounds.height)
                guard let origin = AXValueCreate(.cgPoint, &point), let dimensions = AXValueCreate(.cgSize, &size) else { throw Failure("create AX geometry") }
                try set(native, kAXPositionAttribute as CFString, origin); try set(native, kAXSizeAttribute as CFString, dimensions)
            } else {
                throw Failure("unknown native command")
            }
            try write(true)
        }
    } catch let error as Failure {
        try? write(["error": error.message])
    } catch {
        try? write(["error": "native computer helper failed: \(error)"])
    }
#endif
