extension Message {
    /// The part of a tool result's facts the app reads: what the server
    /// recorded of the call, beside the result's text.
    struct Facts: Decodable {
        struct Edit: Decodable {
            var path: String?
        }

        struct Proposal: Decodable {
            var version: String?
        }

        /// A subagent call's child and how it stood, as the server recorded
        /// it with the call's result.
        struct Subagent: Decodable {
            var child: String?
            var status: String?
        }

        var edit: Edit?
        var proposal: Proposal?
        var plan: JSONValue?
        var subagent: Subagent?
        /// How a shell call went: see `ToolStatus`.
        var shell: ToolStatus?
    }
}
