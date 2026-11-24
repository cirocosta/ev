import Foundation
import Synchronization

/// The text the current model call streamed so far: the live frame starts
/// it, text frames extend it, and the assistant message or the end of the
/// turn clears it. Offsets count UTF-8 bytes. Mirrors `Streamed` in
/// crates/ev-protocol/src/event.rs.
public struct Streamed: Sendable {
    private var bytes: [UInt8] = []
    /// A frame was missed; the text stays as it is until it clears.
    public private(set) var gap = false
    /// Names the text, and changes when it is replaced rather than added
    /// to: while it stays, each text starts with the one before. No two
    /// texts of the process share one, so a transcript made anew does not
    /// take the old one's.
    public private(set) var generation = Self.next()

    public init() {}

    public var text: String {
        // lossy on purpose: a half-written character shows as a
        // replacement mark for a moment instead of hiding the whole text.
        // swiftlint:disable:next optional_data_string_conversion
        String(decoding: bytes, as: UTF8.self)
    }

    public var isEmpty: Bool {
        bytes.isEmpty
    }

    /// Folds `e` in and reports whether the text changed.
    @discardableResult
    public mutating func apply(_ e: Event) -> Bool {
        switch e.payload {
        case let .text(t):
            return extend(t)
        case let .live(l):
            let new = Array(l.text.utf8)
            let changed = new != bytes
            if changed {
                generation = Self.next()
            }
            bytes = new
            gap = false
            return changed
        case .turnStart, .turnEnd:
            return clear()
        case let .message(m) where m.role == "assistant" && m.delegation.isEmpty:
            return clear()
        default:
            return false
        }
    }

    private static let generations = Atomic(0)

    private static func next() -> Int {
        generations.wrappingAdd(1, ordering: .relaxed).newValue
    }

    @discardableResult
    public mutating func clear() -> Bool {
        let changed = !bytes.isEmpty
        if changed {
            generation = Self.next()
        }
        bytes = []
        gap = false
        return changed
    }

    /// Appends the part of `t` the text lacks; an overlap, as after an
    /// attach whose live text was ahead of the frames, is skipped.
    mutating func extend(_ t: TextDelta) -> Bool {
        let delta = Array(t.delta.utf8)
        let have = bytes.count
        let (end, overflow) = t.offset.addingReportingOverflow(delta.count)
        if overflow || t.offset < 0 {
            gap = true
            return false
        }
        if gap || end <= have {
            return false
        }
        if t.offset > have {
            gap = true
            return false
        }
        let rest = delta[(have - t.offset)...]
        // the overlap must end on a character boundary, or the frames disagree.
        if let first = rest.first, first & 0xC0 == 0x80 {
            gap = true
            return false
        }
        bytes.append(contentsOf: rest)
        return true
    }
}
