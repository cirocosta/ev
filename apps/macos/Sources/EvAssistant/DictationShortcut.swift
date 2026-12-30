import AppKit
import Carbon.HIToolbox
import IOKit.hidsystem
import os

/// A captured down owns its repeats and up, even after the hold ends.
/// Modifier changes always pass through to the foreground application.
struct DictationKeys {
    enum Action { case begin, finish, cancel, cancelAndPass, swallow }

    private var space = false
    private var escape = false
    private var holding = false
    private static let left = CGEventFlags(rawValue: UInt64(NX_DEVICELALTKEYMASK))
    private static let right = CGEventFlags(rawValue: UInt64(NX_DEVICERALTKEYMASK))

    mutating func interrupt() {
        // The tap can resume before the user releases Space or Escape.
        holding = false
    }

    /// The session state omits Space because the tap consumes it.
    static func held() -> Bool {
        CGEventSource.keyState(.hidSystemState, key: CGKeyCode(kVK_Option)) &&
            CGEventSource.keyState(.hidSystemState, key: CGKeyCode(kVK_Space))
    }

    mutating func handle(
        _ type: CGEventType, key: Int, flags: CGEventFlags = [], repeated: Bool = false,
        busy: Bool = false, pending: Bool = false,
    ) -> Action? {
        switch (type, key) {
        case (.keyDown, kVK_Space):
            if repeated {
                return space ? .swallow : nil
            }
            // Secure Event Input may have hidden the matching key up.
            let missedRelease = holding && pending
            space = false
            holding = false
            guard !busy || pending, flags.contains([.maskAlternate, Self.left]),
                  flags.isDisjoint(with: [Self.right, .maskCommand, .maskControl, .maskShift, .maskSecondaryFn])
            else { return missedRelease ? .cancelAndPass : nil }
            space = true
            if pending {
                return missedRelease ? .cancel : .swallow
            }
            holding = true
            return .begin
        case (.keyUp, kVK_Space) where space:
            space = false
            defer { holding = false }
            return holding ? .finish : .swallow
        case (.flagsChanged, _) where holding && !flags.contains(Self.left):
            holding = false
            return .finish
        case (.keyDown, kVK_Escape):
            if repeated {
                return escape ? .swallow : nil
            }
            escape = false
            guard pending else { return nil }
            escape = true
            holding = false
            return .cancel
        case (.keyUp, kVK_Escape) where escape:
            escape = false
            return .swallow
        default:
            return nil
        }
    }
}

/// The system waits for the tap before delivering keyboard events to any
/// app. Keep it on a dedicated run loop, independent of SwiftUI and audio.
final class DictationShortcut: Sendable {
    private struct State {
        var port: CFMachPort?
        var loop: CFRunLoop?
        var keys = DictationKeys()
        var busy = false
        var pending = false
    }

    // The tap thread owns the run loop. The main actor can invalidate the
    // port and stop the loop under the same lock, even before it starts.
    private let state = OSAllocatedUnfairLock(uncheckedState: State())
    private let perform: @MainActor @Sendable (DictationKeys.Action, pid_t?) -> Void

    init(perform: @escaping @MainActor @Sendable (DictationKeys.Action, pid_t?) -> Void) {
        self.perform = perform
    }

    func setBusy(_ busy: Bool) {
        state.withLock { $0.busy = busy }
    }

    func completed() {
        state.withLock { $0.pending = false }
    }

    @MainActor func install() -> Bool {
        let mask = [CGEventType.keyDown, .keyUp, .flagsChanged].reduce(CGEventMask(0)) { $0 | (1 << $1.rawValue) }
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap, place: .headInsertEventTap, options: .defaultTap, eventsOfInterest: mask,
            callback: { @Sendable _, type, event, pointer in
                guard let pointer else { return .passUnretained(event) }
                let shortcut = Unmanaged<DictationShortcut>.fromOpaque(pointer).takeUnretainedValue()
                return shortcut.pass(type, event) ? .passUnretained(event) : nil
            },
            userInfo: Unmanaged.passUnretained(self).toOpaque(),
        ) else { return false }
        state.withLockUnchecked { $0.port = tap }
        let thread = Thread { [self] in run() }
        thread.name = "ev.dictation.shortcut"
        thread.qualityOfService = .userInteractive
        thread.start()
        return true
    }

    private func run() {
        let ready = state.withLock { state in
            guard let port = state.port else { return false }
            state.loop = CFRunLoopGetCurrent()
            CFRunLoopAddSource(state.loop, CFMachPortCreateRunLoopSource(nil, port, 0), .defaultMode)
            return true
        }
        if ready {
            withExtendedLifetime(self) { CFRunLoopRun() }
        }
    }

    func remove() {
        state.withLock {
            if let port = $0.port {
                CFMachPortInvalidate(port)
            }
            if let loop = $0.loop {
                CFRunLoopStop(loop)
            }
            $0 = State()
        }
    }

    private func pass(_ type: CGEventType, _ event: CGEvent) -> Bool {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            state.withLock {
                $0.keys.interrupt()
                if let port = $0.port {
                    CGEvent.tapEnable(tap: port, enable: true)
                }
            }
            deliver(.cancel)
            return true
        }
        let code = Int(event.getIntegerValueField(.keyboardEventKeycode))
        guard type == .flagsChanged || code == kVK_Space || code == kVK_Escape else { return true }
        let flags = event.flags
        let repeated = event.getIntegerValueField(.keyboardEventAutorepeat) != 0
        let action = state.withLock { state in
            let action = state.keys.handle(
                type, key: code, flags: flags, repeated: repeated,
                busy: state.busy, pending: state.pending,
            )
            if action == .begin {
                state.pending = true
            }
            return action
        }
        guard let action else { return true }
        if action != .swallow {
            deliver(action)
        }
        return type == .flagsChanged || action == .cancelAndPass
    }

    private func deliver(_ action: DictationKeys.Action) {
        let pid = action == .begin ? NSWorkspace.shared.frontmostApplication?.processIdentifier : nil
        DispatchQueue.main.async { [self] in
            guard state.withLock({ $0.port != nil }) else { return }
            perform(action, pid)
        }
    }
}
