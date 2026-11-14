import Darwin

/// session-owned AX identities and bounded indexed tree access.
struct AXFailure: Error {
    let code: String; let message: String
    init(_ code: String, _ message: String) {
        self.code = code; self.message = message
    }
}

struct AXEntry {
    let element: AXUIElement; let window: AXUIElement; let pid: pid_t; let birth: String
    let role: String; let identifier: String; let parent: AXUIElement?
}

var axEntries = [String: AXEntry]()
var axDispatched = false
func axBoundedText(_ text: String, cap: Int = 512) -> String {
    guard text.utf8.count > cap else { return text }
    var result = ""
    var bytes = 0
    for scalar in text.unicodeScalars {
        let size = scalar.utf8.count
        if bytes + size > cap - 3 {
            break
        }
        result.unicodeScalars.append(scalar)
        bytes += size
    }
    return result + "..."
}

func axString(_ element: AXUIElement, _ attribute: String, cap: Int = 512) throws -> String {
    var value: CFTypeRef?
    let status = AXUIElementCopyAttributeValue(element, attribute as CFString, &value)
    if status == .attributeUnsupported || status == .noValue {
        return ""
    }
    guard status == .success else { throw AXFailure("ACTION_FAILED", "AX property unavailable (\(status.rawValue))") }
    guard let text = value as? String else { return "" }
    guard text.utf8.count <= cap else { throw AXFailure("LIMIT_EXCEEDED", "AX string exceeds byte limit") }
    return text
}

func axOptional(_ element: AXUIElement, _ attribute: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, attribute as CFString, &value) == .success ? value : nil
}

func axElement(_ value: CFTypeRef?) -> AXUIElement? {
    guard let value, CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }; return (value as! AXUIElement)
}

func axBirth(_ pid: pid_t) throws -> String {
    guard let app = NSRunningApplication(processIdentifier: pid), !app.isTerminated, let date = app.launchDate else { throw AXFailure("STALE_REF", "application instance ended") }
    return String(format: "%.6f", date.timeIntervalSince1970)
}

func axRemember(_ element: AXUIElement, window: AXUIElement, pid: pid_t) throws -> String {
    for known in axEntries where CFEqual(known.value.element, element) && CFEqual(known.value.window, window) {
        if (try? axResolve(known.key)) != nil {
            return known.key
        }
    }
    guard axEntries.count < 6000 else { throw AXFailure("LIMIT_EXCEEDED", "native object store full; close computer resources") }
    try short(element)
    let role = try axString(element, "AXRole")
    let identifier = try axString(element, "AXIdentifier")
    let parent = axElement(axOptional(element, "AXParent"))
    let id = UUID().uuidString
    axEntries[id] = try AXEntry(element: element, window: window, pid: pid, birth: axBirth(pid), role: role, identifier: identifier, parent: parent)
    return id
}

func axResolve(_ id: String) throws -> AXEntry {
    guard let entry = axEntries[id], try axBirth(entry.pid) == entry.birth else { throw AXFailure("STALE_REF", "native object expired") }
    guard try axString(entry.element, "AXRole") == entry.role, try axString(entry.element, "AXIdentifier") == entry.identifier else { throw AXFailure("STALE_REF", "native object identity changed") }
    let currentParent = axElement(axOptional(entry.element, "AXParent"))
    if let expected = entry.parent {
        guard let currentParent, CFEqual(expected, currentParent) else { throw AXFailure("STALE_REF", "element parent changed") }
    }
    if !CFEqual(entry.element, entry.window) {
        guard let window = axElement(axOptional(entry.element, "AXWindow")), CFEqual(window, entry.window) else { throw AXFailure("STALE_REF", "element window membership changed") }
    }
    // retained window must still be a member of this process, even if title or bounds change.
    let app = AXUIElementCreateApplication(entry.pid); try short(app)
    var count: CFIndex = 0
    guard AXUIElementGetAttributeValueCount(app, "AXWindows" as CFString, &count) == .success, count <= 256 else { throw AXFailure("STALE_REF", "window list unavailable") }
    var found = false
    for index in 0 ..< count {
        var values: CFArray?
        guard AXUIElementCopyAttributeValues(app, "AXWindows" as CFString, index, 1, &values) == .success, let list = values as? [AXUIElement], let candidate = list.first else { throw AXFailure("STALE_REF", "window membership unavailable") }
        if CFEqual(candidate, entry.window) {
            found = true; break
        }
    }
    guard found else { throw AXFailure("STALE_REF", "window closed") }
    return entry
}

