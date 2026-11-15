// Scripted input for scripts/parity-capture.sh, with system frameworks only.
//
//   parity-input click PID X Y [COUNT]   click at X,Y (points, from the
//                                        top-left of PID's window, title bar included,
//                                        as in a capture by window id)
//   parity-input type PID TEXT           type TEXT, "\n" is Return
//   parity-input key PID NAME            tab, return, shiftreturn, escape, left,
//                                        right, up, down
//   parity-input hover PID X Y           move the pointer over X,Y, no click
//   parity-input where                   print the pointer as "X Y" (screen points)
//   parity-input warp X Y                put the pointer at X,Y (screen points)
//   parity-input park                    put the pointer in the bottom-right
//                                        corner of the main display
//
// What works, and why: events posted with `CGEvent.postToPid` skip the
// window server's routing. Measured on macOS 26: in a bare window a mouse move
// and a key arrive when the application is already key, but a mouse button
// down and up never do (the old viewer did not react to a posted click
// either), so a click cannot be scripted that way. Events posted to the HID tap (`cghidEventTap`) are
// routed like hardware input: a click goes to the window under the pointer,
// a key to the key window of the ACTIVE application. The tool therefore
// activates PID, raises its window through Accessibility, and posts to the
// HID tap. It moves the real pointer and types into the active application: run
// nothing else meanwhile. Needs the Accessibility permission.

import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data(("parity-input: " + message + "\n").utf8))
    exit(1)
}

func axValue<T>(_ element: AXUIElement, _ attribute: String) -> T? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, attribute as CFString, &value) == .success
    else { return nil }
    return value as? T
}

func axRect(_ element: AXUIElement) -> CGRect? {
    guard let position: AXValue = axValue(element, kAXPositionAttribute),
        let size: AXValue = axValue(element, kAXSizeAttribute)
    else { return nil }
    var p = CGPoint.zero
    var s = CGSize.zero
    AXValueGetValue(position, .cgPoint, &p)
    AXValueGetValue(size, .cgSize, &s)
    return CGRect(origin: p, size: s)
}

/// Brings PID to the front and its window up; returns the window origin in
/// screen points. Coordinates are from the window's corner, title bar
/// included, so they can be read from a capture by window id (halve the
/// pixels at scale 2); no viewer needs to expose its content rectangle.
func activate(_ pid: pid_t) -> CGPoint {
    guard AXIsProcessTrusted() else { fail("no Accessibility permission") }
    guard let app = NSRunningApplication(processIdentifier: pid) else { fail("no process \(pid)") }
    let ax = AXUIElementCreateApplication(pid)
    for _ in 0..<50 {
        app.activate(options: [.activateAllWindows])
        let windows: [AXUIElement] = axValue(ax, kAXWindowsAttribute) ?? []
        if let window = windows.first {
            AXUIElementPerformAction(window, kAXRaiseAction as CFString)
            AXUIElementSetAttributeValue(ax, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
            if app.isActive, let frame = axRect(window) {
                usleep(200_000)
                return frame.origin
            }
        }
        usleep(100_000)
    }
    fail("cannot bring \(pid) to the front")
}

func mouse(_ type: CGEventType, _ at: CGPoint, count: Int64 = 1) {
    guard let event = CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: at, mouseButton: .left)
    else { fail("cannot make a mouse event") }
    event.setIntegerValueField(.mouseEventClickState, value: count)
    event.post(tap: .cghidEventTap)
}

func click(_ pid: pid_t, _ x: Double, _ y: Double, _ count: Int) {
    let origin = activate(pid)
    let at = CGPoint(x: origin.x + x, y: origin.y + y)
    // a move first: the window under the pointer must be known before the press.
    mouse(.mouseMoved, at)
    usleep(150_000)
    for n in 1...max(count, 1) {
        mouse(.leftMouseDown, at, count: Int64(n))
        usleep(40_000)
        mouse(.leftMouseUp, at, count: Int64(n))
        usleep(60_000)
    }
}

func hover(_ pid: pid_t, _ x: Double, _ y: Double) {
    let origin = activate(pid)
    let at = CGPoint(x: origin.x + x, y: origin.y + y)
    mouse(.mouseMoved, at)
    usleep(100_000)
    // a second, nearby move: some views show hover state on a move inside.
    mouse(.mouseMoved, CGPoint(x: at.x + 1, y: at.y))
    usleep(300_000)
}

func press(_ code: CGKeyCode, text: String? = nil, flags: CGEventFlags = []) {
    for down in [true, false] {
        guard let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down) else {
            fail("cannot make a key event")
        }
        event.flags = flags
        if down, let text {
            let units = Array(text.utf16)
            event.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
        }
        event.post(tap: .cghidEventTap)
        usleep(30_000)
    }
}

let shifted: Set<String> = ["shiftreturn"]
let names: [String: CGKeyCode] = [
    "shiftreturn": 36,
    "return": 36, "tab": 48, "escape": 53, "left": 123, "right": 124, "down": 125, "up": 126,
]

func type(_ pid: pid_t, _ text: String) {
    _ = activate(pid)
    for ch in text {
        if ch == "\n" { press(36) } else { press(0, text: String(ch)) }
    }
}

let args = CommandLine.arguments
func pidArg() -> pid_t {
    guard args.count > 2, let pid = Int32(args[2]) else { fail("usage: parity-input click|type|key PID ...") }
    return pid
}
switch args.count > 1 ? args[1] : "" {
case "click":
    guard args.count >= 5, let x = Double(args[3]), let y = Double(args[4]) else { fail("click PID X Y [COUNT]") }
    click(pidArg(), x, y, args.count > 5 ? Int(args[5]) ?? 1 : 1)
case "hover":
    guard args.count >= 5, let x = Double(args[3]), let y = Double(args[4]) else { fail("hover PID X Y") }
    hover(pidArg(), x, y)
case "where":
    let p = CGEvent(source: nil)?.location ?? .zero
    print(Int(p.x.rounded()), Int(p.y.rounded()))
case "warp":
    guard args.count >= 4, let x = Double(args[2]), let y = Double(args[3]) else { fail("warp X Y") }
    CGWarpMouseCursorPosition(CGPoint(x: x, y: y))
    CGAssociateMouseAndMouseCursorPosition(1)
case "park":
    let bounds = CGDisplayBounds(CGMainDisplayID())
    CGWarpMouseCursorPosition(CGPoint(x: bounds.maxX - 2, y: bounds.maxY - 2))
    CGAssociateMouseAndMouseCursorPosition(1)
case "type":
    guard args.count >= 4 else { fail("type PID TEXT") }
    type(pidArg(), args[3].replacingOccurrences(of: "\\n", with: "\n"))
case "key":
    guard args.count >= 4, let code = names[args[3]] else { fail("key PID NAME") }
    _ = activate(pidArg())
    press(code, flags: shifted.contains(args[3]) ? .maskShift : [])
default:
    fail("usage: parity-input click|type|key PID ...")
}
