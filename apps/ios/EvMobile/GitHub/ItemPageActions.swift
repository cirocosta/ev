import EvKit
import SwiftUI

extension ItemPage {
    enum DiscussionAnchor: Hashable {
        case review(Int), thread(Int), comment(Int)
    }

    @ToolbarContentBuilder
    func toolbar(jump: @escaping (DiscussionAnchor) -> Void) -> some ToolbarContent {
        if let detail {
            ToolbarItem(placement: .bottomBar) {
                if detail.item.actions?.comment ?? true {
                    Button {
                        writing = target("comment")
                    } label: {
                        HStack(spacing: Space.tight) {
                            Image(systemName: "text.bubble").accessibilityHidden(true)
                            Text("Comment")
                        }
                    }
                    .accessibilityIdentifier("comment-button")
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                // edits and state changes follow from the item as read: a
                // read that is not current offers none of them.
                let current = displayed.isCurrent
                Menu("Actions", systemImage: "ellipsis") {
                    if let first = discussionStart(detail) {
                        Button("Jump to Discussion", systemImage: "text.bubble") { jump(first) }
                            .accessibilityIdentifier("jump-to-discussion")
                    }
                    planningActions(detail, current: current)
                    labelAndReadyActions(detail, current: current)
                    if current, detail.item.actions?.edit == true {
                        Button("Edit", systemImage: "pencil") { writing = target("edit-item") }
                    }
                    if current, detail.item.actions?.close == true {
                        Button("Close", systemImage: "xmark.circle") { writing = target("state-closed") }
                    }
                    if current, detail.item.actions?.reopen == true {
                        Button("Reopen", systemImage: "arrow.uturn.backward.circle") {
                            writing = target("state-open")
                        }
                    }
                    if let url = detail.item.htmlUrl.flatMap(URL.init(string:)) {
                        Link(destination: url) { Label("Open on GitHub", systemImage: "safari") }
                    }
                }
                .accessibilityIdentifier("item-actions")
            }
        }
    }

    func pullSection(_ detail: GitHub.Detail) -> some View {
        Section {
            if let notice = readyNotice?.text(state: detail.item.state) {
                Text(notice).font(.caption).workItemInsets().accessibilityIdentifier("ready-notice")
            }
            if let head = detail.item.head, let base = detail.item.base {
                Label("\(head.label ?? head.ref ?? "?") into \(base.ref ?? "?")", systemImage: "arrow.triangle.merge")
                    .font(.footnote)
                    .workItemInsets()
            }
            NavigationLink(value: GitHubRoute.changes(server, repository, number)) {
                Label("Files Changed", systemImage: "plusminus")
                    .frame(minHeight: 44)
            }
            .accessibilityIdentifier("changes-row")
            .workItemInsets(top: 0, bottom: 0)
            NavigationLink(value: GitHubRoute.checks(server, repository, number)) {
                Label("Checks", systemImage: "checklist")
                    .frame(minHeight: 44)
            }
            .accessibilityIdentifier("checks-row")
            .workItemInsets(top: 0, bottom: 0)
            if displayed.isCurrent, let offer = detail.mergeOffer {
                mergeRow(offer)
            }
            Button {
                let url = detail.item.htmlUrl ?? "https://github.com/\(repository.fullName)/pull/\(number)"
                start(server, EvClient.Repository(pullRequest: url), nil, [])
            } label: {
                Label("Start Session", systemImage: "play.circle")
                    .frame(minHeight: 44)
            }
            .accessibilityIdentifier("start-session")
            .workItemInsets(top: 0, bottom: 0)
        }
        .listRowBackground(Color.clear)
    }

    @ViewBuilder private func planningActions(_ detail: GitHub.Detail, current: Bool) -> some View {
        if current, kind == .issue, let issue = issueLink(detail) {
            Button("Plan a fix", systemImage: "checklist") {
                start(
                    server, issue.repository,
                    "/plan\nPlan how to address \(issue.input.url.absoluteString).",
                    [issue.input]
                )
            }
            .accessibilityIdentifier("plan-issue-fix")
        }
        if current, kind == .pull, detail.item.state == "open" || detail.item.state == "draft" {
            Button("Plan a review", systemImage: "checklist") {
                start(
                    server, EvClient.Repository(pullRequest: webURL.absoluteString),
                    "/plan\nPlan how to review \(webURL.absoluteString).", []
                )
            }
            .accessibilityIdentifier("plan-pull-review")
        }
    }

    private func mergeRow(_ offer: GitHub.MergeOffer) -> some View {
        Button {
            merging = offer
        } label: {
            Label {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Merge")
                    if let text = offer.standing.text {
                        Text(text).font(.caption).foregroundStyle(offer.standing.color)
                    }
                }
            } icon: {
                Image(systemName: "arrow.triangle.merge")
            }
            .frame(minHeight: 44)
        }
        .accessibilityIdentifier("merge-row")
        .workItemInsets(top: 0, bottom: 0)
    }

    func discussionStart(_ detail: GitHub.Detail) -> DiscussionAnchor? {
        if let review = detail.reviews?.first {
            return .review(review.id)
        }
        if let thread = detail.threads?.first {
            return .thread(thread.id)
        }
        return detail.comments.first.map { .comment($0.id) }
    }
}