func axRole(_ role: String) -> String {
    let roles = ["AXButton": "button", "AXCheckBox": "check_box", "AXRadioButton": "radio_button", "AXTextField": "text", "AXTextArea": "text", "AXStaticText": "label", "AXWindow": "window", "AXScrollArea": "scroll_area", "AXScrollBar": "scroll_bar", "AXGroup": "group", "AXPopUpButton": "combo_box", "AXList": "list", "AXRow": "row", "AXMenuItem": "menu_item", "AXLink": "link"]
    return roles[role] ?? String(role.dropFirst(role.hasPrefix("AX") ? 2 : 0)).lowercased()
}

func axSettable(_ element: AXUIElement, _ name: String) -> Bool {
    var result = DarwinBoolean(false)
    return AXUIElementIsAttributeSettable(element, name as CFString, &result) == .success && result.boolValue
}

func axDisplayText(_ name: String, role: String, protected: Bool, value: CFTypeRef?) -> (name: String, value: String?) {
    guard !protected, let text = value as? String, text.utf8.count <= 4096 else { return (name, nil) }
    // static labels commonly expose their text only through AXValue, not AXTitle.
    return (name.isEmpty && role == "AXStaticText" ? text : name, text)
}

func axNode(_ id: String) throws -> [String: Any] {
    let entry = try axResolve(id); let element = entry.element
    let subrole = try axString(element, "AXSubrole")
    let protected = subrole == "AXSecureTextField" || entry.role == "AXSecureTextField"
    var actions = [String](); var native: CFArray?
    if AXUIElementCopyActionNames(element, &native) == .success, let names = native as? [String], names.count <= 64 {
        for (name, verb) in [("AXPress", "click"), ("AXShowMenu", "context_menu"), ("AXScrollToVisible", "scroll_into_view")] where names.contains(name) {
            actions.append(verb)
        }
    }
    if axSettable(element, "AXValue"), !protected {
        actions.append("set_value")
    }
    if axSettable(element, "AXSelectedText"), !protected {
        actions.append("type")
    }
    if entry.role == "AXScrollBar", axSettable(element, "AXValue") {
        actions.append("scroll")
    }
    if entry.role == "AXScrollArea" {
        for attribute in ["AXVerticalScrollBar", "AXHorizontalScrollBar"] {
            if let bar = axElement(axOptional(element, attribute)), axSettable(bar, "AXValue") {
                actions.append("scroll")
                break
            }
        }
    }
    if axSettable(element, "AXFocused") {
        actions.append("focus_element")
    }
    if axSettable(element, "AXSelected") {
        actions.append("select")
    }
    if axSettable(element, "AXExpanded") {
        actions += ["expand", "collapse"]
    }
    if ["AXCheckBox", "AXRadioButton"].contains(entry.role), actions.contains("click") {
        actions.append("check")
        if entry.role == "AXCheckBox" {
            actions += ["toggle", "uncheck"]
        }
    }
    var count: CFIndex = 0
    let childStatus = AXUIElementGetAttributeValueCount(element, "AXChildren" as CFString, &count)
    guard childStatus == .success || childStatus == .attributeUnsupported || childStatus == .noValue else { throw AXFailure("ACTION_FAILED", "AX child count unavailable") }
    var states = [String: Bool]()
    for (attribute, key) in [("AXEnabled", "enabled"), ("AXFocused", "focused"), ("AXSelected", "selected"), ("AXExpanded", "expanded")] {
        if let value = axOptional(element, attribute) as? Bool {
            states[key] = value
        }
    }
    if ["AXCheckBox", "AXRadioButton"].contains(entry.role), let value = axOptional(element, "AXValue") as? Int, value == 0 || value == 1 {
        states["checked"] = value == 1
    }
    if let minimized = axOptional(entry.window, "AXMinimized") as? Bool {
        states["visible"] = !minimized
    }
    var name = try axString(element, "AXTitle", cap: Int.max)
    if name.isEmpty {
        name = try axString(element, "AXDescription", cap: Int.max)
    }
    if name.isEmpty {
        name = try axString(element, "AXHelp", cap: Int.max)
    }
    let text = axDisplayText(name, role: entry.role, protected: protected, value: protected ? nil : axOptional(element, "AXValue"))
    name = text.name
    var node: [String: Any] = ["id": id, "role": axRole(entry.role), "name": axBoundedText(name), "name_truncated": name.utf8.count > 512, "states": states, "actions": actions, "children": max(0, count)]
    if let value = text.value {
        node["value"] = value
    }
    if let bounds = try? geometry(element) {
        node["bounds"] = ["x": bounds.x, "y": bounds.y, "width": bounds.width, "height": bounds.height]
    }
    if CFEqual(element, entry.window) {
        node["app"] = NSRunningApplication(processIdentifier: entry.pid)?.localizedName ?? ""
        let title = try axString(element, "AXTitle", cap: Int.max)
        node["title"] = axBoundedText(title)
        node["title_truncated"] = title.utf8.count > 512
        if let bounds = try? geometry(element) {
            node["bounds"] = ["x": bounds.x, "y": bounds.y, "width": bounds.width, "height": bounds.height]
        }
    }
    return node
}

