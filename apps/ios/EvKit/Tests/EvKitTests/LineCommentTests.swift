@testable import EvKit
import Foundation
import Testing

struct LineCommentTests {
    @Test func aLineCommentEncodesItsAnchor() throws {
        var o = GitHub.Operation(id: "op1", kind: "review_comment.create")
        o.number = 7
        o.body = "Should this default to the error line?"
        o.path = "apps/ios/EvMobile/GitHub/CheckPages.swift"
        o.side = "RIGHT"
        o.line = 174
        o.commitId = String(repeating: "a", count: 40)
        let json = try #require(try JSONSerialization.jsonObject(with: GitHub.encoder.encode(o)) as? [String: Any])
        #expect(json["kind"] as? String == "review_comment.create")
        #expect(json["path"] as? String == "apps/ios/EvMobile/GitHub/CheckPages.swift")
        #expect(json["side"] as? String == "RIGHT" && json["line"] as? Int == 174)
        #expect((json["commit_id"] as? String)?.count == 40)
    }

    @Test func aDraftKeptBeforeAnchorsStillDecodes() throws {
        let old = #"{"server":"http://a.test:7448","repository":"o/r","purpose":"comment","kind":"pull","number":3}"#
        let target = try JSONDecoder().decode(GitHub.DraftTarget.self, from: Data(old.utf8))
        #expect(target.anchor == nil && target.purpose == "comment")
    }

    @Test func eachLineKeepsItsOwnDraft() throws {
        let server = try #require(URL(string: "http://a.test:7448"))
        let repo = GitHub.Repository(owner: "o", name: "r")
        func target(_ line: Int) -> GitHub.DraftTarget {
            GitHub.DraftTarget(
                server: server, repository: repo, purpose: "line-comment", kind: .pull, number: 3,
                anchor: GitHub.Anchor(path: "a.swift", side: "RIGHT", line: line, commit: "h")
            )
        }
        #expect(target(10) != target(11))
    }
}
