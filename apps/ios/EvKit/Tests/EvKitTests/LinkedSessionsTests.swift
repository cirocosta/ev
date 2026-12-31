@testable import EvKit
import Foundation
import Testing

private let child = String(repeating: "a", count: 32)
private let parent = String(repeating: "b", count: 32)
private let life = String(repeating: "c", count: 32)
private let lineage = String(repeating: "d", count: 32)

private func record(_ seq: UInt64, _ payload: String) throws -> Event {
    try JSONDecoder().decode(Event.self, from: Data("""
    {"seq":\(seq),"type":"delegation","delegation":\(payload)}
    """.utf8))
}

@Test(arguments: ["done", "error", "interrupted"])
func durableLinkedMembershipIsIndependentOfFeedAndNeverReopensFinished(terminalStatus: String) throws {
    var transcript = Transcript()
    let start = #"{"action":"start","child":"\#(child)","call":"c","machine":"","task":"Check","status":"starting"}"#
    #expect(try transcript.apply(record(1, start)).isEmpty)
    #expect(transcript.items.isEmpty && transcript.touched == nil)
    #expect(transcript.linked.rows.count == 1)
    #expect(transcript.linked.rows[0].local)
    #expect(!transcript.linked.rows[0].finished)
    #expect(transcript.linked.revision == 1)

    let move = #"{"action":"update","child":"\#(child)","machine":"other","status":"future_value"}"#
    #expect(try transcript.apply(record(1, move)).isEmpty) // duplicate seq
    #expect(transcript.linked.rows[0].machine == "")
    #expect(try transcript.apply(record(2, move)).isEmpty)
    #expect(transcript.linked.rows[0].machine == "other")
    #expect(!transcript.linked.rows[0].finished)
    #expect(try transcript.apply(record(3, #"{"action":"pause"}"#)).isEmpty)
    #expect(transcript.linked.revision == 2)
    let terminal = #"{"action":"update","child":"\#(child)","status":"\#(terminalStatus)"}"#
    #expect(try transcript.apply(record(4, terminal)).isEmpty)
    #expect(transcript.linked.rows[0].finished)
    #expect(try transcript.apply(record(5, move)).isEmpty)
    #expect(transcript.linked.revision == 4)
    #expect(transcript.linked.rows[0].status == terminalStatus)
    #expect(Transcript().linked.rows.isEmpty)
}

@Test func linkedRowsKeepStartOrderAndPriorSnapshots() throws {
    var transcript = Transcript()
    let second = String(repeating: "2", count: 32)
    let third = String(repeating: "3", count: 32)
    func send(_ seq: UInt64, _ action: String, _ id: String, _ status: String) throws {
        let body = #"{"action":"\#(action)","call":"c","child":"\#(id)","status":"\#(status)"}"#
        try transcript.apply(record(seq, body))
    }

    try send(1, "start", child, "done")
    #expect(!transcript.linked.hasUnfinished)
    try send(2, "start", second, "starting")
    try send(3, "start", third, "running")
    let before = transcript.linked.rows
    try send(4, "start", second, "running")
    #expect(transcript.linked.revision == 3)
    try send(5, "update", third, "error")
    try send(6, "update", third, "done")
    #expect(transcript.linked.revision == 5)
    #expect(transcript.linked.hasUnfinished)
    try send(7, "update", second, "interrupted")
    #expect(!transcript.linked.hasUnfinished)
    #expect(transcript.linked.rows.map(\.id) == [child, second, third])
    #expect(transcript.linked.rows.map(\.status) == ["done", "interrupted", "error"])
    #expect(before.map(\.status) == ["done", "starting", "running"])
}

