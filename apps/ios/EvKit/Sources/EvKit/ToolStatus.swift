import Foundation

/// How a call went, as far as its one line says: the exit code of a shell
/// command, and whether it still ran when the tool returned.
///
/// The server records both with the result (`facts.shell`), and a line
/// takes them from there: see `ToolItem.status`. The result itself is not
/// read for them: a shell result is JSON that carries its output, which
/// can be 64 KiB, and a run of calls opened at once is a line for each.
/// `ToolOutcome` decodes the whole, for the row that shows the output.
public struct ToolStatus: Sendable, Equatable {
    /// The exit code of a finished shell command, when the server says.
    public var exitCode: Int?
    /// A shell command that still ran when the tool returned, so the
    /// turn went on without its exit code.
    public var isBackground = false

    public init(exitCode: Int?, isBackground: Bool) {
        self.exitCode = exitCode
        self.isBackground = isBackground
    }

    /// Nothing recorded: no exit code, and not running.
    public static let unknown = ToolStatus(exitCode: nil, isBackground: false)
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
