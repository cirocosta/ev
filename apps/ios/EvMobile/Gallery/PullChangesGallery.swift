#if DEBUG
    import EvKit
    import SwiftUI

    /// A pull request's Changes page from fixtures, with its Comment on a
    /// Line mode (#1543): a test taps the toolbar entry, taps a line, and
    /// copies it or opens its comment, all without a long-press.
    struct PullChangesGallery: View {
        @State private var model = PullChangesModel(
            page: { _ in try Self.files() },
            // no discussion here: the lines are the point.
            detail: { throw URLError(.cannotConnectToHost) }
        )

        var body: some View {
            NavigationStack {
                PullChangesPage(
                    client: Self.client, server: Self.client.endpoint.baseURL, repository: Self.repository,
                    number: 42, model: model
                )
            }
        }

        nonisolated static let client = EvClient(endpoint: Endpoint(
            baseURL: URL(string: "http://gallery.test:7448")!, token: ""
        ))
        static let repository = GitHub.Repository(owner: "fixture", name: "app")

        nonisolated static func files() throws -> GitHub.PullFiles {
            let long = ProcessInfo.processInfo.environment["EV_GALLERY_LONG_DIFF"] == "1"
            let baseline = ProcessInfo.processInfo.environment["EV_GALLERY_DIFF_BASELINE"] == "1"
            let patch = if baseline {
                "@@ -41,101 +41,101 @@\n-use crate::headers;\n+use crate::parser;\n"
                    + String(repeating: " // context\n", count: 100)
            } else if long {
                "@@ -0,0 +174,1 @@\n+const config=" + String(repeating: "abcdefghijklmnop", count: 1024) + ";"
            } else {
                """
                @@ -172,6 +172,8 @@ struct JobPage: View {
                     @State private var log = GitHub.LogModel()
                     @State private var attempt: Int
                -    @State private var annotations: [GitHub.Annotation] = []
                +    /// Whether the lines above the first error are shown.
                +    @State private var whole = false
                +    @State private var annotations: [GitHub.Annotation] = []
                     init(client: EvClient, route: JobRoute) {
                """
            }
            var items: [[String: Any]] = [[
                "path": baseline ? "src/parse.rs" : "apps/ios/EvMobile/GitHub/CheckPages.swift",
                "status": "modified", "additions": baseline || long ? 1 : 3,
                "deletions": long ? 0 : 1, "patch": patch, "patch_state": "available",
            ]]
            if baseline {
                items.append([
                    "path": "src/\(String(repeating: "exceptionally-long-directory/", count: 6))renamed_parser.rs",
                    "previous_path": "src/\(String(repeating: "previous-long-directory/", count: 6))old_parser.rs",
                    "status": "renamed", "additions": 1, "deletions": 1, "patch": patch, "patch_state": "available",
                ])
            }
            let json: [String: Any] = [
                "items": items,
                "changed_files": items.count, "additions": baseline ? 2 : long ? 1 : 3,
                "deletions": baseline ? 2 : long ? 0 : 1,
                "head_sha": "4f1c2b7e9a0d3c5e6f708192a3b4c5d6e7f80912",
                "base_sha": "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567",
            ]
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            return try decoder.decode(GitHub.PullFiles.self, from: JSONSerialization.data(withJSONObject: json))
        }
    }
#endif