@Test func linkedReceiptMustEchoTheWholeOrderedSelection() throws {
    let other = String(repeating: "e", count: 32)
    let request = try #require(LinkedStatusRequest(
        parent: parent,
        incarnation: life,
        lineage: lineage,
        children: [child, other]
    ))
    let data = Data(
        #"""
        {"parent":"\#(parent)","incarnation":"\#(life)","lineage":"\#(lineage)",
         "children":[{"session":"\#(child)","status":"waiting_question"},{"session":"\#(other)","status":"unknown"}]}
        """#.utf8
    )
    let response = try JSONDecoder().decode(LinkedStatusResponse.self, from: data)
    #expect(response.matches(request))
    #expect(response.children[0].status == .question)
    let reverse = try #require(LinkedStatusRequest(
        parent: parent,
        incarnation: life,
        lineage: lineage,
        children: [other, child]
    ))
    #expect(!response.matches(reverse))
    #expect(LinkedStatusRequest(parent: parent, incarnation: life, lineage: lineage, children: [child, child]) == nil)
    #expect(LinkedStatusRequest(parent: parent, incarnation: "", lineage: lineage, children: [child]) == nil)
    #expect(LinkedStatusRequest(
        parent: parent,
        incarnation: life,
        lineage: lineage,
        children: (0 ..< 21).map { String(format: "%032x", $0) }
    ) == nil)
}

@Test func canonicalParentFieldsAreNotGuessedFromLegacyID() throws {
    let canonical = try JSONDecoder().decode(
        SessionInfo.Parent.self,
        from: Data(#"{"session":"p","call":"c","machine":""}"#.utf8)
    )
    #expect(canonical.id == "p" && canonical.session == "p" && canonical.call == "c" && canonical.machine == "")
    let legacy = try JSONDecoder().decode(SessionInfo.Parent.self, from: Data(#"{"id":"p"}"#.utf8))
    #expect(legacy.id == "p" && legacy.session == nil && legacy.call == nil && legacy.machine == nil)
}

@Test func linkedStatusUsesOnlyThePassiveScopedRouteAndRejectsWrongReceipts() async throws {
    let request = try #require(LinkedStatusRequest(
        parent: parent,
        incarnation: life,
        lineage: lineage,
        children: [child]
    ))
    let good = Data(
        #"""
        {"parent":"\#(parent)","incarnation":"\#(life)","lineage":"\#(lineage)",
         "children":[{"session":"\#(child)","status":"observed_running"}]}
        """#.utf8
    )
    let wrong = Data(
        #"""
        {"parent":"\#(parent)","incarnation":"other","lineage":"\#(lineage)",
         "children":[{"session":"\#(child)","status":"observed_running"}]}
        """#.utf8
    )
    let client = ServerStub.client { n, _ in
        switch n {
        case 0: .init(body: good)
        case 1: .init(body: wrong)
        default: .init(status: 404)
        }
    }
    #expect(try await client.linkedStatus(request).children[0].status == .running)
    do {
        _ = try await client.linkedStatus(request)
        Issue.record("wrong echo was admitted")
    } catch let error as EvError {
        #expect(error.code == "invalid_result")
    }
    do {
        _ = try await client.linkedStatus(request)
        Issue.record("missing endpoint was admitted")
    } catch let error as EvError {
        #expect(error.status == 404)
    }
    let requests = ServerStub.requests(of: client)
    #expect(requests.count == 3)
    for asked in requests {
        #expect(asked.httpMethod == "GET")
        #expect(asked.url?.path() == "/v1/sessions/\(parent)/incarnations/\(life)/linked-status")
        let query = try URLComponents(url: #require(asked.url), resolvingAgainstBaseURL: false)?.queryItems
        #expect(query == [.init(name: "lineage", value: lineage), .init(name: "children", value: child)])
        #expect(asked.cachePolicy == .reloadIgnoringLocalCacheData)
    }
}

@Test(arguments: [30000, 300_000])
func linkedProjectionDoesNotWalkUnrelatedReplay(count: Int) throws {
    let unrelated = try JSONDecoder().decode(Event.self, from: Data(#"{"seq":0,"type":"unrelated"}"#.utf8))
    for linked in [false, true] {
        var transcript = Transcript()
        if linked {
            let start = #"{"action":"start","child":"\#(child)","call":"c","machine":"","status":"starting"}"#
            try transcript.apply(record(1, start))
        }
        let revision = transcript.linked.revision
        let start = ContinuousClock.now
        for seq in 2 ... count + 1 {
            var event = unrelated
            event.seq = UInt64(seq)
            _ = transcript.apply(event)
        }
        print("linked_replay count=\(count) membership=\(linked) elapsed=\(ContinuousClock.now - start)")
        #expect(transcript.linked.revision == revision)
        #expect(transcript.linked.rows.count == (linked ? 1 : 0))
        #expect(transcript.items.isEmpty)
    }
}
