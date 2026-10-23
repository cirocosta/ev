import AppKit

// this process owns every surface used by the live test.
final class Fixture: NSObject, NSApplicationDelegate, NSTextViewDelegate {
    let output = CommandLine.arguments[1]
    let title = CommandLine.arguments[2]
    var window: NSWindow!
    var editor: NSTextView!
    var events: [String: Int] = [:]
    var monitor: Any?
    var underlying: NSWindow?
    var passThroughReady = false

    func readControl() {
        guard !passThroughReady,
              let command = try? String(contentsOfFile: output + ".control", encoding: .utf8),
              command == "pass_through" else { return }
        let receiver = NSWindow(contentRect: .zero,
                                styleMask: [.titled], backing: .buffered, defer: false)
        receiver.title = title + "-underlying"
        receiver.isReleasedWhenClosed = false
        receiver.animationBehavior = .none
        receiver.setFrame(window.frame, display: false)
        underlying = receiver
        receiver.order(.below, relativeTo: window.windowNumber)
        window.ignoresMouseEvents = true
        window.makeKeyAndOrderFront(nil)
        passThroughReady = true
    }

    func report() {
        guard window != nil, editor != nil else { return }
        let data: [String: Any] = [
            "ready": true, "pid": ProcessInfo.processInfo.processIdentifier,
            "text": editor.string, "events": events,
            "focused": window.isKeyWindow,
            "pass_through_ready": passThroughReady,
            "ignores_mouse_events": window.ignoresMouseEvents,
            "underlying_click": events["underlying_click", default: 0],
            "editor_y": window.frame.height - window.contentLayoutRect.height + 40
        ]
        if let bytes = try? JSONSerialization.data(withJSONObject: data, options: [.sortedKeys]) {
            try? bytes.write(to: URL(fileURLWithPath: output), options: .atomic)
        }
    }

    func record(_ name: String) {
        events[name, default: 0] += 1
        report()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let menu = NSMenu()
        let editItem = NSMenuItem()
        let edit = NSMenu(title: "Edit")
        edit.addItem(withTitle: "Select All", action: NSSelectorFromString("selectAll:"), keyEquivalent: "a")
        editItem.submenu = edit
        menu.addItem(editItem)
        NSApplication.shared.mainMenu = menu
        window = NSWindow(contentRect: NSRect(x: 160, y: 160, width: 640, height: 440),
                          styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        window.title = title
        window.isReleasedWhenClosed = false
        window.animationBehavior = .none
        window.acceptsMouseMovedEvents = true
        let root = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 440))
        root.wantsLayer = true
        root.layer?.backgroundColor = NSColor(calibratedRed: 0.1, green: 0.7, blue: 0.3, alpha: 1).cgColor
        window.contentView = root
        editor = NSTextView(frame: NSRect(x: 20, y: 180, width: 600, height: 240))
        editor.isRichText = false
        editor.isAutomaticQuoteSubstitutionEnabled = false
        editor.isAutomaticDashSubstitutionEnabled = false
        editor.isAutomaticSpellingCorrectionEnabled = false
        editor.delegate = self
        root.addSubview(editor)
        let button = NSButton(frame: NSRect(x: 20, y: 100, width: 160, height: 36))
        button.title = "Record click"
        button.target = self
        button.action = #selector(clicked)
        root.addSubview(button)
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .mouseMoved, .scrollWheel, .leftMouseDragged, .keyDown]) { [weak self] event in
            guard let self = self else { return event }
            if let underlying = self.underlying, event.window === underlying {
                if event.type == .leftMouseDown { self.record("underlying_click") }
                return event
            }
            guard event.window === self.window else { return event }
            switch event.type {
            case .leftMouseDown: self.record(event.clickCount == 2 ? "doubleclick" : "click")
            case .rightMouseDown: self.record("rightclick"); return nil
            case .mouseMoved: self.record("hover")
            case .scrollWheel: self.record("scroll")
            case .leftMouseDragged: self.record("drag")
            case .keyDown:
                if event.keyCode == 0 && event.modifierFlags.contains(.command) { self.record("cmd_a") }
            default: break
            }
            return event
        }
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(editor)
        report()
        Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in
            self?.readControl()
            self?.report()
        }
    }

    @objc func clicked() { record("button") }
    func textDidChange(_ notification: Notification) { report() }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let fixture = Fixture()
app.delegate = fixture
app.run()