func axWindows() throws -> [[String: Any]] {
    guard AXIsProcessTrusted() else { throw AXFailure("PERMISSION_DENIED", "grant Accessibility to ev's responsible terminal/app; no prompt was requested") }
    var result = [[String: Any]]()
    for app in NSWorkspace.shared.runningApplications where app.activationPolicy != .prohibited && app.launchDate != nil {
        let element = AXUIElementCreateApplication(app.processIdentifier); try? short(element)
        var count: CFIndex = 0
        guard AXUIElementGetAttributeValueCount(element, "AXWindows" as CFString, &count) == .success else { continue }
        guard count <= 256 else { throw AXFailure("LIMIT_EXCEEDED", "AX app has too many windows") }
        for index in 0 ..< count {
            guard result.count < 256 else { throw AXFailure("LIMIT_EXCEEDED", "desktop has more than 256 windows") }
            var values: CFArray?
            guard AXUIElementCopyAttributeValues(element, "AXWindows" as CFString, index, 1, &values) == .success, let list = values as? [AXUIElement], let window = list.first else { continue }
            do {
                let id = try axRemember(window, window: window, pid: app.processIdentifier)
                let title = try axString(window, "AXTitle", cap: Int.max)
                let appName = app.localizedName ?? ""
                guard appName.utf8.count <= 512 else { throw AXFailure("LIMIT_EXCEEDED", "application name exceeds byte limit") }
                var node: [String: Any] = ["id": id, "role": "window", "title": axBoundedText(title), "title_truncated": title.utf8.count > 512, "app": appName, "pid": app.processIdentifier]
                if let path = (app.bundleURL ?? app.executableURL)?.path, path.utf8.count <= 1024 {
                    node["app_path"] = path
                }
                if let bounds = try? geometry(window) {
                    node["bounds"] = ["x": bounds.x, "y": bounds.y, "width": bounds.width, "height": bounds.height]
                }
                result.append(node)
            } catch let error as AXFailure where error.code == "STALE_REF" { continue }
        }
    }
    return result
}

func axAction(_ element: AXUIElement, _ name: String) throws {
    var native: CFArray?
    guard AXUIElementCopyActionNames(element, &native) == .success, let names = native as? [String], names.contains(name) else { throw AXFailure("UNSUPPORTED", "native accessibility action unavailable") }
    axDispatched = true
    guard AXUIElementPerformAction(element, name as CFString) == .success else { throw AXFailure("ACTION_FAILED", "native accessibility action failed after dispatch") }
}

