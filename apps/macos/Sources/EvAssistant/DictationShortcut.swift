import AppKit
import Carbon.HIToolbox
import IOKit.hidsystem

/// A captured down owns its repeats and up, even after the hold ends.
/// Modifier changes always pass through to the foreground application.
struct DictationKeys {
    enum Action { case begin, finish, cancel, swallow }

    private var space = false
    private var escape = false
    private var holding = false
    private static let left = CGEventFlags(rawValue: UInt64(NX_DEVICELALTKEYMASK))
    private static let right = CGEventFlags(rawValue: UInt64(NX_DEVICERALTKEYMASK))

    mutating func handle(
        _ type: CGEventType, key: Int, flags: CGEventFlags = [], repeated: Bool = false,
        busy: Bool = false, pending: Bool = false,
    ) -> Action? {
        switch (type, key) {
        case (.keyDown, kVK_Space):
            if space {
                return .swallow
            }
            guard !busy, !repeated, flags.contains([.maskAlternate, Self.left]),
                  flags.isDisjoint(with: [Self.right, .maskCommand, .maskControl, .maskShift, .maskSecondaryFn])
            else { return nil }
            holding = true
            space = true
            return .begin
        case (.keyUp, kVK_Space) where space:
            space = false
            defer { holding = false }
            return holding ? .finish : .swallow
        case (.flagsChanged, _) where holding && !flags.contains(Self.left):
            holding = false
            return .finish
        case (.keyDown, kVK_Escape):
            if escape {
                return .swallow
            }
            guard pending, !repeated else { return nil }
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

/// Installed only while the user has opted in and granted both permissions.
/// The tap runs on the main run loop. No event text is inspected or retained.
@MainActor
final class DictationShortcut {
    private var keys = DictationKeys()
    private var port: CFMachPort?
    private let state: () -> (busy: Bool, pending: Bool)
    private let perform: (DictationKeys.Action) -> Void

    init(state: @escaping () -> (Bool, Bool), perform: @escaping (DictationKeys.Action) -> Void) {
        self.state = state
        self.perform = perform
    }

    func install() -> Bool {
        if let port, CGEvent.tapIsEnabled(tap: port) {
            return true
        }
        remove()
        let mask = [CGEventType.keyDown, .keyUp, .flagsChanged].reduce(CGEventMask(0)) { $0 | (1 << $1.rawValue) }
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap, place: .headInsertEventTap, options: .defaultTap, eventsOfInterest: mask,
            callback: { _, type, event, pointer in
                guard let pointer else { return .passUnretained(event) }
                let shortcut = Unmanaged<DictationShortcut>.fromOpaque(pointer).takeUnretainedValue()
                let pass = MainActor.assumeIsolated { shortcut.pass(type, event) }
                return pass ? .passUnretained(event) : nil
            },
            userInfo: Unmanaged.passUnretained(self).toOpaque(),
        ) else { return false }
        port = tap
        CFRunLoopAddSource(CFRunLoopGetMain(), CFMachPortCreateRunLoopSource(nil, tap, 0), .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)
        return CGEvent.tapIsEnabled(tap: tap)
    }

    func remove() {
        if let port {
            CFMachPortInvalidate(port)
        }
        port = nil
        keys = DictationKeys()
    }

    isolated deinit { remove() }

    private func pass(_ type: CGEventType, _ event: CGEvent) -> Bool {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            keys = DictationKeys()
            perform(.cancel)
            if let port {
                CGEvent.tapEnable(tap: port, enable: true)
            }
            return true
        }
        let code = Int(event.getIntegerValueField(.keyboardEventKeycode))
        guard type == .flagsChanged || code == kVK_Space || code == kVK_Escape else { return true }
        let (busy, pending) = state()
        guard let action = keys.handle(
            type, key: code, flags: event.flags, repeated: event.getIntegerValueField(.keyboardEventAutorepeat) != 0,
            busy: busy, pending: pending,
        ) else { return true }
        if action != .swallow {
            perform(action)
        }
        return type == .flagsChanged
    }
}
