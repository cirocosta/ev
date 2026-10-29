// controlled wheel input for ev-view scroll-preview; abort if its app loses focus.
import AppKit
import CoreGraphics
import Foundation

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

guard CommandLine.arguments.count == 7,
      let pid = pid_t(CommandLine.arguments[1]),
      let count = Int(CommandLine.arguments[2]), count > 0, count <= 1200,
      let delta = Int32(CommandLine.arguments[3]),
      let x = Double(CommandLine.arguments[4]),
      let y = Double(CommandLine.arguments[5]),
      let hz = Double(CommandLine.arguments[6]), hz > 0, hz <= 240 else {
    fail("usage: view-scroll-input PID COUNT PIXELS SCREEN_X SCREEN_Y HZ (at most 1200 events)")
}
guard let source = CGEventSource(stateID: .privateState) else { fail("create input source") }
source.localEventsSuppressionInterval = 0
let started = ProcessInfo.processInfo.systemUptime
var firstPostedUnixMs: Double?
var lastPostedUnixMs: Double?
var firstPostedUptime: Double?
var lastPostedUptime: Double?
for index in 0..<count {
    let remaining = started + Double(index) / hz - ProcessInfo.processInfo.systemUptime
    if remaining > 0 { Thread.sleep(forTimeInterval: remaining) }
    guard NSWorkspace.shared.frontmostApplication?.processIdentifier == pid else {
        fail("target lost focus; refusing global input")
    }
    let modifiers: CGEventFlags = [.maskCommand, .maskControl, .maskAlternate, .maskShift]
    guard CGEventSource.flagsState(.hidSystemState).intersection(modifiers).isEmpty else {
        fail("modifier held; refusing input")
    }
    guard let event = CGEvent(scrollWheelEvent2Source: source, units: .pixel,
                              wheelCount: 2, wheel1: delta, wheel2: 0, wheel3: 0) else {
        fail("create wheel event")
    }
    event.flags = []
    event.location = CGPoint(x: x, y: y)
    let postedUnixMs = Date().timeIntervalSince1970 * 1000
    let postedUptime = ProcessInfo.processInfo.systemUptime
    event.post(tap: .cghidEventTap)
    if firstPostedUnixMs == nil {
        firstPostedUnixMs = postedUnixMs
        firstPostedUptime = postedUptime
    }
    lastPostedUnixMs = postedUnixMs
    lastPostedUptime = postedUptime
}
let metadata: [String: Any] = [
    "pid": Int(pid), "posted": count, "pixels": Int(delta), "hz": hz, "x": x, "y": y,
    "first_posted_unix_ms": firstPostedUnixMs!, "last_posted_unix_ms": lastPostedUnixMs!,
    "first_posted_uptime_s": firstPostedUptime!, "last_posted_uptime_s": lastPostedUptime!,
]
let output = try JSONSerialization.data(withJSONObject: metadata, options: [.sortedKeys])
FileHandle.standardOutput.write(output)
FileHandle.standardOutput.write(Data("\n".utf8))
