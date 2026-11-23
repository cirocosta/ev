import Foundation

/// How a call went, as far as its one line says: the exit code of a shell
/// command, and whether it still ran when the tool returned.
///
/// Read from the result without decoding it. A shell result is JSON that
/// carries its output, which can be 64 KiB, and a run of calls opened at
/// once is a line for each: decoding every result to draw those lines
/// decoded megabytes of output nobody had asked to see. This reads the
/// two fields and passes the rest by. `ToolOutcome` decodes the whole,
/// for the row that shows the output.
public struct ToolStatus: Sendable, Equatable {
    /// The exit code of a finished shell command, when the result says.
    public var exitCode: Int?
    /// A shell command that still ran when the tool returned, so the
    /// turn went on without its exit code.
    public var isBackground = false

    public init(_ result: String?) {
        guard let result else { return }
        self = Self.skim(result).status
    }

    /// The status of `result`, and how many of its bytes were looked at.
    static func skim(_ result: String) -> (status: ToolStatus, examined: Int) {
        var text = result
        return text.withUTF8 { bytes in
            var skim = Skim(bytes: bytes)
            skim.run()
            return (ToolStatus(exitCode: skim.exitCode, isBackground: skim.running == true), skim.examined)
        }
    }

    private init(exitCode: Int?, isBackground: Bool) {
        self.exitCode = exitCode
        self.isBackground = isBackground
    }
}

/// Walks the fields of a JSON object, stepping over their values. It
/// trusts the text to be JSON, as a tool's result is; text that is not
/// stops it where it stops making sense, with what was read until then.
private struct Skim {
    let bytes: UnsafeBufferPointer<UInt8>
    var at = 0
    var examined = 0
    var exitCode: Int?
    /// The `running` field, nil until it is read.
    var running: Bool?
    var hasExitCode = false

    mutating func run() {
        guard byte == UInt8(ascii: "{") else { return }
        readEnd()
        at = 1
        defer { examined += at }
        while !hasExitCode || running == nil {
            space()
            guard let key = string() else { return }
            space()
            guard byte == UInt8(ascii: ":") else { return }
            at += 1
            space()
            let start = at
            guard value() else { return }
            if key.elementsEqual("exit_code".utf8) {
                hasExitCode = true
                exitCode = String(bytes: bytes[start ..< at], encoding: .utf8).flatMap(Double.init)
                    .flatMap { Int(exactly: $0.rounded(.towardZero)) }
            } else if key.elementsEqual("running".utf8) {
                running = bytes[start ..< at].elementsEqual("true".utf8)
            }
            space()
            guard byte == UInt8(ascii: ",") else { return }
            at += 1
        }
    }

    /// The journal keeps a result's keys sorted, which puts `running`
    /// last, after the output. It is read from the end, so that the walk
    /// from the start can stop at the exit code, before the output.
    /// Sound for JSON: text that ends this way outside a string ends the
    /// object with that field, and inside a string it would not end it.
    private mutating func readEnd() {
        for (end, value) in [(#""running":true}"#, true), (#""running":false}"#, false)] {
            let field = bytes.count - end.utf8.count
            // a field of the object follows its brace or a comma.
            guard field >= 1, bytes[field...].elementsEqual(end.utf8),
                  bytes[field - 1] == UInt8(ascii: ",") || field == 1
            else { continue }
            running = value
            examined += end.utf8.count + 1
        }
    }

    private var byte: UInt8? {
        at < bytes.count ? bytes[at] : nil
    }

    private mutating func space() {
        while let byte, byte == 0x20 || byte == 0x0A || byte == 0x0D || byte == 0x09 {
            at += 1
        }
    }

    /// Steps over the string that starts here, and returns what is
    /// between its quotes, as written; nil when no string starts here or
    /// none ends.
    private mutating func string() -> Slice<UnsafeBufferPointer<UInt8>>? {
        guard byte == UInt8(ascii: "\"") else { return nil }
        at += 1
        let start = at
        while let byte {
            if byte == UInt8(ascii: "\"") {
                at += 1
                return bytes[start ..< at - 1]
            }
            // an escape is two bytes: the quote after a backslash is text.
            at += byte == UInt8(ascii: "\\") ? 2 : 1
        }
        return nil
    }

    /// Steps over the value that starts here; false when there is none.
    private mutating func value() -> Bool {
        switch byte {
        case UInt8(ascii: "\""):
            return string() != nil
        case UInt8(ascii: "{"), UInt8(ascii: "["):
            var depth = 0
            while let byte {
                switch byte {
                case UInt8(ascii: "\""):
                    guard string() != nil else { return false }
                    continue
                case UInt8(ascii: "{"), UInt8(ascii: "["):
                    depth += 1
                case UInt8(ascii: "}"), UInt8(ascii: "]"):
                    depth -= 1
                default:
                    break
                }
                at += 1
                if depth == 0 {
                    return true
                }
            }
            return false
        default:
            // a number or a word, up to what ends it.
            let start = at
            while let byte, !",}] \n\r\t".utf8.contains(byte) {
                at += 1
            }
            return at > start
        }
    }
}
