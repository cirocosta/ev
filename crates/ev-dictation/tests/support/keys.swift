// Posts ev's dictation hotkey as hardware would, and reads the focused field,
// for tests/support/e2e.sh.
//
//   keys press          left Option down, then Space down
//   keys release        Space up, then Option up
//   keys escape         Escape down and up, Option still held
//   keys focused-text   print the AXValue of the focused element
//
// The pauses matter: events posted right before the process exits are lost.
import ApplicationServices
import CoreGraphics
import Foundation

let source = CGEventSource(stateID: .hidSystemState)
let leftOption = CGEventFlags(rawValue: CGEventFlags.maskAlternate.rawValue | 0x20)
let pause: useconds_t = 30000

func post(_ keycode: CGKeyCode, down: Bool, flags: CGEventFlags, modifier: Bool = false) {
    let event = CGEvent(keyboardEventSource: source, virtualKey: keycode, keyDown: down)!
    if modifier {
        event.type = .flagsChanged
    }
    event.flags = flags
    event.post(tap: .cghidEventTap)
    usleep(pause)
}

let option: CGKeyCode = 58, space: CGKeyCode = 49, escape: CGKeyCode = 53
switch CommandLine.arguments.dropFirst().first {
case "press":
    post(option, down: true, flags: leftOption, modifier: true)
    post(space, down: true, flags: leftOption)
case "release":
    post(space, down: false, flags: leftOption)
    post(option, down: false, flags: [], modifier: true)
case "escape":
    post(escape, down: true, flags: leftOption)
    post(escape, down: false, flags: leftOption)
case "focused-text":
    // A field with no AXValue prints nothing; the caller decides what that means.
    let system = AXUIElementCreateSystemWide()
    var focused: CFTypeRef?
    guard AXUIElementCopyAttributeValue(system, kAXFocusedUIElementAttribute as CFString, &focused)
        == .success, let focused
    else { exit(0) }
    var value: CFTypeRef?
    let element = focused as! AXUIElement
    guard AXUIElementCopyAttributeValue(element, kAXValueAttribute as CFString, &value) == .success,
          let text = value as? String
    else { exit(0) }
    print(text)
default:
    FileHandle.standardError.write(
        "usage: keys press|release|escape|focused-text\n".data(using: .utf8)!,
    )
    exit(2)
}
