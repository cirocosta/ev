import EvKit
import SwiftUI

/// The tickets assigned to the person on one machine's Jira, in sections
/// by status category: in progress, to do, done recently.
struct JiraMine: View {
    let client: EvClient
    @State private var model: JiraMineModel

    init(client: EvClient, model: JiraMineModel? = nil) {
        self.client = client
        _model = State(initialValue: model ?? JiraMineModel(client: client))
    }

    var body: some View {
        List {
            if let error = model.error, !model.items.isEmpty {
                JiraStaleWarning(error: error) { await model.load() }
            }
            ForEach(Jira.sections(model.items), id: \.category) { section in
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
            if model.cursor != nil {
                footer.listRowBackground(Color.clear)
            }
        }
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .overlay { placeholder }
        .navigationTitle("My Tickets")
        .refreshable { await model.load() }
        .task {
            if !model.loaded {
                await model.load()
            }
        }
    }

    /// The next page: on its way when the end shows, or why it is not.
    @ViewBuilder private var footer: some View {
        if model.pageFailed {
            HStack {
                Text("More tickets could not be loaded.")
                    .font(.footnote)
                    .foregroundStyle(Theme.inkDim)
                Spacer()
                Button("Try Again") { Task { await model.retry() } }
                    .font(.footnote.weight(.semibold))
            }
        } else {
            // keyed to the generation and cursor: a refresh while the
            // footer is on screen asks for the page again, a new cursor's
            // or the same one whose old answer was dropped.
            ProgressView()
                .frame(maxWidth: .infinity)
                .task(id: "\(model.generation)/\(model.refreshing)/\(model.cursor ?? "")") { await model.more() }
        }
    }

    @ViewBuilder private var placeholder: some View {
        if let error = model.error, model.items.isEmpty {
            ContentUnavailableView {
                Label(Self.title(error), systemImage: "exclamationmark.triangle")
            } description: {
                Text(Self.explanation(error)).errorDetail(ErrorText(error))
            } actions: {
                Button("Try Again") { Task { await model.load() } }
            }
        } else if !model.loaded {
            ProgressView()
        } else if model.items.isEmpty {
            ContentUnavailableView(
                "No Tickets",
                systemImage: "checkmark.circle",
                description: Text("Nothing is assigned to you.")
            )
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
        default: ErrorText(error)?.summary ?? error.message
        }
    }
}

/// A refresh failed but what was read before is still good to show: it
/// says so above it, and offers to try again.
struct JiraStaleWarning: View {
    let error: EvError
    let retry: () async -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // at the largest sizes the button goes under the words, which
        // would otherwise wrap a word to a line.
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.close))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Space.close))
        layout {
            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                Image(systemName: "exclamationmark.triangle")
                    .foregroundStyle(Theme.inkDim)
                VStack(alignment: .leading, spacing: Space.tight) {
                    Text("Could not refresh")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(Theme.ink)
                    Text(JiraMine.explanation(error))
                        .font(.footnote)
                        .foregroundStyle(Theme.inkDim)
                }
            }
            .accessibilityElement(children: .combine)
            .errorDetail(ErrorText(error))
            if !typeSize.isAccessibilitySize {
                Spacer(minLength: Space.close)
            }
            Button("Try Again") { Task { await retry() } }
                .font(.footnote.weight(.semibold))
        }
        .listRowBackground(Color.clear)
        .accessibilityElement(children: .contain)
    }
}
