import Foundation

/// A file's unified-diff patch as rows to draw: hunk headers, then each
/// line with what it is and the numbers it has on each side. Parsed once,
/// off the main actor, so a large diff costs a scroll nothing.
public enum Diff {
    public enum Kind: Sendable, Equatable {
        /// `@@ -a,b +c,d @@ context`: where a hunk starts, and its words.
        case hunk
        case context
        case added
        case removed
        /// "\ No newline at end of file", and lines it cannot place.
        case note
    }

    public struct Row: Sendable, Equatable, Identifiable {
        /// Its place in the patch.
        public var id: Int
        public var kind: Kind
        /// The line, without its leading `+`, `-` or space.
        public var text: String
        /// Its number on the old side; nil for an added line.
        public var old: Int?
        /// Its number on the new side; nil for a removed line.
        public var new: Int?
    }

    /// The rows of `patch`, in order.
    public static func rows(_ patch: String) -> [Row] {
        var rows: [Row] = []
        rows.reserveCapacity(patch.utf8.count / 32)
        var old = 0
        var new = 0
        for raw in patch.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = raw.hasSuffix("\r") ? raw.dropLast() : raw
            let id = rows.count
            if line.hasPrefix("@@") {
                if let (o, n) = start(of: line) {
                    old = o
                    new = n
                }
                rows.append(Row(id: id, kind: .hunk, text: String(line), old: nil, new: nil))
                continue
            }
            switch line.first {
            case "+":
                rows.append(Row(id: id, kind: .added, text: String(line.dropFirst()), old: nil, new: new))
                new += 1
            case "-":
                rows.append(Row(id: id, kind: .removed, text: String(line.dropFirst()), old: old, new: nil))
                old += 1
            case " ":
                rows.append(Row(id: id, kind: .context, text: String(line.dropFirst()), old: old, new: new))
                old += 1
                new += 1
            case nil:
                // the patch's final newline leaves an empty last piece.
                if id > 0, raw.endIndex == patch.endIndex {
                    continue
                }
                rows.append(Row(id: id, kind: .context, text: "", old: old, new: new))
                old += 1
                new += 1
            default:
                rows.append(Row(id: id, kind: .note, text: String(line), old: nil, new: nil))
            }
        }
        return rows
    }

    /// The first line numbers of a hunk header: `@@ -12,7 +12,9 @@`.
    static func start(of header: Substring) -> (Int, Int)? {
        let parts = header.split(separator: " ")
        guard parts.count >= 3, parts[1].hasPrefix("-"), parts[2].hasPrefix("+") else { return nil }
        func first(_ part: Substring) -> Int? {
            Int(part.dropFirst().split(separator: ",").first ?? "")
        }
        guard let old = first(parts[1]), let new = first(parts[2]) else { return nil }
        return (old, new)
    }
}
