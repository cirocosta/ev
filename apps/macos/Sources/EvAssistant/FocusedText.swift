import AppKit
import AVFoundation
import Carbon.HIToolbox

protocol DictationDestination: Actor {
    func locate() throws -> CGRect?
    func validate() throws
    func insert(_ words: String) async throws
}

/// Keep cross-process Accessibility requests off the event tap and main
/// actor. Never fetch the value of the field or write the pasteboard.
actor FocusedText: DictationDestination {
    // Accessibility enters our own AppKit objects synchronously on the
    // caller's thread, even for reads. Only foreign editors may block on IPC.
    // Both executors outlive every hold, including a canceled insertion.
    private static let externalEditors = DispatchSerialQueue(label: "ev.dictation.accessibility", qos: .userInitiated)
    nonisolated let unownedExecutor: UnownedSerialExecutor

    enum Failure: LocalizedError {
        case permissions, unavailable, secure, changed, unconfirmed

        var errorDescription: String? {
            switch self {
            case .permissions: "Check permissions in Voice → Dictate Anywhere."
            case .unavailable: "Click in an editable text field first."
            case .secure: "Dictation is off in secure fields."
            case .changed: "The cursor moved. Nothing inserted."
            case .unconfirmed: "Check the text. Insertion couldn’t be confirmed."
            }
        }
    }

    private struct Selection: Equatable {
        let range: NSRange
        let count: Int?
    }

    private let app: AXUIElement
    private var original: (field: AXUIElement, selection: Selection)?

    init(pid: pid_t) {
        unownedExecutor = pid == getpid()
            ? MainActor.sharedUnownedExecutor
            : Self.externalEditors.asUnownedSerialExecutor()
        app = AXUIElementCreateApplication(pid)
        AXUIElementSetMessagingTimeout(app, 0.15)
    }

    func locate() throws -> CGRect? {
        try Task.checkCancellation()
        let field = try focused()
        AXUIElementSetMessagingTimeout(field, 0.15)
        let selection = try read(field)
        original = (field, selection)

        // AppKit can return the preceding line for a zero-width range at
        // the start of a paragraph. Prefer the first glyph when available.
        let location = selection.range.location
        let hasGlyph = selection.range.length > 0 || location < (selection.count ?? 0)
        var start = CFRange(location: location, length: hasGlyph ? 1 : 0)
        var bounds: CFTypeRef?
        var rect = CGRect.zero
        guard let point = AXValueCreate(.cfRange, &start),
              AXUIElementCopyParameterizedAttributeValue(
                  field, kAXBoundsForRangeParameterizedAttribute as CFString, point, &bounds,
              ) == .success, let value: AXValue = checked(bounds, AXValueGetTypeID()),
              AXValueGetValue(value, .cgRect, &rect) else { return nil }
        return rect
    }

    func validate() throws {
        try Task.checkCancellation()
        guard let original, try CFEqual(focused(), original.field),
              try read(original.field) == original.selection else { throw Failure.changed }
    }

    func insert(_ words: String) throws {
        try validate()
        guard let original else { throw Failure.changed }
        self.original = nil
        try Task.checkCancellation()
        // A timeout may mean the app accepted the edit. Never retry it.
        guard AXUIElementSetAttributeValue(
            original.field, kAXSelectedTextAttribute as CFString, words as CFString,
        ) == .success else { throw Failure.unconfirmed }
    }

    private func focused() throws -> AXUIElement {
        guard AXIsProcessTrusted(), AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
        else { throw Failure.permissions }
        guard !IsSecureEventInputEnabled() else { throw Failure.secure }
        guard try attribute(kAXFrontmostAttribute, of: app) as? Bool == true,
              let focus: AXUIElement = try checked(
                  attribute(kAXFocusedUIElementAttribute, of: app),
                  AXUIElementGetTypeID(),
              )
        else { throw Failure.changed }
        return focus
    }

    private func read(_ field: AXUIElement) throws -> Selection {
        guard try attribute(kAXSubroleAttribute, of: field) as? String != kAXSecureTextFieldSubrole else {
            throw Failure.secure
        }
        var writable = DarwinBoolean(false)
        var range = CFRange()
        guard let role = try attribute(kAXRoleAttribute, of: field) as? String,
              [kAXTextFieldRole, kAXTextAreaRole, kAXComboBoxRole].contains(role),
              AXUIElementIsAttributeSettable(field, kAXSelectedTextAttribute as CFString, &writable) == .success,
              writable.boolValue,
              let value: AXValue = try checked(attribute(kAXSelectedTextRangeAttribute, of: field), AXValueGetTypeID()),
              AXValueGetValue(value, .cfRange, &range),
              range.location >= 0, range.location != NSNotFound, range.length >= 0,
              range.length <= Int.max - range.location else { throw Failure.unavailable }
        let count = try attribute(kAXNumberOfCharactersAttribute, of: field) as? Int
        if let count, range.location + range.length > count {
            throw Failure.unavailable
        }
        return Selection(range: NSRange(location: range.location, length: range.length), count: count)
    }

    /// Conditional casts alone do not check Core Foundation type IDs.
    private func checked<T>(_ value: CFTypeRef?, _ type: CFTypeID) -> T? {
        guard let value, CFGetTypeID(value) == type else { return nil }
        return value as? T
    }

    private func attribute(_ key: String, of element: AXUIElement) throws -> CFTypeRef? {
        var value: CFTypeRef?
        switch AXUIElementCopyAttributeValue(element, key as CFString, &value) {
        case .success: return value
        case .attributeUnsupported, .noValue: return nil
        default: throw Failure.unavailable
        }
    }
}