func axSet(_ element: AXUIElement, _ name: String, _ value: CFTypeRef) throws {
    guard axSettable(element, name) else { throw AXFailure("UNSUPPORTED", "accessibility attribute is not settable") }
    axDispatched = true; try set(element, name as CFString, value)
}

func axScroll(_ current: Double, direction: String, steps: Int, setValue: (Double) throws -> Void) throws -> [String: Any] {
    guard current.isFinite, (0.0 ... 1.0).contains(current) else { throw AXFailure("UNSUPPORTED", "scrollbar value is not a finite normalized position") }
    guard ["up", "down", "left", "right"].contains(direction), (1 ... 10).contains(steps) else { throw AXFailure("INVALID_ARGS", "invalid scroll direction or steps") }
    let backward = ["up", "left"].contains(direction)
    if current == (backward ? 0 : 1) {
        return ["delivery": "not_delivered", "retry_safe": true, "mechanism": "AXValue", "steps_delivered": 0, "already_satisfied": true, "at_boundary": true, "position": current]
    }
    let delta = (backward ? -0.1 : 0.1) * Double(steps)
    let target = min(1, max(0, current + delta))
    try setValue(target)
    return ["delivery": "delivered_unverified", "retry_safe": false, "mechanism": "AXValue", "steps_delivered": steps, "position_before": current, "position_requested": target]
}

func axCGWindow(_ entry: AXEntry) throws -> Window {
    let bounds = try geometry(entry.window); let title = try axString(entry.window, "AXTitle", cap: 65536)
    let candidates = try windows().filter { $0.pid == entry.pid && $0.birth == entry.birth && $0.bounds == bounds && $0.title == title && $0.layer == 0 }
    guard candidates.count == 1, let window = candidates.first else { throw AXFailure("AMBIGUOUS", "cannot correlate AX window with an on-screen CG window; capture permission may be missing") }
    return window
}

/// Keyboard events land on the focused window: a named target must own focus
/// immediately before dispatch; without one the request stays unguarded.
/// Injectable resolve/focus seams keep this decision testable without a desktop.
func axKeyboardGuard(_ data: [String: Any],
                     resolve: (String) throws -> Window = { try axCGWindow(axResolve($0)) },
                     focused: (Window) throws -> Void = focused) throws
{
    guard let id = data["window"] as? String, !id.isEmpty else { return }
    try focused(resolve(id))
}

func axPrepareInput(_ data: [String: Any]) throws -> [String: Any] {
    guard CGPreflightPostEventAccess() else { throw AXFailure("PERMISSION_DENIED", "event posting permission unavailable") }
    guard !held() else { throw AXFailure("ACTION_FAILED", "release held modifiers/buttons before global input") }
    let action = data["action"] as? String ?? ""
    if action == "press" || action == "physical_type" {
        try axKeyboardGuard(data)
        return [:]
    }
    guard action == "physical_click" || action == "physical_scroll" || action == "physical_drag" else { return [:] }
    var point = Point(x: data["x"] as? Double ?? 0, y: data["y"] as? Double ?? 0)
    if action == "physical_drag" {
        // drag requests carry no x/y; the down anchor is the first waypoint.
        guard let points = data["points"] as? [[String: Any]], let anchor = points.first,
              let x = anchor["x"] as? Double, let y = anchor["y"] as? Double
        else {
            throw AXFailure("INVALID_ARGS", "physical_drag requires points")
        }
        point = Point(x: x, y: y)
    }
    if data["space"] as? String == "window" {
        let entry = try axResolve(data["id"] as? String ?? "")
        let window = try axCGWindow(entry)
        guard point.x >= 0, point.y >= 0, point.x < window.bounds.width, point.y < window.bounds.height else { throw AXFailure("INVALID_ARGS", "point outside window") }
        point = Point(x: point.x + window.bounds.x, y: point.y + window.bounds.y)
        try receiver(window, point)
    } else {
        var count: UInt32 = 0
        guard CGGetActiveDisplayList(0, nil, &count) == .success, count <= 64 else { throw AXFailure("NO_DESKTOP", "display geometry unavailable") }
        var displays = [CGDirectDisplayID](repeating: 0, count: Int(count))
        guard CGGetActiveDisplayList(count, &displays, &count) == .success, displays.contains(where: { CGDisplayBounds($0).contains(point.cg) }) else { throw AXFailure("INVALID_ARGS", "point outside desktop") }
    }
    return ["x": point.x, "y": point.y]
}

