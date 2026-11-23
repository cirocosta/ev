import Foundation

/// How a call went, as far as its one line says: the exit code of a shell
/// command, and whether it still ran when the tool returned.
///
/// The server records both with the result (`facts.shell`), and a line
/// takes them from there: see `ToolItem.status`. A record without them,
/// from an older server, has only its result to say so, and that is read
/// here without decoding it. A shell result is JSON that carries its
/// output, which can be 64 KiB, and a run of calls opened at once is a
/// line for each: decoding every result to draw those lines decoded
/// megabytes of output nobody had asked to see.
///
/// What is read of a result is bounded, whatever its shape: `limit`
/// bytes, half from its start and half from its end. The fields sit
/// there in every shape the shell tool has written, around the output. A
/// field out of reach of both ends is not looked for, and the line then
/// says less than the result does. `ToolOutcome` decodes the whole, for
/// the row that shows the output.
public struct ToolStatus: Sendable, Equatable {
    /// The exit code of a finished shell command, when the result says.
    public var exitCode: Int?
    /// A shell command that still ran when the tool returned, so the
    /// turn went on without its exit code.
    public var isBackground = false

    /// The most bytes of a result that are looked at.
    static let limit = 2 * Skim.reach

    public init(_ result: String?) {
        guard let result else { return }
        self = Self.skim(result).status
    }

    public init(exitCode: Int?, isBackground: Bool) {
        self.exitCode = exitCode
        self.isBackground = isBackground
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
}

/// As the server records it with a shell call's result (`facts.shell`):
/// one observation of the process, with no exit code while it runs.
extension ToolStatus: Decodable {
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        exitCode = c.lenient(.exitCode, nil)
        isBackground = c.lenient(.background, false)
    }

    enum CodingKeys: String, CodingKey {
        case background
        case exitCode = "exit_code"
    }
}

/// Walks the fields of a JSON object, stepping over their values: from
/// its start, and when the text is longer than it may read, from its end
/// as well. It trusts the text to be JSON, as a tool's result is; text
/// that is not stops it where it stops making sense, with what was read
/// until then.
private struct Skim {
    /// How far into the text each walk goes.
    static let reach = 512

    let bytes: UnsafeBufferPointer<UInt8>
    var at = 0
    /// Where the walk from the start stops.
    var stop = 0
    var examined = 0
    var exitCode: Int?
    /// The `running` field, nil until it is read.
    var running: Bool?
    var hasExitCode = false

    private var found: Bool {
        hasExitCode && running != nil
    }

    mutating func run() {
        guard bytes.first == UInt8(ascii: "{") else { return }
        stop = min(bytes.count, Self.reach)
        fromStart()
        examined = at
        // the rest is out of reach from here: the fields after a long
        // value, such as the output, are read back from the end.
        if !found, bytes.count > stop {
            examined += bytes.count - fromEnd(floor: bytes.count - Self.reach)
        }
    }

    private mutating func fromStart() {
        at = 1
        while !found {
            space()
            guard let key = string() else { return }
            space()
            guard byte == UInt8(ascii: ":") else { return }
            at += 1
            space()
            let start = at
            guard value() else { return }
            take(key, bytes[start ..< at])
            space()
            guard byte == UInt8(ascii: ",") else { return }
            at += 1
        }
    }

    /// Notes a field of the object, when it is one of the two: the first
    /// of each that is met.
    private mutating func take(_ key: Slice<UnsafeBufferPointer<UInt8>>, _ value: Slice<UnsafeBufferPointer<UInt8>>) {
        if key.elementsEqual("exit_code".utf8), !hasExitCode {
            hasExitCode = true
            exitCode = String(bytes: value, encoding: .utf8).flatMap(Double.init)
                .flatMap { Int(exactly: $0.rounded(.towardZero)) }
        } else if key.elementsEqual("running".utf8), running == nil {
            running = value.elementsEqual("true".utf8)
        }
    }

    private var byte: UInt8? {
        at < stop ? bytes[at] : nil
    }

    private static func isSpace(_ byte: UInt8) -> Bool {
        byte == 0x20 || byte == 0x0A || byte == 0x0D || byte == 0x09
    }

    private mutating func space() {
        while let byte, Self.isSpace(byte) {
            at += 1
        }
    }

    /// Steps over the string that starts here, and returns what is
    /// between its quotes, as written; nil when no string starts here or
    /// none ends within reach.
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
        at = min(at, stop)
        return nil
    }

    /// Steps over the value that starts here; false when there is none,
    /// or it does not end within reach.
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
            // a number or a word, up to what ends it. one that runs to
            // where the walk stops may go on past it: it is not read.
            let start = at
            while let byte, !",}] \n\r\t".utf8.contains(byte) {
                at += 1
            }
            return at > start && at < stop
        }
    }
}

/// The walk from the end.
private extension Skim {
    /// Reads the fields of the object back from its closing brace, down
    /// to `floor` at most, and returns the lowest byte it looked at.
    ///
    /// Sound for JSON: the text ends outside any string, so the first
    /// quote met going back closes a string, and the string opens at the
    /// nearest quote before it that no backslash escapes, as every quote
    /// inside is escaped. A field counts only at the object's own depth:
    /// one of an object or a list inside is passed with its brackets.
    mutating func fromEnd(floor: Int) -> Int {
        var i = bytes.count - 1
        while i >= floor, Self.isSpace(bytes[i]) {
            i -= 1
        }
        guard i >= floor, bytes[i] == UInt8(ascii: "}") else { return max(i, floor) }
        // where the value being passed ends, and the colon before it once
        // that is passed: what comes next, going back, is its key.
        var (depth, end, colon) = (1, i, Int?.none)
        i -= 1
        while i >= floor, !found {
            let byte = bytes[i]
            if Self.isSpace(byte) {
                i -= 1
                continue
            }
            if byte == UInt8(ascii: ":"), depth == 1 {
                colon = i
                i -= 1
                continue
            }
            switch byte {
            case UInt8(ascii: "\""):
                guard let open = opening(before: i, floor: floor) else { return floor }
                if depth == 1, let colon {
                    let value = bytes[colon + 1 ..< end]
                    take(bytes[open + 1 ..< i], value.drop(while: Self.isSpace).prefix { !Self.isSpace($0) })
                }
                i = open
            case UInt8(ascii: "}"), UInt8(ascii: "]"):
                depth += 1
            case UInt8(ascii: "{"), UInt8(ascii: "["):
                depth -= 1
                if depth == 0 {
                    return i
                }
            case UInt8(ascii: ",") where depth == 1:
                end = i
            default:
                break
            }
            colon = nil
            i -= 1
        }
        return max(i + 1, floor)
    }

    /// The quote that opens the string closing at `close`; nil when it is
    /// below `floor`, or cannot be told from an escaped one above it.
    private func opening(before close: Int, floor: Int) -> Int? {
        var i = close - 1
        while i >= floor {
            guard bytes[i] == UInt8(ascii: "\"") else {
                i -= 1
                continue
            }
            // escaped when an odd number of backslashes precede it.
            var first = i
            while first > floor, bytes[first - 1] == UInt8(ascii: "\\") {
                first -= 1
            }
            // the run of backslashes may go on below the floor.
            if first == floor, floor > 0 {
                return nil
            }
            if (i - first).isMultiple(of: 2) {
                return i
            }
            i = first - 1
        }
        return nil
    }
}
