@testable import ev
@testable import EvKit
import Foundation
import Testing

/// The first create was admitted but its HTTP reply was replaced by a
/// gateway error. Automatic routing would send the retry elsewhere.
@MainActor @Test(arguments: ["", "upstream_timeout"])
func aGatewayErrorKeepsTheAdmittedStart(code: String) async throws {
    let a = try #require(URL(string: "http://a.test"))
    let b = try #require(URL(string: "http://b.test"))
    var first = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: a)
    let error = EvError(status: 408, code: code, message: "gateway timeout")
    let finished = await first.settle(after: error) { _ in Issue.record("a gateway error is ambiguous") }
    let retry = Attempt.next(after: finished ? nil : first, place: .ownFolder, project: nil, chosen: nil, target: b)
    #expect(retry.id == first.id)
    #expect(retry.machine == first.machine)
}

/// A preparation error frame can describe failure on either side of the
/// durable session header. Only an authoritative absence allows a new key.
@MainActor @Test(arguments: ["exists", "absent", "gateway404", "offline"])
func aRepositoryRefusalChecksTheOriginalSession(lookup: String) async throws {
    let target = try #require(URL(string: "http://a.test"))
    let place = Workplace.repositories([EvClient.Repository(url: "https://example.test/ev", branch: "main")])
    var first = Attempt.next(after: nil, place: place, project: nil, chosen: nil, target: target)
    let admittedID = first.id
    let refusal = EvError(status: 409, code: "conflict", message: "preparation failed")
    var reads: [String] = []
    let finished = await first.settle(after: refusal) { id in
        reads.append(id)
        if lookup == "absent" {
            throw EvError(status: 404, code: "not_found", message: "no such session")
        }
        if lookup == "gateway404" {
            throw EvError(status: 404, code: "", message: "gateway")
        }
        if lookup == "offline" {
            throw URLError(.networkConnectionLost)
        }
    }
    let retry = Attempt.next(after: finished ? nil : first, place: place, project: nil, chosen: nil, target: target)
    #expect(reads == [admittedID])
    #expect((retry.id == admittedID) == (lookup != "absent"))
}

/// Both instances are built from one Started destination, which carries
/// the id the start kept its message under. A follow of either submits
/// the staged Outgoing with exactly that ID and text.
@MainActor @Test func rebuildingAStartedDestinationKeepsItsFirstInput() throws {
    let client = try EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://a.test")), token: ""))
    let ref = SessionRef(server: client.endpoint.baseURL, id: EvID.make())
    let route = Started(ref: ref, message: "one prompt", input: EvID.make())
    let first = SessionModel(client: client, id: ref.id, info: nil, first: route.message, firstID: route.input)
    let rebuilt = SessionModel(client: client, id: ref.id, info: nil, first: route.message, firstID: route.input)
    let old = try #require(first.outgoing.first)
    let next = try #require(rebuilt.outgoing.first)
    #expect(next.id == old.id && old.id == route.input)
    #expect(next.text == old.text)
}