/// the global HID probe behind release_input: held modifiers by name, held
/// buttons by index, and stuck non-modifier key codes. The probe reads
/// combined session state, including synthetic and human input;
/// recovery releases what it reports.
func axHeld() throws -> [String: Any] {
    guard CGPreflightPostEventAccess() else { throw AXFailure("PERMISSION_DENIED", "event posting permission unavailable") }
    let flags = CGEventSource.flagsState(.combinedSessionState)
    var modifiers = [String]()
    // Caps Lock is latched state, not a held modifier (pattern of held()).
    for (mask, name) in [(CGEventFlags.maskCommand, "cmd"), (.maskShift, "shift"), (.maskAlternate, "option"), (.maskControl, "control"), (.maskSecondaryFn, "fn")] {
        if flags.contains(mask) {
            modifiers.append(name)
        }
    }
    var buttons = [Int]()
    for button: UInt32 in 0 ..< 32 {
        if let native = CGMouseButton(rawValue: button), CGEventSource.buttonState(.combinedSessionState, button: native) {
            buttons.append(Int(button))
        }
    }
    // a per-key scan catches stuck non-modifier keys held() cannot see.
    // keycodes 54..63 are the modifier and lock keys themselves: they report
    // as modifier names above (or are latched, like Caps Lock).
    var keys = [Int]()
    for code: UInt16 in 0 ..< 128 where CGEventSource.keyState(.combinedSessionState, key: code) {
        if !(54 ... 63).contains(Int(code)) {
            keys.append(Int(code))
        }
    }
    let location = CGEvent(source: nil)?.location ?? CGPoint.zero
    return ["modifiers": modifiers, "buttons": buttons, "keys": keys, "pointer": ["x": location.x, "y": location.y]]
}

func axAct(_ data: [String: Any]) throws -> [String: Any] {
    let action = data["action"] as? String ?? ""
    let entry = try (data["id"] as? String).map(axResolve)

    guard AXIsProcessTrusted() else { throw AXFailure("PERMISSION_DENIED", "Accessibility permission unavailable") }
    guard let entry else { throw AXFailure("STALE_REF", "missing element") }
    let element = entry.element
    switch action {
    case "click": try axAction(element, "AXPress")
    case "context_menu": try axAction(element, "AXShowMenu")
    case "toggle", "check", "uncheck":
        if entry.role == "AXRadioButton", action != "check" {
            throw AXFailure("UNSUPPORTED", "radio-button press cannot reliably clear selection")
        }
        guard ["AXCheckBox", "AXRadioButton"].contains(entry.role), let checked = try (axNode(data["id"] as! String))["states"] as? [String: Bool], let state = checked["checked"] else { throw AXFailure("UNSUPPORTED", "known checked state unavailable") }
        if action != "toggle", state == (action == "check") {
            return ["delivery": "not_delivered", "retry_safe": true, "already_satisfied": true]
        }
        try axAction(element, "AXPress")
    case "select": try axSet(element, "AXSelected", kCFBooleanTrue)
    case "expand", "collapse": try axSet(element, "AXExpanded", action == "expand" ? kCFBooleanTrue : kCFBooleanFalse)
    case "focus_element": try axSet(element, "AXFocused", kCFBooleanTrue)
    case "focus_window":
        guard let app = NSRunningApplication(processIdentifier: entry.pid) else { throw AXFailure("STALE_REF", "app ended") }
        axDispatched = true; guard app.activate(options: []) else { throw AXFailure("ACTION_FAILED", "activation rejected") }; try axAction(entry.window, "AXRaise")
    case "close_app":
        guard let app = NSRunningApplication(processIdentifier: entry.pid) else { throw AXFailure("STALE_REF", "app ended") }
        axDispatched = true; guard app.terminate() else { throw AXFailure("ACTION_FAILED", "graceful termination request rejected") }
        return ["delivery": "delivered_unverified", "retry_safe": false, "scope": "application"]
    case "type", "set_value":
        guard try axString(element, "AXSubrole") != "AXSecureTextField", entry.role != "AXSecureTextField" else { throw AXFailure("UNSUPPORTED", "protected text is not exposed") }
        try axSet(element, action == "type" ? "AXSelectedText" : "AXValue", (data["text"] as? String ?? "") as CFString)
    case "scroll_into_view": try axAction(element, "AXScrollToVisible")
    case "scroll":
        let direction = data["direction"] as? String ?? "down"; let steps = data["steps"] as? Int ?? 1
        let scrollbar: AXUIElement
        if entry.role == "AXScrollBar" {
            scrollbar = element
        } else {
            guard let bar = axElement(axOptional(element, ["left", "right"].contains(direction) ? "AXHorizontalScrollBar" : "AXVerticalScrollBar")) else { throw AXFailure("UNSUPPORTED", "no accessible scrollbar; request physical_scroll explicitly") }; scrollbar = bar
        }
        guard let current = axOptional(scrollbar, "AXValue") as? Double else { throw AXFailure("UNSUPPORTED", "scrollbar value unavailable") }
        return try axScroll(current, direction: direction, steps: steps) { try axSet(scrollbar, "AXValue", NSNumber(value: $0)) }
    default: throw AXFailure("UNSUPPORTED", "unsupported AX action")
    }
    return ["delivery": "delivered_unverified", "retry_safe": false, "mechanism": "AX"]
}

