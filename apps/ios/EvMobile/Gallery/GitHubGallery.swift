#if DEBUG
    import EvKit
    import SwiftUI

    /// GitHub pages whose refresh failed, from synthetic data: green checks
    /// kept but marked stale after a 503, a pull request kept the same way
    /// without its edit actions, one taken away when access was lost, and
    /// a draft whose newer text could not be saved, and a posted draft
    /// whose removal could not be saved.
    struct GitHubGallery: View {
        /// Named as the gallery's sections are.
        enum Part: String {
            case staleChecks = "github-stale-checks", staleItem = "github-stale-item"
            case gone = "github-gone", unsaved = "github-draft-unsaved", cleanup = "github-draft-cleanup"
        }

        let part: Part
        private static let server = URL(string: "http://gallery.test:7448")!
        private static let client = EvClient(endpoint: Endpoint(baseURL: server, token: ""))
        private static let repository = GitHub.Repository(owner: "acme", name: "checkout")
        /// When the last good read was made: fixed, so screenshots agree.
        private static let checked = Date(timeIntervalSince1970: 1_800_000_000)
        private static let busy = EvError(
            status: 503, code: "unavailable", message: "GitHub answered 502 for the checks"
        )

        var body: some View {
            switch part {
            case .staleChecks:
                frame("Green checks, then a refresh GitHub was too busy for") {
                    ChecksPage(
                        client: Self.client, server: Self.server, repository: Self.repository, pull: 42,
                        fetch: { throw Self.busy }, read: Self.seeded(Self.checks)
                    )
                }
            case .staleItem:
                frame("A pull request whose refresh failed") {
                    ItemPage(
                        client: Self.client, server: Self.server, repository: Self.repository, kind: .pull,
                        number: 42, start: { _, _ in }, fetch: { throw Self.busy }, shown: Self.seeded(Self.pull)
                    )
                }
            case .gone:
                frame("A pull request the credential may no longer read") {
                    ItemPage(
                        client: Self.client, server: Self.server, repository: Self.repository, kind: .pull,
                        number: 42, start: { _, _ in },
                        fetch: {
                            throw EvError(
                                status: 403, code: "forbidden",
                                message: "the server's GitHub credential may not access acme/checkout#42"
                            )
                        },
                        shown: Self.seeded(Self.pull)
                    )
                }
            case .unsaved:
                frame("A draft whose newer text is only in memory") {
                    WriteSheet(
                        client: Self.client, repository: Self.repository, target: Self.target, done: { _ in },
                        drafts: Self.jammedDrafts()
                    )
                }
            case .cleanup:
                frame("A posted draft this device could not clear") {
                    WriteSheet(
                        client: Self.client, repository: Self.repository, target: Self.target, done: { _ in },
                        drafts: Self.jammedDrafts(posted: true)
                    )
                }
            }
        }

        private func frame(_ name: String, @ViewBuilder _ page: () -> some View) -> some View {
            VStack(alignment: .leading, spacing: Space.tight) {
                Text(name.uppercased())
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(Theme.faint)
                NavigationStack { page() }
                    .frame(height: 560)
                    .clipShape(.rect(cornerRadius: Radius.card))
                    .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
            }
        }

        private static func seeded<Value>(_ value: Value) -> GitHub.Retained<Value> {
            var read = GitHub.Retained<Value>()
            read.apply(read.begin(), .success(value), at: checked)
            return read
        }

        private static func decode<T: Decodable>(_ json: [String: Any]) -> T {
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            guard let data = try? JSONSerialization.data(withJSONObject: json),
                  let value = try? decoder.decode(T.self, from: data)
            else { fatalError("a gallery fixture that does not decode") }
            return value
        }

        static var checks: GitHub.Checks {
            func run(_ id: Int, _ name: String) -> [String: Any] {
                [
                    "id": id, "name": name, "provider": "GitHub Actions", "status": "completed",
                    "conclusion": "success", "outcome": "passed",
                ]
            }
            return decode([
                "head_sha": "4f2a9c1e0b7d", "evaluated_sha": "4f2a9c1e0b7d", "source": "head",
                "coverage": ["check_runs": "complete", "statuses": "partial"],
                "missing": [["source": "statuses", "error": "GitHub answered 502 for statuses"]],
                "summary": "partial",
                "check_runs": [run(1, "build"), run(2, "test"), run(3, "lint")],
                "statuses": [],
            ])
        }

        static var pull: GitHub.Detail {
            decode([
                "repository": "acme/checkout",
                "viewer": ["login": "ana", "permission": "write"],
                "item": [
                    "id": 42, "number": 42, "kind": "pull", "state": "open",
                    "title": "Retry a payment when the card network times out",
                    "author": ["login": "ana"],
                    "body": "Retries once, with a budget, and records the retry on the order.",
                    "actions": ["comment": true, "edit": true, "close": true, "reopen": false],
                    "head": ["ref": "retry-payment", "label": "acme:retry-payment"],
                    "base": ["ref": "main"],
                ],
                "comments": [
                    [
                        "id": 7, "author": ["login": "ana"], "editable": true,
                        "body": "The retry budget is per order, not per card.",
                    ],
                ],
                "complete": true,
            ])
        }

        static let target = GitHub.DraftTarget(
            server: server, repository: repository, purpose: "comment", kind: .pull, number: 42
        )

        /// Drafts whose shelf has a directory where its file goes, so the
        /// newest text, or the removal of a posted draft, cannot be saved.
        @MainActor
        static func jammedDrafts(posted: Bool = false) -> Drafts {
            let url = FileManager.default.temporaryDirectory.appendingPathComponent("gallery-drafts.json")
            try? FileManager.default.removeItem(at: url)
            let drafts = Drafts(shelf: GitHub.DraftShelf(url: url))
            var draft = drafts.draft(target, base: nil)
            draft.edit(body: "Checked on staging: the retry fires once and the order shows it.")
            // a posted draft: its write is saved before the shelf jams.
            let sent = posted ? draft.send { GitHub.Operation(id: $0, kind: "comment.create") } : nil
            if posted {
                drafts.put(draft)
            }
            try? FileManager.default.removeItem(at: url)
            try? FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            try? Data("x".utf8).write(to: url.appendingPathComponent("keep"))
            if let sent {
                // GitHub applied it; removing the draft cannot be saved.
                _ = drafts.settle(target, GitHub.OperationStatus(id: sent.id, phase: "applied"))
            } else {
                drafts.put(draft)
            }
            return drafts
        }
    }
#endif
