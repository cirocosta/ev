import Foundation

/// What the model thought before one request's output: how long it took
/// to start answering and, when the provider gives one, a summary of its
/// reasoning. Never the reasoning itself.
public struct Reasoning: Decodable, Sendable {
    /// The turn it was part of.
    public var turn: String
    /// Wall time from the request's start to its first output, retries
    /// included; not the model's compute time.
    public var durationMs: Int
    public var text: String?

    var feedSummary: String? {
        guard let text = text?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty else { return nil }
        // providers sometimes emit only a bold title, with no summary after it.
        let title = text.dropFirst(2).dropLast(2)
        if text.utf8.count <= 64, text.hasPrefix("**"), text.hasSuffix("**"),
           !title.contains(where: \.isNewline), !title.contains("**"),
           ![".", "!", "?"].contains(title.last)
        {
            return nil
        }
        return text
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        turn = c.lenient(.turn, "")
        durationMs = c.lenient(.durationMs, 0)
        text = try c.decodeIfPresent(String.self, forKey: .text)
    }

    enum CodingKeys: String, CodingKey {
        case turn, text
        case durationMs = "duration_ms"
    }
}

/// A request's thinking, as the feed shows it.
public struct ThinkingItem: Sendable, Equatable {
    public var seconds: Double
    /// The provider's summary; nil when it gave none.
    public var summary: String?

    public init(seconds: Double, summary: String?) {
        self.seconds = seconds
        self.summary = summary
    }
}

/// How the feed words a request's time to first output: the server
/// measures wall time from the request to its first output, retries and
/// transport included, so it is not called thinking.
public enum ThinkingLabel {
    /// "0.4s", "5s", "1m 14s".
    public static func duration(_ seconds: Double) -> String {
        if seconds < 1 {
            return String(format: "%.1fs", max(0.1, seconds))
        }
        let whole = Int(seconds.rounded())
        return whole < 60 ? "\(whole)s" : "\(whole / 60)m \(whole % 60)s"
    }

    /// "First output in 5s".
    public static func firstOutput(_ seconds: Double) -> String {
        "First output in \(duration(seconds))"
    }
}