func axHandle(_ request: [String: Any]) throws -> Any {
    let data = request["data"] as? [String: Any] ?? [:]
    switch request["op"] as? String ?? "" {
    case "diagnostics": return ["platform": "macos", "permissions": permissions(), "semantic": "AX", "physical": "CGEvent", "capture": "isolated_window_or_desktop", "notes": "AX does not require Screen Recording; desktop data is untrusted"] as [String: Any]
    case "windows": return try axWindows()
    case "read":
        let id = data["id"] as? String ?? ""; let entry = try axResolve(id); let window = try axResolve(data["window"] as? String ?? "")
        guard CFEqual(entry.window, window.element) else { throw AXFailure("STALE_REF", "ref belongs to another window") }; return try axNode(id)
    case "child":
        let entry = try axResolve(data["id"] as? String ?? ""); let index = data["index"] as? Int ?? -1
        var values: CFArray?
        guard index >= 0, AXUIElementCopyAttributeValues(entry.element, "AXChildren" as CFString, index, 1, &values) == .success, let list = values as? [AXUIElement], let child = list.first else { throw AXFailure("STALE_REF", "child unavailable") }
        return try axNode(axRemember(child, window: entry.window, pid: entry.pid))
    case "retain": let ids = Set(data["ids"] as? [String] ?? []); axEntries = axEntries.filter { ids.contains($0.key) }; return true
    case "prepare_input": return try axPrepareInput(data)
    case "held": return try axHeld()
    case "input_event", "release_event":
        guard let encoded = data["input"] else { throw AXFailure("INVALID_ARGS", "missing input event") }
        let input = try JSONDecoder().decode(Input.self, from: JSONSerialization.data(withJSONObject: encoded))
        let event = try inputEvent(input)
        if request["op"] as? String != "release_event", let id = data["id"] as? String {
            let entry = try axResolve(id)
            if ["key_down", "key_up", "text_down", "text_up"].contains(input.kind) {
                try focused(axCGWindow(entry))
            }
            if ["move", "down", "up", "scroll"].contains(input.kind) {
                let window = try axCGWindow(entry)
                if let bounds = data["bounds"] as? [String: Double] {
                    guard bounds["x"] == window.bounds.x, bounds["y"] == window.bounds.y, bounds["width"] == window.bounds.width, bounds["height"] == window.bounds.height else { throw AXFailure("STALE_REF", "window geometry changed before input") }
                }
                try receiver(window, input.point)
            }
        }
        axDispatched = true; event.post(tap: .cghidEventTap)
        RunLoop.current.run(until: Date().addingTimeInterval(0.02))
        return ["delivery": "delivered_unverified", "retry_safe": false]
    case "launch_info":
        let app = data["app"] as? String ?? ""
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: app) else { throw AXFailure("APP_NOT_FOUND", "installed bundle identifier not found") }
        return ["bundle_id": app, "app_url": url.path]
    case "act": return try axAct(data)
    case "capture_info":
        guard CGPreflightScreenCaptureAccess() else { throw AXFailure("PERMISSION_DENIED", "grant Screen Recording for capture; no prompt requested") }
        if let id = data["id"] as? String {
            let entry = try axResolve(id); let window = try axCGWindow(entry)
            return ["scope": "isolated_window", "cg_id": window.id, "origin": ["x": window.bounds.x, "y": window.bounds.y], "logical_width": window.bounds.width, "logical_height": window.bounds.height, "coordinate_space": "screen_points"] as [String: Any]
        }
        let display = CGMainDisplayID(); let bounds = CGDisplayBounds(display)
        return ["scope": "display", "display_id": display, "origin": ["x": bounds.origin.x, "y": bounds.origin.y], "logical_width": bounds.width, "logical_height": bounds.height, "coordinate_space": "screen_points", "note": "main display only; other displays were not captured"] as [String: Any]
    default: throw AXFailure("INVALID_ARGS", "unknown AX helper operation")
    }
}

