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

/// How the feed words a thinking time: "Thought for 5s", "Thought for 1m 14s".
public enum ThinkingLabel {
    public static func text(_ seconds: Double) -> String {
        let whole = max(1, Int(seconds.rounded()))
        return whole < 60 ? "Thought for \(whole)s" : "Thought for \(whole / 60)m \(whole % 60)s"
    }
}
