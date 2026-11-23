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

        var edit: Edit?
        var proposal: Proposal?
        /// How a shell call went: see `ToolStatus`.
        var shell: ToolStatus?
    }
}