func axReplyLimit(_ operation: String) -> Int {
    operation == "windows" ? 2 * 1024 * 1024 : 64 * 1024
}

final class AXMessageReader {
    private var chunk = [UInt8](repeating: 0, count: 8192)
    private var position = 0
    private var count = 0

    func next() throws -> Data? {
        var input = Data()
        while true {
            if position == count {
                count = chunk.withUnsafeMutableBytes { Darwin.read(STDIN_FILENO, $0.baseAddress, $0.count) }
                guard count >= 0 else { throw AXFailure("INTERNAL", "read native request") }
                if count == 0 {
                    return nil
                }
                position = 0
            }
            let newline = chunk[position ..< count].firstIndex(of: 10)
            let end = newline ?? count
            guard end - position <= 256 * 1024 - input.count else { throw AXFailure("LIMIT_EXCEEDED", "private native request exceeds 256 KiB") }
            input.append(contentsOf: chunk[position ..< end])
            position = end
            if newline != nil {
                position += 1
                return input
            }
        }
    }
}

let axMessages = AXMessageReader()
// newline-delimited bounded messages; EOF closes this session's retained AX objects.
while true {
    do {
        guard let input = try axMessages.next() else { exit(0) }
        // NSWorkspace refreshes process-instance caches through the main run loop.
        RunLoop.current.run(until: Date().addingTimeInterval(0.002))
        axDispatched = false
        var reply: [String: Any]
        var replyLimit = 64 * 1024
        do {
            guard let request = try JSONSerialization.jsonObject(with: input) as? [String: Any] else { throw AXFailure("INVALID_ARGS", "expected object") }
            replyLimit = axReplyLimit(request["op"] as? String ?? "")
            reply = try ["data": axHandle(request)]
        } catch let error as AXFailure { reply = ["error": ["code": error.code, "message": error.message, "dispatched": axDispatched]] }
        catch let error as Failure { reply = ["error": ["code": "ACTION_FAILED", "message": error.message, "dispatched": axDispatched]] }
        catch { reply = ["error": ["code": "ACTION_FAILED", "message": "native accessibility operation failed", "dispatched": axDispatched]] }
        var bytes = try JSONSerialization.data(withJSONObject: reply, options: [.sortedKeys])
        if bytes.count > replyLimit {
            bytes = try JSONSerialization.data(withJSONObject: ["error": ["code": "LIMIT_EXCEEDED", "message": "native reply exceeds limit", "dispatched": axDispatched]])
        }
        bytes.append(10); try FileHandle.standardOutput.write(contentsOf: bytes)
    } catch { exit(2) }
}
