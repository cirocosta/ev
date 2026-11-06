import AppKit

let root = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : Bundle.main.object(forInfoDictionaryKey: "EVFixtureRoot") as! String)
let app = NSApplication.shared
app.setActivationPolicy(.regular)
let menu = NSMenu(); let edit = NSMenuItem(); let commands = NSMenu(title: "Edit")
commands.addItem(NSMenuItem(title: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a"))
edit.submenu = commands; menu.addItem(edit); app.mainMenu = menu
var clicks = 0
var rowCount = 100
var sample = 0
var downs = 0
var keyDowns = 0
var keyUps = 0
var heldModifiers = 0
var drags = 0
var ups = 0
var drops = 0
let window = NSWindow(contentRect: NSRect(x: 150, y: 150, width: 560, height: 420), styleMask: [.titled, .closable], backing: .buffered, defer: false)
window.title = (try? String(contentsOf: root.appendingPathComponent("title"), encoding: .utf8)) ?? "ev accessible macOS fixture"
window.setAccessibilityIdentifier("window-a")
let content = NSView(frame: NSRect(x: 0, y: 0, width: 560, height: 420))
let editor = NSTextField(frame: NSRect(x: 20, y: 370, width: 520, height: 28))
editor.setAccessibilityLabel("Editor")
editor.setAccessibilityIdentifier("editor-a")
content.addSubview(editor)
final class DragSurface: NSView {
    override func mouseDown(with _: NSEvent) {}
    override func mouseDragged(with _: NSEvent) {}
    override func mouseUp(with _: NSEvent) {}
}

let dragSource = DragSurface(frame: NSRect(x: 400, y: 290, width: 100, height: 24))
dragSource.setAccessibilityElement(true)
dragSource.setAccessibilityRole(.group)
dragSource.setAccessibilityLabel("Drag source")
content.addSubview(dragSource)
let label = NSTextField(labelWithString: "Ready"); label.frame = NSRect(x: 20, y: 290, width: 300, height: 24); content.addSubview(label)
final class Target: NSObject { @objc func activate(_: Any?) {
    clicks += 1; label.stringValue = "Activated \(clicks)"
} }
let target = Target()
let button = NSButton(frame: NSRect(x: 20, y: 325, width: 150, height: 32)); button.title = "Activate"; button.target = target; button.action = #selector(Target.activate(_:)); content.addSubview(button)
let check = NSButton(checkboxWithTitle: "Option", target: nil, action: nil); check.frame = NSRect(x: 200, y: 325, width: 150, height: 32); content.addSubview(check)
let pane = NSScrollView(frame: NSRect(x: 20, y: 20, width: 520, height: 260)); pane.setAccessibilityLabel("Scrollable content"); pane.hasVerticalScroller = true; pane.autohidesScrollers = false
let rows = NSView(frame: NSRect(x: 0, y: 0, width: 500, height: 3000))
for index in 0 ..< 100 {
    let row = NSTextField(labelWithString: "Row \(index)"); row.frame = NSRect(x: 10, y: index * 30, width: 300, height: 24); rows.addSubview(row)
}

pane.documentView = rows; content.addSubview(pane); window.contentView = content
window.makeKeyAndOrderFront(nil); app.activate()
/// the owned drag detector: counters observe synthetic posts and a drop lands
/// only when the release reaches the label surface and no cancel marker exists.
let dragMonitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .leftMouseDragged]) { event in
    switch event.type {
    case .leftMouseDown: downs += 1
    case .leftMouseDragged: drags += 1
    case .leftMouseUp:
        ups += 1
        let point = content.convert(event.locationInWindow, from: nil)
        let refused = FileManager.default.fileExists(atPath: root.appendingPathComponent("cancel-drop").path)
        if !refused, label.frame.contains(point) {
            drops += 1
        }
    default: break
    }
    return event
}

_ = dragMonitor
/// the keyboard detector: counts key downs and key ups that reach this app and
/// tracks the modifiers currently held, so an interrupted chord's cleanup is
/// visible as held modifiers returning to zero with every down matched by an up.
let keyMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) { event in
    switch event.type {
    case .keyDown:
        keyDowns += 1
    case .keyUp:
        keyUps += 1
    case .flagsChanged:
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        var count = 0
        if flags.contains(.shift) {
            count += 1
        }
        if flags.contains(.control) {
            count += 1
        }
        if flags.contains(.option) {
            count += 1
        }
        if flags.contains(.command) {
            count += 1
        }
        if flags.contains(.function) {
            count += 1
        }
        heldModifiers = count
    default:
        break
    }
    return event
}

_ = keyMonitor
let timer = Timer.scheduledTimer(withTimeInterval: 0.02, repeats: true) { _ in
    MainActor.assumeIsolated {
        let grow = root.appendingPathComponent("large-tree")
        if FileManager.default.fileExists(atPath: grow.path) {
            try? FileManager.default.removeItem(at: grow)
            rows.setFrameSize(NSSize(width: 500, height: 18000))
            for index in rowCount ..< 600 {
                let row = NSTextField(labelWithString: "Row \(index)")
                row.frame = NSRect(x: 10, y: index * 30, width: 300, height: 24)
                rows.addSubview(row)
            }
            rowCount = 600
        }
        for name in ["long-text", "change-editor", "change-window"] {
            let path = root.appendingPathComponent(name)
            if FileManager.default.fileExists(atPath: path.path) {
                try? FileManager.default.removeItem(at: path)
                if name == "long-text" {
                    editor.stringValue = String(repeating: "x", count: 5000)
                }
                if name == "change-editor" {
                    editor.setAccessibilityIdentifier("editor-b")
                }
                if name == "change-window" {
                    window.setAccessibilityIdentifier("window-b")
                }
            }
        }
        let selection = (window.firstResponder as? NSTextView)?.selectedRange() ?? NSRange(location: 0, length: 0)
        sample += 1
        let state: [String: Any] = ["sample": sample, "pid": ProcessInfo.processInfo.processIdentifier, "toolkit": "macos", "text": editor.stringValue, "clicks": clicks, "checked": check.state == .on, "scroll": pane.contentView.bounds.origin.y, "selection": [selection.location, selection.length], "rows": rowCount, "downs": downs, "keyDowns": keyDowns, "keyUps": keyUps, "heldModifiers": heldModifiers, "drags": drags, "ups": ups, "drops": drops]
        if let bytes = try? JSONSerialization.data(withJSONObject: state, options: [.sortedKeys]) {
            try? bytes.write(to: root.appendingPathComponent("state.json"), options: .atomic)
        }
        if FileManager.default.fileExists(atPath: root.appendingPathComponent("quit").path) {
            app.terminate(nil)
        }
    }
}

app.run()
