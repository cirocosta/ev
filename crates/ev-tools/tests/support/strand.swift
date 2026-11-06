import ApplicationServices
import Foundation

/// the strand poster: posts one synthetic left mouse move and down against the
/// owned fixture and exits without the matching up, reproducing the "helper
/// dies after the down" strand deterministically. The probe behind
/// release_input reads global HID state, so it must observe this strand even
/// though this process is gone by then.
let arguments = CommandLine.arguments
guard arguments.count == 3, let x = Double(arguments[1]), let y = Double(arguments[2]) else {
    fputs("usage: strand-poster x y\n", stderr)
    exit(2)
}

guard AXIsProcessTrusted(), CGPreflightPostEventAccess() else {
    fputs("accessibility or event-posting permission unavailable\n", stderr)
    exit(3)
}

guard let source = CGEventSource(stateID: .privateState) else {
    fputs("create private input event source\n", stderr)
    exit(4)
}

source.localEventsSuppressionInterval = 0
let point = CGPoint(x: x, y: y)
// the move parks the pointer on the fixture so the later synthesized release
// is delivered to the owned app and counted.
guard let move = CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: point, mouseButton: .left) else {
    fputs("create input event\n", stderr)
    exit(4)
}

move.post(tap: .cghidEventTap)
// immediate exit can lose queued events (pattern of the helper's dispatchEvent).
Thread.sleep(forTimeInterval: 0.25)
guard let down = CGEvent(mouseEventSource: source, mouseType: .leftMouseDown, mouseCursorPosition: point, mouseButton: .left) else {
    fputs("create input event\n", stderr)
    exit(4)
}

down.post(tap: .cghidEventTap)
Thread.sleep(forTimeInterval: 0.25)
