@testable import EvKit
import Foundation
import Testing

private let story = #"""
{"key":"APP-12","summary":"Pay with a saved card","status":{"name":"In Review","category":"indeterminate"},
 "type":{"name":"Story","subtask":false,"hierarchy_level":0},"priority":"High",
 "updated":"2026-11-23T10:00:00.123Z","parent":{"key":"APP-1","summary":"Checkout","type":{"name":"Epic"}},
 "url":"https://acme.atlassian.net/browse/APP-12"}
"""#

struct JiraTests {
    @Test func aPageDecodesItsRowsAndCursor() throws {
        let page = try Jira.decoder.decode(
            Jira.Page.self,
            from: Data(#"{"items":[\#(story)],"next_cursor":"n2"}"#.utf8)
        )
        #expect(page.cursor == "n2")
        let item = try #require(page.items.first)
        #expect(item.key == "APP-12" && item.status.category == "indeterminate")
        #expect(item.parent?.key == "APP-1" && item.parent?.type?.name == "Epic")
        #expect(item.updated != nil)
    }

    @Test func anEpicDecodesWithItsChildren() throws {
        let epic = #"""
        {"key":"APP-1","summary":"Checkout","status":{"name":"In Progress","category":"indeterminate"},
         "type":{"name":"Epic","subtask":false,"hierarchy_level":1},"description":"## Goal\n- one",
         "assignee":{"account_id":"a1","display_name":"Ciro"},"reporter":null,"labels":["q4"],
         "created":"2026-10-01T09:00:00Z","children":[\#(story)],"children_truncated":true}
        """#
        let issue = try Jira.decoder.decode(Jira.Issue.self, from: Data(epic.utf8))
        #expect(issue.item.type.hierarchyLevel == 1)
        #expect(issue.description == "## Goal\n- one" && issue.labels == ["q4"])
        #expect(issue.children.map(\.key) == ["APP-12"])
        #expect(issue.assignee?.displayName == "Ciro" && issue.reporter == nil && issue.childrenTruncated)
        #expect(issue.item.parent == nil)
    }

    @Test func aMissingDescriptionAndChildrenAreEmpty() throws {
        let issue = try Jira.decoder.decode(Jira.Issue.self, from: Data(story.utf8))
        #expect(issue.description == nil && issue.children.isEmpty && issue.labels.isEmpty)
    }

    @Test func sectionsFollowHowWorkMoves() {
        func item(_ key: String, _ category: String) -> Jira.Item {
            Jira.Item(
                key: key,
                summary: key,
                status: .init(name: category, category: category),
                type: .init(name: "Task")
            )
        }
        let sections = Jira.sections([
            item("A", "done"),
            item("B", "new"),
            item("C", "indeterminate"),
            item("D", "new"),
        ])
        #expect(sections.map(\.category) == ["indeterminate", "new", "done"])
        #expect(sections[1].items.map(\.key) == ["B", "D"], "the server's order stays within a section")
    }
}
