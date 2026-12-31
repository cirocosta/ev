import Foundation

/// Interpret inline runs without changing whitespace or introducing block layout.
/// Callers decide whether to decorate or cache a literal fallback on failure.
public enum InlineMarkdown {
    public static func parse(
        _ source: String,
        baseURL: URL? = nil,
        failurePolicy: AttributedString.MarkdownParsingOptions.FailurePolicy = .throwError
    ) throws -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(
            interpretedSyntax: .inlineOnlyPreservingWhitespace,
            failurePolicy: failurePolicy
        )
        return try AttributedString(markdown: source, options: options, baseURL: baseURL)
    }

    /// Store finished text only. Each renderer owns its cache, keys and admission policy.
    public final class Cache: Sendable {
        private final class Entry: Sendable {
            let text: AttributedString
            init(_ text: AttributedString) {
                self.text = text
            }
        }

        /// NSCache supports concurrent lookup and insertion. Configure it before sharing.
        private nonisolated(unsafe) let entries: NSCache<NSString, Entry>

        public init(costLimit: Int, countLimit: Int = 0) {
            let entries = NSCache<NSString, Entry>()
            entries.totalCostLimit = costLimit
            entries.countLimit = countLimit
            self.entries = entries
        }

        public func value(for key: NSString) -> AttributedString? {
            entries.object(forKey: key)?.text
        }

        public func insert(_ text: AttributedString, for key: NSString, cost: Int) {
            entries.setObject(Entry(text), forKey: key, cost: cost)
        }
    }
}
