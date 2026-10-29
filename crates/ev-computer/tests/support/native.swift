import AppKit
import ApplicationServices

// private file IPC changes only this fixture, never the clipboard or input source.
let root = URL(fileURLWithPath: CommandLine.arguments[1])
var ingress = [[String: Any]]()
var sentinel: String?
var clicks = 0
final class Application: NSApplication {
    override func sendEvent(_ event: NSEvent) {
        if event.type == .keyDown || event.type == .keyUp {
            if event.type == .keyDown, let sentinel, event.characters == sentinel {
                try! Data(sentinel.utf8).write(to: root.appendingPathComponent("ingress-marker"), options: .atomic)
            }
            ingress.append(["kind": event.type == .keyDown ? "down" : "up", "text": event.characters ?? "", "key_code": event.keyCode, "flags": event.modifierFlags.rawValue, "window": event.windowNumber, "key_window": keyWindow?.windowNumber ?? 0, "responder": keyWindow?.firstResponder.map { String(describing: type(of: $0)) } ?? "nil"])
        }
        super.sendEvent(event)
    }
}

guard let app = Application.shared as? Application else { fputs("fixture principal application class unavailable\n", stderr); exit(2) }
app.setActivationPolicy(.regular)
// AppKit resolves Command shortcuts through the menu and responder chain.
let menu = NSMenu()
let edit = NSMenuItem()
let commands = NSMenu(title: "Edit")
commands.addItem(NSMenuItem(title: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a"))
edit.submenu = commands
menu.addItem(edit)
app.mainMenu = menu
var events = [[String: Any]]()
var theft: [String: Any]?
@MainActor enum Identity {
    static func birth(_ app: NSRunningApplication) -> String {
        app.launchDate.map { String(format: "%.6f", $0.timeIntervalSince1970) } ?? ""
    }
}

final class Editor: NSTextView {
    override func keyDown(with event: NSEvent) {
        events.append(["kind": "down", "text": event.characters ?? ""])
        super.keyDown(with: event)
        if let target = theft {
            theft = nil
            let pid = (target["pid"] as! NSNumber).int32Value
            if let other = NSRunningApplication(processIdentifier: pid),
               other.executableURL == NSRunningApplication.current.executableURL,
               Identity.birth(other) == target["birth"] as? String
            {
                _ = other.activate()
            }
        }
    }

    override func keyUp(with event: NSEvent) {
        events.append(["kind": "up", "text": event.characters ?? ""])
        super.keyUp(with: event)
    }
}

final class ButtonTarget: NSObject {
    @objc func clicked(_: Any?) {
        clicks += 1
    }
}

let buttonTarget = ButtonTarget()
let window = NSWindow(contentRect: NSRect(x: 180, y: 220, width: 560, height: 360), styleMask: [.titled, .closable], backing: .buffered, defer: false)
window.title = "ev owned native input fixture"
let editor = Editor(frame: NSRect(x: 0, y: 0, width: 560, height: 360))
editor.isRichText = false
editor.isAutomaticQuoteSubstitutionEnabled = false
editor.isAutomaticDashSubstitutionEnabled = false
editor.isAutomaticTextReplacementEnabled = false
editor.isAutomaticSpellingCorrectionEnabled = false
let content = NSView(frame: NSRect(x: 0, y: 0, width: 560, height: 360))
editor.frame = content.bounds
content.addSubview(editor)
let button = NSButton(frame: NSRect(x: 20, y: 20, width: 120, height: 32))
button.title = "Owned button"
button.target = buttonTarget
button.action = #selector(ButtonTarget.clicked(_:))
content.addSubview(button)
window.contentView = content
window.makeFirstResponder(editor)
window.orderFront(nil)
@MainActor func snapshot() -> [String: Any] {
    let current = NSRunningApplication.current
    var focused: CFTypeRef?
    var axPID: pid_t = 0
    var focusedWindow: CFTypeRef?
    var position: CFTypeRef?
    let system = AXUIElementCreateSystemWide()
    if AXUIElementCopyAttributeValue(system, kAXFocusedApplicationAttribute as CFString, &focused) == .success, let focused {
        let element = focused as! AXUIElement
        AXUIElementGetPid(element, &axPID)
        if AXUIElementCopyAttributeValue(element, kAXFocusedWindowAttribute as CFString, &focusedWindow) == .success, let focusedWindow {
            _ = AXUIElementCopyAttributeValue(focusedWindow as! AXUIElement, kAXPositionAttribute as CFString, &position)
        }
    }
    var point = CGPoint(x: -1, y: -1)
    if let position {
        _ = AXValueGetValue(position as! AXValue, .cgPoint, &point)
    }
    let buttonScreen = window.convertToScreen(button.convert(button.bounds, to: nil))
    let selection = editor.selectedRange()
    return ["button_x": buttonScreen.midX - window.frame.minX, "button_y": window.frame.maxY - buttonScreen.midY, "clicks": clicks, "selection_location": selection.location, "selection_length": selection.length, "pid": current.processIdentifier, "birth": Identity.birth(current), "bundle": current.bundleURL?.path ?? "", "executable": current.executableURL?.path ?? "", "finished": current.isFinishedLaunching, "window_id": window.windowNumber, "foreground": NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0, "ax_pid": axPID, "ax_x": point.x, "ax_y": point.y, "text": editor.string, "marked": editor.hasMarkedText(), "events": events, "ingress": ingress, "editor_first": window.firstResponder === editor, "key_window": window.isKeyWindow, "app_active": app.isActive]
}

@MainActor func write(_ data: [String: Any], _ name: String) {
    try! JSONSerialization.data(withJSONObject: data, options: [.sortedKeys]).write(to: root.appendingPathComponent(name), options: .atomic)
}

let timer = Timer.scheduledTimer(withTimeInterval: 0.01, repeats: true) { _ in
    MainActor.assumeIsolated {
        let path = root.appendingPathComponent("command.json")
        guard let data = try? Data(contentsOf: path), let command = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else { return }
        try! FileManager.default.removeItem(at: path)
        let op = command["op"] as! String
        switch op {
        case "clear": editor.unmarkText(); editor.string = ""; editor.setSelectedRange(NSRange(location: 0, length: 0)); window.makeFirstResponder(editor); events = []; ingress = []; sentinel = nil
        case "sentinel": sentinel = command["text"] as? String
        case "mark": editor.setMarkedText("pending", selectedRange: NSRange(location: 7, length: 0), replacementRange: NSRange(location: NSNotFound, length: 0))
        case "theft": theft = command
        default: break
        }
        var result = snapshot(); result["sequence"] = command["sequence"]
        write(result, "reply.json")
        if op == "quit" {
            app.terminate(nil)
        }
    }
}

MainActor.assumeIsolated { write(snapshot(), "ready.json") }
app.run()
