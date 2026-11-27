import EvKit
import SwiftUI

/// Expanded description blocks are siblings in the page List. Preparation
/// and expansion belong to the page so scrolling a header offscreen can't
/// interrupt a refresh of its visible children.
struct GitHubDescription {
    typealias Path = [GitHubMarkdownRow.RowID]

    struct Owner: Equatable {
        let client: UUID
        let repository: GitHub.Repository
        let kind: GitHub.Kind
        let number: Int
        let page: URL?
    }

    struct Request: Equatable {
        let owner: Owner
        let path: Path
        let source: String

        static func == (lhs: Self, rhs: Self) -> Bool {
            lhs.owner == rhs.owner && lhs.path == rhs.path && lhs.source.utf8.elementsEqual(rhs.source.utf8)
        }
    }

    struct Row: Identifiable {
        let id: Path
        let markdown: GitHubMarkdownRow
        let index: Int
        var expanded: Bool?
    }

    static func expandedSources(_ rows: [Row]) -> [String] {
        rows.compactMap { row in
            guard row.expanded == true, case let .disclosure(_, source, _) = row.markdown.block else { return nil }
            return source
        }
    }

    private struct Section {
        var expanded: Bool?
        var request: Request?
        var rows: [GitHubMarkdownRow] = []
    }

    private var owner: Owner?
    private var sections: [Path: Section] = [:]

    static func rootRows(_ source: String?) -> [GitHubMarkdownRow] {
        guard let source else { return [] }
        return GitHubMarkdownRow.rows(source, splitLargeBlocks: true)
    }

    func project(
        _ root: [GitHubMarkdownRow], owner: Owner
    ) -> (rows: [Row], pending: Request?) {
        var rows: [Row] = []
        var pending: Request?
        append(root, beneath: [], owner: owner, rows: &rows, pending: &pending)
        return (rows, pending)
    }

    private func append(
        _ children: [GitHubMarkdownRow], beneath parent: Path, owner: Owner,
        rows: inout [Row], pending: inout Request?, refreshingAncestor: Bool = false
    ) {
        for (index, child) in children.enumerated() {
            let path = parent + [child.id]
            var row = Row(id: path, markdown: child, index: index)
            if case let .disclosure(_, source, initiallyExpanded) = child.block {
                let section = self.owner == owner ? sections[path] : nil
                let expanded = section?.expanded ?? initiallyExpanded
                row.expanded = expanded
                rows.append(row)
                guard expanded else { continue }
                let request = Request(owner: owner, path: path, source: source)
                let needsPreparation = section?.request != request
                if pending == nil, needsPreparation, !refreshingAncestor {
                    pending = request
                }
                if let section {
                    append(
                        section.rows, beneath: path, owner: owner, rows: &rows, pending: &pending,
                        refreshingAncestor: refreshingAncestor || needsPreparation
                    )
                }
            } else {
                rows.append(row)
            }
        }
    }

    mutating func toggle(_ path: Path, owner: Owner, expanded: Bool) {
        adopt(owner)
        sections[path, default: Section()].expanded = !expanded
    }

    mutating func reconcileRoot(_ root: [GitHubMarkdownRow], owner: Owner) {
        adopt(owner)
        pruneMissing(root, beneath: [])
    }

    mutating func install(_ children: [GitHubMarkdownRow], for request: Request) {
        adopt(request.owner)
        pruneMissing(children, beneath: request.path)
        sections[request.path, default: Section()].rows = children
        sections[request.path, default: Section()].request = request
    }

    private mutating func adopt(_ owner: Owner) {
        if self.owner != owner {
            self.owner = owner
            sections.removeAll()
        }
    }

    private mutating func pruneMissing(_ rows: [GitHubMarkdownRow], beneath parent: Path) {
        let children = Set(rows.compactMap { row -> GitHubMarkdownRow.RowID? in
            if case .disclosure = row.block {
                return row.id
            }
            return nil
        })
        sections = sections.filter { path, _ in
            path.count <= parent.count || !path.starts(with: parent) || children.contains(path[parent.count])
        }
    }

    @concurrent
    nonisolated static func prepare(_ source: String, gitHub: GitHubMarkdown) async -> [GitHubMarkdownRow] {
        await MarkdownText.prepare([source], gitHub: gitHub)
        guard !Task.isCancelled else { return [] }
        return GitHubMarkdownRow.rows(source, splitLargeBlocks: true)
    }
}
