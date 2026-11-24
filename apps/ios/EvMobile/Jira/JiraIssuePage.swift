import EvKit
import SwiftUI

/// One ticket: its header, its description, and the tickets around it.
/// The parent and each child open the same page, so a story leads to its
/// epic and the epic to its other stories, like walking folders.
struct JiraIssuePage: View {
    let client: EvClient
    let key: String
    @State private var issue: Jira.Issue?
    @State private var error: EvError?

    var body: some View {
        List {
            if let issue {
                Section { header(issue.item) }
                    .listRowBackground(Color.clear)
                    .listRowInsets(EdgeInsets(top: 0, leading: Space.block, bottom: 0, trailing: Space.block))
                if let description = issue.description, !description.isEmpty {
                    Section("Description") {
                        JiraDescription(source: description)
                            .padding(.vertical, Space.tight)
                            .listRowBackground(Theme.raised)
                    }
                }
                if let parent = issue.item.parent {
                    Section("Parent") {
                        NavigationLink(value: JiraRoute.issue(client.endpoint.baseURL, parent.key)) {
                            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                                JiraTypeIcon(kind: parent.type)
                                VStack(alignment: .leading, spacing: Space.tight) {
                                    Text(parent.summary).foregroundStyle(Theme.ink).lineLimit(2)
                                    Text(parent.key).font(.caption.monospaced()).foregroundStyle(Theme.inkDim)
                                }
                            }
                            .accessibilityElement(children: .combine)
                        }
                        .listRowBackground(Theme.raised)
                    }
                }
                if !issue.children.isEmpty {
                    Section {
                        ForEach(issue.children) { child in
                            NavigationLink(value: JiraRoute.issue(client.endpoint.baseURL, child.key)) {
                                JiraRow(item: child, showsStatus: true)
                            }
                            .listRowBackground(Theme.raised)
                        }
                    } header: {
                        HStack {
                            Text(Self.childrenTitle(issue.item.type))
                            Spacer()
                            Text(issue.childrenTruncated ? "\(issue.children.count)+" : "\(issue.children.count)")
                                .monospacedDigit()
                        }
                    }
                }
                details(issue)
            }
        }
        .scrollContentBackground(.hidden)
        .background { Theme.background.ignoresSafeArea() }
        .overlay { placeholder }
        .navigationTitle(key)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let url = issue?.item.url {
                ToolbarItem(placement: .topBarTrailing) {
                    ShareLink(item: url) { Label("Share", systemImage: "square.and.arrow.up") }
                }
            }
        }
        .refreshable { await load() }
        .task {
            if issue == nil {
                await load()
            }
        }
    }

    private func header(_ item: Jira.Item) -> some View {
        VStack(alignment: .leading, spacing: Space.close) {
            HStack(spacing: Space.tight) {
                JiraTypeIcon(kind: item.type)
                Text("\(item.type.name) · \(item.key)")
                    .font(.subheadline)
                    .foregroundStyle(Theme.inkDim)
            }
            Text(item.summary)
                .font(.title2.weight(.bold))
                .foregroundStyle(Theme.ink)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: Space.close) {
                JiraStatusChip(status: item.status)
                if let priority = item.priority {
                    Text(priority).font(.caption).foregroundStyle(Theme.inkDim)
                }
            }
        }
        .padding(.vertical, Space.close)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private func details(_ issue: Jira.Issue) -> some View {
        let rows: [(String, String)] = [
            ("Assignee", issue.assignee?.displayName), ("Reporter", issue.reporter?.displayName),
            ("Labels", issue.labels.isEmpty ? nil : issue.labels.joined(separator: ", ")),
            ("Created", issue.created?.formatted(date: .abbreviated, time: .omitted)),
            ("Updated", issue.item.updated?.formatted(.relative(presentation: .named))),
        ].compactMap { label, value in value.map { (label, $0) } }
        if !rows.isEmpty {
            Section("Details") {
                ForEach(rows, id: \.0) { label, value in
                    LabeledContent(label, value: value)
                        .listRowBackground(Theme.raised)
                }
            }
        }
    }

    @ViewBuilder private var placeholder: some View {
        if let error, issue == nil {
            ContentUnavailableView {
                Label(JiraMine.title(error), systemImage: "exclamationmark.triangle")
            } description: {
                Text(JiraMine.explanation(error))
            } actions: {
                Button("Try Again") { Task { await load() } }
            }
        } else if issue == nil {
            ProgressView()
        }
    }

    private func load() async {
        do {
            issue = try await client.jiraIssue(key)
            error = nil
        } catch {
            self.error = error as? EvError ?? EvError(status: 0, code: "", message: error.localizedDescription)
        }
    }

    /// What an epic's children are called, and anything else's.
    static func childrenTitle(_ kind: Jira.Kind) -> String {
        if (kind.hierarchyLevel ?? 0) >= 1 || kind.name.lowercased() == "epic" {
            return "Work Items"
        }
        return "Subtasks"
    }
}

/// A ticket's description: whole when short; a long one shows its first
/// part, fading out, with a way to read the rest, so the ticket's parent
/// and children stay a short scroll away, as Jira's View More does.
struct JiraDescription: View {
    let source: String
    @State private var whole = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// About a screenful of prose; a shorter one is shown whole.
    private static let long = 700
    private static let shown: CGFloat = 240

    var body: some View {
        let folds = source.count > Self.long && !whole
        VStack(alignment: .leading, spacing: Space.close) {
            // laid out whole, then cut: a height cap alone would squeeze
            // each line to one and centre what is left.
            MarkdownText(source: source)
                .fixedSize(horizontal: false, vertical: true)
                .frame(height: folds ? Self.shown : nil, alignment: .top)
                .clipped()
                .mask {
                    LinearGradient(
                        stops: [
                            .init(color: .black, location: 0.7),
                            .init(color: folds ? .clear : .black, location: 1),
                        ],
                        startPoint: .top, endPoint: .bottom
                    )
                }
            if source.count > Self.long {
                Button(whole ? "Show Less" : "Show More") {
                    withAnimation(Motion.toggle(reduceMotion)) { whole.toggle() }
                }
                .font(.subheadline.weight(.semibold))
                .buttonStyle(.borderless)
            }
        }
    }
}
