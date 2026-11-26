#if DEBUG
    import EvKit
    import SwiftUI

    /// The sessions list of two machines, toronto with sessions and lisbon
    /// with none, from fixtures (#1544, #1552): the fleet's rows with their
    /// time and place, lisbon's own empty list, lisbon unreachable with
    /// nothing kept, and lisbon unreachable after it answered once.
    struct SessionsGallery: View {
        enum Part: String {
            case rows = "sessions"
            case empty = "sessions-empty"
            case unreachable = "sessions-unreachable"
            case stale = "sessions-stale"
        }

        let part: Part
        @State private var model: SessionsModel?

        private static let toronto = URL(string: "http://gallery.test:7448#toronto-ev")!
        private static let lisbon = URL(string: "http://gallery.test:7449#lisbon-ev")!

        var body: some View {
            NavigationStack {
                if let model {
                    SessionsView(model: model, scope: part == .rows ? .all : .machine(Self.lisbon)) {}
                }
            }
            .task {
                guard model == nil else { return }
                let made = Self.make(part)
                model = made
                await made.refresh()
                if part == .stale {
                    // answered once, then stopped answering.
                    await made.refresh()
                }
            }
        }

        private static func make(_ part: Part) -> SessionsModel {
            let answers = Answers()
            let clients = [toronto, lisbon].map { EvClient(endpoint: Endpoint(baseURL: $0, token: "")) }
            return SessionsModel(clients: clients) { client, _, _, _ in
                let lisbonAsked = client.endpoint.baseURL == lisbon ? answers.next() : 0
                switch (client.endpoint.baseURL == lisbon, part) {
                case (false, _): return SessionsModel.Fetched(sessions: rows, projects: ["p": "ev"])
                case (true, .unreachable): throw URLError(.cannotConnectToHost)
                case (true, .stale) where lisbonAsked > 1: throw URLError(.cannotConnectToHost)
                case (true, .stale): return SessionsModel.Fetched(sessions: [lisbonRow], projects: [:])
                case (true, _): return SessionsModel.Fetched(sessions: [], projects: [:])
                }
            }
        }

        /// How many times lisbon was asked.
        @MainActor private final class Answers {
            private var count = 0
            func next() -> Int {
                count += 1
                return count
            }
        }

        static func row(
            _ id: String, _ title: String, cwd: String, status: String = "idle", minutes: Double
        ) -> SessionInfo {
            let when = Date.now.addingTimeInterval(-minutes * 60).ISO8601Format()
            let line = #"{"id":"\#(id)","title":"\#(title)","status":"\#(status)","cwd":"\#(cwd)","#
                + #""activity":"running the iOS tests","created":"\#(when)","updated":"\#(when)"}"#
            guard let s = try? JSONDecoder().decode(SessionInfo.self, from: Data(line.utf8)) else {
                fatalError("a gallery session that does not decode")
            }
            return s
        }

        private static let rows = [
            row("1", "Fix the flaky archive test", cwd: "/work/ev", status: "running", minutes: 3),
            row("2", "Keep diff line numbers readable", cwd: "/work/ev-ios", minutes: 42),
            row("3", "Explain an empty sessions scope", cwd: "/work/ev-ios", minutes: 60 * 26),
            row("4", "Reflow the composer at large text", cwd: "/work/ev-mobile-accessibility", minutes: 60 * 80),
        ]
        private static let lisbonRow = row("9", "Profile the list poll", cwd: "/work/lisbon", minutes: 90)
    }

    /// The real browse rows on one canvas with the same title length.
    struct BrowseRowsGallery: View {
        private static let title = "Keep the title and details readable at accessibility sizes"
        private static let session = SessionsGallery.row(
            "compare", title, cwd: "/work/ev", status: "idle", minutes: 3
        )
        private static let issue = GitHub.Item(id: 42, number: 42, kind: .issue, title: title, state: "open")
        private static let ticket = Jira.Item(
            key: "MOB-42", summary: title, status: .init(name: "In Review", category: "indeterminate"),
            type: .init(name: "Story", hierarchyLevel: 0), priority: "Normal"
        )

        var body: some View {
            List {
                Section("Sessions") {
                    SessionRow(session: Self.session)
                        .summaryRowInsets()
                        .listRowBackground(Color.clear)
                }
                Section("GitHub") {
                    ItemRow(item: Self.issue, showsState: true)
                        .summaryRowInsets()
                        .listRowBackground(Color.clear)
                }
                Section("Jira") {
                    JiraRow(item: Self.ticket, showsStatus: true)
                        .summaryRowInsets()
                        .listRowBackground(Color.clear)
                }
            }
            .listStyle(.plain)
            .listSectionSpacing(Space.block)
            .scrollContentBackground(.hidden)
            .background { Theme.background.ignoresSafeArea() }
        }
    }
#endif
