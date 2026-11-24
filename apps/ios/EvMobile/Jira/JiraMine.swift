import EvKit
import SwiftUI

/// The tickets assigned to the person on one machine's Jira, in sections
/// by status category: in progress, to do, done recently.
struct JiraMine: View {
    let client: EvClient
    @State private var items: [Jira.Item] = []
    @State private var cursor: String?
    @State private var loaded = false
    @State private var error: EvError?
    @State private var paging = false

    var body: some View {
        List {
            ForEach(Jira.sections(items), id: \.category) { section in
                Section {
                    ForEach(section.items) { item in
                        NavigationLink(value: JiraRoute.issue(client.endpoint.baseURL, item.key)) {
                            JiraRow(item: item)
                        }
                        .listRowBackground(Theme.raised)
                    }
                } header: {
                    HStack {
                        Text(Jira.Status.title(of: section.category))
                        Spacer()
                        Text("\(section.items.count)").monospacedDigit()
                    }
                }
            }
            if cursor != nil {
                // the next page comes when the end of this one shows.
                ProgressView()
                    .frame(maxWidth: .infinity)
                    .listRowBackground(Color.clear)
                    .onAppear { Task { await more() } }
            }
        }
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .overlay { placeholder }
        .navigationTitle("My Tickets")
        .refreshable { await load() }
        .task {
            if !loaded {
                await load()
            }
        }
    }

    @ViewBuilder private var placeholder: some View {
        if let error, items.isEmpty {
            ContentUnavailableView {
                Label(Self.title(error), systemImage: "exclamationmark.triangle")
            } description: {
                Text(Self.explanation(error))
            } actions: {
                Button("Try Again") { Task { await load() } }
            }
        } else if !loaded {
            ProgressView()
        } else if items.isEmpty {
            ContentUnavailableView(
                "No Tickets",
                systemImage: "checkmark.circle",
                description: Text("Nothing is assigned to you.")
            )
        }
    }

    private func load() async {
        do {
            let page = try await client.jiraMine()
            items = page.items
            cursor = page.cursor
            error = nil
        } catch {
            self.error = error as? EvError ?? EvError(status: 0, code: "", message: error.localizedDescription)
        }
        loaded = true
    }

    private func more() async {
        guard let next = cursor, !paging else { return }
        paging = true
        defer { paging = false }
        if let page = try? await client.jiraMine(cursor: next) {
            let known = Set(items.map(\.key))
            items += page.items.filter { !known.contains($0.key) }
            cursor = page.cursor
        }
    }

    static func title(_ error: EvError) -> String {
        switch error.code {
        case "jira_unconfigured": "Jira Is Not Set Up"
        case "jira_configuration": "Jira Setup Needs Attention"
        case "jira_inaccessible": "Jira Refused Access"
        case "jira_busy", "jira_rate_limited": "Jira Is Busy"
        default: "Cannot Load Tickets"
        }
    }

    static func explanation(_ error: EvError) -> String {
        switch error.code {
        case "jira_unconfigured": "This machine has no Jira connection."
        case "jira_configuration": "The machine's jira.json could not be used. Check its contents, owner and mode."
        case "jira_inaccessible": "The machine's Jira credential was refused."
        case "jira_busy", "jira_rate_limited": "Try again in a moment."
        case "jira_upstream": "Jira did not answer in time."
        default: error.message
        }
    }
}
