import EvKit
import Foundation
import os

/// The app's notes about itself, to read beside a trace when it stopped
/// responding or did something that happens once in many runs: which
/// values a view was evaluated with, what a measurement set.
///
/// It does not find a hang, or take a stack. Instruments does both, from
/// outside the app (see the README): a stack taken in here meant a signal
/// handler walking the main thread's frames, which is not safe to do in a
/// handler and can stall the very thread being looked at, and a heartbeat
/// on a timer goes quiet whenever the run loop leaves the timer's mode,
/// hung or not. What only the app knows is why its values changed, so
/// that is all it records: each note is also a signpost, which Instruments
/// lays on its timeline next to the hang it found.
///
/// Off unless a run asks with `EV_HANG`: then the notes cost a string and
/// a short lock each, which is not nothing in a view's body.
enum HangWatch {
    static let enabled = ProcessInfo.processInfo.environment["EV_HANG"] != nil

    /// The reports kept of one launch: the thing noted may happen
    /// thousands of times a second, and a record without an end filled a
    /// phone's disk with one.
    static let most = 4

    private struct State {
        var crumbs = Breadcrumbs()
        var dumps = 0
    }

    /// Held only to append a line or to copy the last ones: never while a
    /// report is put together or written, so a view that notes does not
    /// wait on the disk.
    private static let state = OSAllocatedUnfairLock(initialState: State())
    /// Where reports are put together and written, off the main thread.
    private static let writer = DispatchQueue(label: "ev.notes", qos: .utility)
    private static let signposts = OSSignposter(subsystem: "dev.cirocosta.ev.mobile", category: .pointsOfInterest)

    static var file: URL {
        FileManager.default.temporaryDirectory.appending(path: "hang.txt")
    }

    /// Says what the app just did or was evaluated with. Free when the
    /// notes are off: the text is not even built.
    static func note(_ what: @autoclosure () -> String) {
        guard enabled else { return }
        let line = what()
        signposts.emitEvent("note", "\(line, privacy: .public)")
        state.withLock { $0.crumbs.note(line) }
    }

    /// Writes the last notes to the report, for a thing that is hard to
    /// catch, such as a sent message that moves.
    static func dump(_ why: String) {
        guard enabled else { return }
        let taken = state.withLock { state -> (lines: [String], total: Int)? in
            state.dumps += 1
            guard state.dumps <= most else { return nil }
            return (state.crumbs.last(60), state.crumbs.total)
        }
        guard let taken else { return }
        let at = Date()
        writer.async {
            let out = Breadcrumbs.report("NOTED: \(why) at \(at)", lines: taken.lines, total: taken.total)
            if let handle = try? FileHandle(forWritingTo: file) {
                handle.seekToEndOfFile()
                handle.write(Data(out.utf8))
                try? handle.close()
            }
        }
    }

    /// Call once as the app starts: begins the report's file, when asked.
    static func start() {
        guard enabled else { return }
        let at = Date()
        // on the writer's queue, ahead of any report, and not in the way
        // of the first frame.
        writer.async {
            try? "noting since \(at)\n".write(to: file, atomically: true, encoding: .utf8)
        }
    }
}
