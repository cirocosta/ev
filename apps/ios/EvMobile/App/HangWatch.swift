import Foundation

/// Finds out why the app stopped responding, on a device as in the
/// simulator. When the main thread has not run for three seconds, its call
/// stack and the last things the app noted are appended to `tmp/hang.txt`
/// in the app's container; `make hang-report` fetches and prints it.
///
/// Both halves are needed. A loop in SwiftUI's layout shows a stack of the
/// framework's own frames, which says where the thread is and not why:
/// the notes say which values kept changing. Views that feed measurements
/// back into layout note what they were evaluated with and what they set.
///
/// On in debug builds, and anywhere with `EV_HANG` set: a hang that a
/// person meets by hand is then on record too.
enum HangWatch {
    static let enabled: Bool = {
        #if DEBUG
            true
        #else
            ProcessInfo.processInfo.environment["EV_HANG"] != nil
        #endif
    }()

    /// How long the main thread may be away before it is a hang.
    static let patience: TimeInterval = 3
    /// The reports kept of one launch: a loop would fill the disk.
    static let most = 4

    private nonisolated(unsafe) static var frames = [UnsafeMutableRawPointer?](repeating: nil, count: 128)
    /// The frames of the stack last taken.
    private nonisolated(unsafe) static var depth: Int32 = 0
    private nonisolated(unsafe) static var beat = Date()
    /// The last notes, newest last.
    private nonisolated(unsafe) static var ring: [String] = []
    private nonisolated(unsafe) static var total = 0
    private nonisolated(unsafe) static var dumps = 0
    private static let lock = NSLock()

    static var file: URL {
        FileManager.default.temporaryDirectory.appending(path: "hang.txt")
    }

    /// Says what the app just did or was evaluated with. Free when the
    /// watch is off: the text is not even built.
    static func note(_ what: @autoclosure () -> String) {
        guard enabled else { return }
        let line = what()
        lock.lock()
        total += 1
        ring.append("#\(total) \(line)")
        if ring.count > 80 {
            ring.removeFirst(40)
        }
        lock.unlock()
    }

    /// Writes the last notes to the report now, for something that is not
    /// a hang but is as hard to catch: a thing that happens once in many
    /// runs, such as a sent message that moves.
    static func dump(_ why: String) {
        guard enabled else { return }
        lock.lock()
        // a few, like the hangs: the thing noted may happen thousands of
        // times a second, and a record without an end filled a phone's
        // disk with one.
        dumps += 1
        guard dumps <= most else {
            lock.unlock()
            return
        }
        let out = "NOTED: \(why) at \(Date())\nLAST NOTES (\(total) in all):\n"
            + ring.suffix(60).joined(separator: "\n") + "\n\n"
        lock.unlock()
        if let handle = try? FileHandle(forWritingTo: file) {
            handle.seekToEndOfFile()
            handle.write(Data(out.utf8))
            try? handle.close()
        }
    }

    /// Call once, on the main thread, as the app starts.
    static func start() {
        guard enabled else { return }
        let main = pthread_self()
        // the stack is taken on the hung thread itself, by a signal: the
        // one way to walk another thread's stack without a debugger.
        signal(SIGUSR1) { _ in
            HangWatch.depth = backtrace(&HangWatch.frames, 128)
        }
        Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { _ in HangWatch.beat = Date() }
        try? "watching since \(Date())\n".write(to: file, atomically: true, encoding: .utf8)
        // the watch's own test: a main thread held on purpose must show up
        // in the report (`EV_HANG_SELFTEST=1 make hang-report` after a run).
        if ProcessInfo.processInfo.environment["EV_HANG_SELFTEST"] != nil {
            DispatchQueue.main.asyncAfter(deadline: .now() + 2) {
                note("selftest: holding the main thread")
                Thread.sleep(forTimeInterval: 5)
            }
        }
        Thread.detachNewThread {
            var reports = 0
            while reports < most {
                Thread.sleep(forTimeInterval: 1)
                let away = Date().timeIntervalSince(beat)
                guard away > patience else { continue }
                depth = 0
                pthread_kill(main, SIGUSR1)
                Thread.sleep(forTimeInterval: 0.3)
                guard depth > 0, let symbols = backtrace_symbols(&frames, depth) else { continue }
                var out = "HANG: main thread away \(String(format: "%.1f", away)) s at \(Date())\n"
                for i in 0 ..< Int(depth) {
                    if let symbol = symbols[i] {
                        out += String(cString: symbol) + "\n"
                    }
                }
                free(symbols)
                lock.lock()
                out += "LAST NOTES (\(total) in all):\n" + ring.suffix(40).joined(separator: "\n") + "\n\n"
                lock.unlock()
                if let handle = try? FileHandle(forWritingTo: file) {
                    handle.seekToEndOfFile()
                    handle.write(Data(out.utf8))
                    try? handle.close()
                }
                reports += 1
                // the same hang, a while later, is worth one more look.
                Thread.sleep(forTimeInterval: 4)
            }
        }
    }
}
