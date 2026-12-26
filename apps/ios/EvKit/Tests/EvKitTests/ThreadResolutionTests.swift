@testable import EvKit
import Foundation
import Testing

struct ThreadResolutionTests {
    private func thread(_ fields: String) throws -> GitHub.Thread {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(GitHub.Thread.self, from: Data("""
        {"id":3123456789,"outdated":false,"comments":[]\(fields)}
        """.utf8))
    }

    @Test func olderAndMalformedTargetsPreserveReplyIdentity() throws {
        for fields in ["", ",\"resolution_target\":42", ",\"resolution_target\":{\"thread_id\":\"node\"}"] {
            let row = try thread(fields)
            #expect(row.id == 3_123_456_789)
            #expect(row.resolutionTarget == nil)
        }
    }

    @Test func onlyThePermittedDirectionIsOffered() throws {
        let row = try thread("""
        ,"resolved":false,"resolution_target":{"thread_id":"node",
        "viewer_can_resolve":true,"viewer_can_unresolve":false}
        """)
        let target = try #require(row.resolutionTarget)
        #expect(target.desiredState(from: row.resolved, root: row.id) == true)
        #expect(target.desiredState(from: true, root: row.id) == nil)
        #expect(target.desiredState(from: nil, root: row.id) == nil)
        #expect(target.desiredState(from: false, root: 0) == nil)
        #expect(target.desiredState(from: false, root: -1) == nil)
    }

    @Test func invalidNodeIDsFailClosed() throws {
        for id in ["", "  \u{00a0}\u{2003}", "node\u{0000}", "node\u{0085}", String(repeating: "é", count: 513)] {
            let json = try JSONEncoder().encode(id)
            let node = try #require(String(validating: json, as: UTF8.self))
            let row = try thread("""
            ,"resolution_target":{"thread_id":\(node),
            "viewer_can_resolve":true,"viewer_can_unresolve":true}
            """)
            #expect(row.resolutionTarget == nil)
            #expect(row.id == 3_123_456_789)
        }
    }

    @Test func reopenEncodesExplicitFalseAndKeepsNumericRoot() throws {
        let row = try thread("""
        ,"resolved":true,"resolution_target":{"thread_id":"node","viewer_can_resolve":false,"viewer_can_unresolve":true}
        """)
        let target = try #require(row.resolutionTarget)
        let desired = try #require(target.desiredState(from: row.resolved, root: row.id) as Bool?)
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        let operation = GitHub.Operation.setResolution(number: 42, root: row.id, target: target, resolved: desired)
        let body = try #require(JSONSerialization.jsonObject(with: encoder.encode(operation)) as? [String: Any])
        #expect(body["kind"] as? String == "review_thread.set_resolution")
        #expect(body["number"] as? Int == 42)
        #expect(body["comment_id"] as? Int == row.id)
        #expect(body["thread_id"] as? String == "node")
        #expect(body["resolved"] as? Bool == false)
        var reply = GitHub.Operation(kind: "review_comment.reply")
        reply.commentId = row.id
        let replyBody = try #require(JSONSerialization.jsonObject(with: encoder.encode(reply)) as? [String: Any])
        #expect(replyBody["comment_id"] as? Int == row.id)
        #expect(replyBody["thread_id"] == nil)
    }
}
