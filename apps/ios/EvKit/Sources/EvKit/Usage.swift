import Foundation

public struct Usage: Decodable, Hashable, Sendable {
    public var inputTokens: Int
    public var outputTokens: Int
    public var cachedInputTokens: Int
    public var cacheWriteTokens: Int
    public var reasoningTokens: Int
    public var costUSD: Double

    public init() {
        inputTokens = 0
        outputTokens = 0
        cachedInputTokens = 0
        cacheWriteTokens = 0
        reasoningTokens = 0
        costUSD = 0
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        inputTokens = c.lenient(.inputTokens, 0)
        outputTokens = c.lenient(.outputTokens, 0)
        cachedInputTokens = c.lenient(.cachedInputTokens, 0)
        cacheWriteTokens = c.lenient(.cacheWriteTokens, 0)
        reasoningTokens = c.lenient(.reasoningTokens, 0)
        costUSD = c.lenient(.costUSD, 0)
    }

    enum CodingKeys: String, CodingKey {
        case inputTokens = "input_tokens"
        case outputTokens = "output_tokens"
        case cachedInputTokens = "cached_input_tokens"
        case cacheWriteTokens = "cache_write_tokens"
        case reasoningTokens = "reasoning_tokens"
        case costUSD = "cost_usd"
    }
}
