#if DEBUG || EV_DISCLOSURE_FIXTURE
    @_spi(Fixtures) import EvKit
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
            case saving = "github-draft-saving", typing = "github-draft-typing"
            case photos = "github-draft-photos"
            case issueSelection = "github-issue-selection", issueReading = "github-issue-reading"
            case pullReading = "github-pull-reading"
            case disclosureRefresh = "github-disclosure-refresh"
            case disclosureDescriptionRefresh = "github-disclosure-description-refresh"
            case disclosurePerformance = "github-disclosure-performance"
            case commentDisclosurePerformance = "github-comment-disclosure-performance"
        }

        let part: Part
        var framed = true
        @State private var releaseSecondPage = false
        @State private var refreshRequest = 0
        @State private var started: [Int] = []
        @State private var picturedDraft: Drafts?
        @State private var openedLink: URL?
        @State private var pullRefresh = 0
        @State private var disclosureRefresh = 0
        static let server = URL(string: "http://gallery.test:7448")!
        private static let client = EvClient(endpoint: Endpoint(baseURL: server, token: ""))
        static let repository = GitHub.Repository(owner: "acme", name: "checkout")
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
                        number: 42, start: { _, _, _, _ in }, fetch: { throw Self.busy }, shown: Self.seeded(Self.pull)
                    )
                }
            case .gone:
                frame("A pull request the credential may no longer read") {
                    ItemPage(
                        client: Self.client, server: Self.server, repository: Self.repository, kind: .pull,
                        number: 42, start: { _, _, _, _ in },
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
            case .saving:
                frame("A draft typed into, its rest held") {
                    WriteSheet(
                        client: Self.client, repository: Self.repository, target: Self.target, done: { _ in },
                        drafts: Self.savingDrafts()
                    )
                }
            case .typing:
                TypingFixture()
            case .photos:
                frame("A reopened draft with two photos") {
                    if let picturedDraft {
                        WriteSheet(
                            client: Self.client, repository: Self.repository, target: Self.target,
                            done: { _ in }, drafts: picturedDraft
                        )
                    }
                }
                .task {
                    if picturedDraft == nil {
                        picturedDraft = Self.photoDrafts()
                    }
                }
            case .issueReading:
                frame("Read an issue and its conversation") {
                    ItemPage(
                        client: Self.client, server: Self.server, repository: Self.repository, kind: .issue,
                        number: 24, start: { _, _, _, _ in },
                        fetch: { Self.issue }, shown: Self.seeded(Self.issue)
                    )
                    .environment(\.openURL, OpenURLAction { url in
                        openedLink = url
                        return .handled
                    })
                }
                .overlay(alignment: .bottomLeading) {
                    if let openedLink {
                        Text(openedLink.absoluteString).accessibilityIdentifier("gallery-opened-url")
                    }
                }
            case .pullReading:
                frame("A pull request with a longer review thread") {
                    VStack {
                        if ProcessInfo.processInfo.environment["EV_GALLERY_GITHUB_REFRESH"] == "1" {
                            Button("Refresh Pull Request") { pullRefresh += 1 }
                        }
                        ItemPage(
                            client: Self.client, server: Self.server, repository: Self.repository, kind: .pull,
                            number: 42, start: { _, _, _, _ in },
                            fetch: { pullRefresh > 0 ? Self.refreshedPullDiscussion : Self.pullDiscussion },
                            refreshRequest: pullRefresh
                        )
                    }
                }
            case .disclosureRefresh:
                frame("A disclosure whose comment changes on refresh") { disclosureRefreshPage }
            case .disclosureDescriptionRefresh:
                frame("A disclosure whose description changes on refresh") { disclosureRefreshPage }
            case .disclosurePerformance:
                frame("A disclosure with 201 Markdown blocks") { disclosurePerformancePage }
            case .commentDisclosurePerformance:
                frame("A comment disclosure with 201 Markdown blocks") { disclosurePerformancePage }
            case .issueSelection:
                frame("A selection while the issue list refreshes") {
                    VStack {
                        HStack {
                            Button("Refresh Issue List") { refreshRequest += 1 }
                            Button("Release Page Two") { releaseSecondPage = true }
                        }
                        if !started.isEmpty {
                            Text("Started issues: " + started.map(String.init).joined(separator: ", "))
                        }
                        ItemListPage(
                            client: Self.client, server: Self.server, repository: Self.repository, kind: .issue,
                            start: { _, _, _, sources in started = sources.map(\.number) },
                            read: issuePage, refreshRequest: refreshRequest
                        )
                    }
                }
            }
        }

        private func issuePage(_ ticket: GitHub.ListTicket) async -> Result<GitHub.Page, Error>? {
            let second = ticket.cursor == 2
            if second, ticket.generation > 1 {
                while !releaseSecondPage {
                    do { try await Task.sleep(for: .milliseconds(50)) } catch { return nil }
                }
            }
            let number = second ? 22 : 11
            var item = GitHub.Item(
                id: number, number: number, kind: .issue,
                title: second ? "Second page issue" : "First page issue", state: "open"
            )
            item.htmlUrl = "https://github.com/acme/checkout/issues/\(number)"
            return .success(GitHub.Page(
                repository: Self.repository.fullName, kind: .issue, state: "open",
                page: ticket.cursor, next: second ? nil : 2, items: [item]
            ))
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

        private static func photoDrafts() -> Drafts {
            let url = FileManager.default.temporaryDirectory.appendingPathComponent("gallery-photo-drafts.json")
            let shelf = GitHub.DraftShelf(url: url)
            var draft = GitHub.Draft(target: target, body: "The updated layout is ready for review.")
            draft.attachPhoto(URL(string: "https://github.com/user-attachments/assets/first")!)
            draft.attachPhoto(URL(string: "https://github.com/user-attachments/assets/second")!)
            try? shelf.save([draft])
            return Drafts(shelf: shelf)
        }

        /// Drafts typed into with a rest that never ends: the draft stays
        /// in memory, saving, for as long as the section shows.
        @MainActor
        static func savingDrafts() -> Drafts {
            let url = FileManager.default.temporaryDirectory.appendingPathComponent("gallery-saving-drafts.json")
            try? FileManager.default.removeItem(at: url)
            let drafts = Drafts(shelf: GitHub.DraftShelf(url: url), rest: .seconds(3600))
            var draft = drafts.draft(target, base: nil)
            draft.edit(body: "Checked on staging: the retry fires once and the order shows it.")
            drafts.type(draft)
            return drafts
        }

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

#if DEBUG || EV_DISCLOSURE_FIXTURE
    import EvKit
    import SwiftUI

    /// The real sheet over a shelf that outlives the app, for the lifecycle
    /// UI tests: type, close or leave the app before the rest, relaunch,
    /// and find the text. The rest is long, so only closing the sheet or
    /// leaving the screen can write. EV_GALLERY_FRESH=1 starts empty.
    struct TypingFixture: View {
        @State private var drafts = Self.make()
        @State private var writing = false

        var body: some View {
            Button("Write a Comment") { writing = true }
                .accessibilityIdentifier("typing-write")
                .sheet(isPresented: $writing) {
                    WriteSheet(
                        client: EvClient(endpoint: Endpoint(baseURL: GitHubGallery.server, token: "")),
                        repository: GitHubGallery.repository, target: GitHubGallery.target, done: { _ in },
                        drafts: drafts
                    )
                }
        }

        @MainActor
        private static func make() -> Drafts {
            let url = FileManager.default.temporaryDirectory.appendingPathComponent("gallery-typing-drafts.json")
            if ProcessInfo.processInfo.environment["EV_GALLERY_FRESH"] == "1" {
                try? FileManager.default.removeItem(at: url)
            }
            return Drafts(shelf: GitHub.DraftShelf(url: url), rest: .seconds(3600))
        }
    }

    private extension GitHubGallery {
        static var issue: GitHub.Detail {
            decode([
                "repository": "acme/checkout",
                "viewer": ["login": "ana", "permission": "write"],
                "item": [
                    "id": 24, "number": 24, "kind": "issue", "state": "open",
                    "title": "Keep the checkout responsive during a retry",
                    "author": ["login": "ana"],
                    "html_url": "https://github.com/acme/checkout/issues/24",
                    "body": """
                    Follow up on #17. See the [checkout guide](../blob/main/checkout.md) for the original flow.

                    ## Before sending

                    - [x] Keep the order ID visible.
                    - [ ] Show the `Retry` action after a timeout.

                    > The order stays on screen while the payment service reconnects.

                    | # | Scenario |
                    |---|---|
                    | #19 | Interrupted handoff |

                    <details><summary>Verification details</summary>

                    The retry preserves the receipt number.

                    - [x] Confirmed the receipt in #17.

                    </details>

                    The rollout can proceed.
                    """,
                ],
                "comments": [
                    [
                        "id": 38, "author": ["login": "lee"], "editable": true,
                        "created_at": "2026-11-23T15:10:00Z",
                        "body": """
                        Verified on staging. The test for **acme/payments#9** is ready for review.

                        <details open>
                        <summary>Staging notes</summary>

                        The staging run reached the retry screen.

                        </details>
                        """,
                    ],
                ],
                "complete": true,
            ])
        }

        var disclosureRefreshPage: some View {
            let description = part == .disclosureDescriptionRefresh
            return VStack {
                Button("Refresh Issue") { disclosureRefresh += 1 }
                ItemPage(
                    client: Self.client, server: Self.server, repository: Self.repository, kind: description ? .issue : .pull,
                    number: description ? 24 : 42, start: { _, _, _, _ in },
                    fetch: { Self.disclosureIssue(revision: disclosureRefresh, description: description) },
                    refreshRequest: disclosureRefresh,
                    shown: Self.seeded(Self.disclosureIssue(revision: 0, description: description))
                )
                .environment(\.githubCapabilities, [.imagePreviews])
            }
        }

        static func disclosureIssue(revision: Int, description: Bool) -> GitHub.Detail {
            var detail = description ? issue : pull
            if !description { detail.comments = issue.comments }
            detail.item.body = "Refresh the same comment, then replace it."
            detail.comments[0].id = revision < 2 ? 38 : 39
            let line = revision == 0 ? "The release note is pending." : "The release note is ready."
            let body = """
            <details>
            <summary>Release details</summary>

            \(line)

            <details\(description ? " open" : "")>
            <summary>Receipt details</summary>

            The original receipt is retained.

            </details>

            </details>
            """
            if description {
                detail.comments = []
                detail.item.body = revision == 2 ? "The release details were removed." : body
            } else {
                detail.comments[0].body = body
                detail.reviews = [decode([
                    "id": 38, "author": ["login": "lee"], "state": "commented",
                    "body": "<details><summary>Release details</summary>\n\nReview-only note.\n\n</details>",
                ])]
            }
            return detail
        }

        var disclosurePerformancePage: some View {
            let detail = part == .commentDisclosurePerformance ? Self.performanceDiscussion : Self.performanceIssue
            let client = part == .commentDisclosurePerformance ? Self.recordingClient : Self.performanceClient
            return ItemPage(
                client: client, server: client.endpoint.baseURL,
                repository: Self.repository, kind: .issue, number: 24, start: { _, _, _, _ in },
                fetch: { detail }, shown: Self.seeded(detail)
            )
            .environment(\.githubCapabilities, [.mermaidPreviews])
        }

        /// A scrolled-to diagram can exercise the preview lifecycle without a remote service.
        static let performanceClient = EvClient(endpoint: Endpoint(
            baseURL: URL(string: "http://127.0.0.1:1")!, token: ""
        ))

        static let recordingClient: EvClient = {
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [DisclosurePreviewRecorder.self]
            return EvClient(
                fixtureEndpoint: Endpoint(baseURL: URL(string: "https://disclosure.invalid")!, token: ""),
                configuration: config
            )
        }()

        static let performanceDiscussion: GitHub.Detail = {
            var detail = issue
            detail.item.title = "Comment disclosure preparation"
            if let source = performanceIssue.item.body, !detail.comments.isEmpty {
                detail.comments[0].body = source
                var neighbor = detail.comments[0]
                neighbor.id += 1
                neighbor.body = "The next conversation comment."
                detail.comments = [detail.comments[0], neighbor]
                if ProcessInfo.processInfo.arguments.contains("--discussion-viewport") {
                    detail.comments += (1...400).map { index in
                        var comment = neighbor
                        comment.id = 1000 + index
                        comment.body = "Viewport fixture \(index): " + (index.isMultiple(of: 2) ? "plain text" : "**Markdown**")
                        return comment
                    }
                    detail.comments.remove(at: 1)
                }
            }
            return detail
        }()

        static let performanceIssue: GitHub.Detail = {
            var detail = issue
            detail.item.title = "Disclosure preparation"
            detail.comments = []
            let blocks = (1 ... 40).map { section in
                """
                ### Sample position \(section)

                Verify the receipt after retry \(section). See #17 and the [checkout guide](../blob/main/checkout.md).

                | Check | Result |
                |---|---|
                | Receipt | Kept `receipt_\(section)` |
                | Retry | Ready |

                ```swift
                let retry = Retry(receipt: "receipt_\(section)")
                retry.run()
                ```

                - [x] Retained the order ID.
                - [ ] Review the staging log.
                """
            }.joined(separator: "\n\n")
            detail.item.body = """
            <details>
            <summary>Open performance sample</summary>

            \(blocks)

            ```mermaid
            flowchart LR
              Checkout --> Retry --> Receipt
            ```

            </details>
            """
            return detail
        }()

        static let pullDiscussion = makePullDiscussion(changed: false)
        static let refreshedPullDiscussion = makePullDiscussion(changed: true)

        static func makePullDiscussion(changed: Bool) -> GitHub.Detail {
            var item = pull
            item.item.htmlUrl = "https://github.com/acme/checkout/pull/42"
            item.item.body = "Keeps the order visible during retries. Fixes #24."
            item.reviews = [decode([
                "id": 42, "author": ["login": "lee"], "state": "commented",
                "submitted_at": "2026-11-23T15:10:00Z",
                "body": "- [x] Staging checks passed.\n- [ ] Review the fallback in #19.",
            ])]
            item.threads = [decode([
                "id": 42, "path": "checkout/Payment.swift", "line": 87, "outdated": false,
                "comments": [[
                    "id": 9, "author": ["login": "lee"], "created_at": "2026-11-23T15:15:00Z",
                    "body": (1 ... 16).map { step in
                        let title = step == 1 && changed ? "Retry check revised" : "Retry check \(step)"
                        return "### \(title)\n\nCompare #19 and [the checkout guide](../blob/main/checkout.md). "
                            + "The `Retry` button should stay available after the upstream request times out."
                    }.joined(separator: "\n\n"),
                ]],
            ])]
            return item
        }
    }

    extension GitHubGallery {
        @ViewBuilder
        private func frame(_ name: String, @ViewBuilder _ page: () -> some View) -> some View {
            if framed {
                VStack(alignment: .leading, spacing: Space.tight) {
                    Text(name.uppercased())
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(Theme.faint)
                    NavigationStack { page() }
                        .frame(height: 560)
                        .clipShape(.rect(cornerRadius: Radius.card))
                        .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
                }
            } else {
                NavigationStack { page() }
            }
        }

        static func readingPage(_ section: String) -> AnyView? {
            guard let part = Part(rawValue: section) else { return nil }
            switch part {
            case .issueReading, .pullReading, .disclosureRefresh, .disclosureDescriptionRefresh, .disclosurePerformance, .commentDisclosurePerformance:
                return AnyView(Self(part: part, framed: false))
            default:
                return nil
            }
        }
    }
#endif
