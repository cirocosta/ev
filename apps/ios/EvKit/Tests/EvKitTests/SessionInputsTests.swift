@testable import EvKit
import Foundation
import Testing

@Test(arguments: [
    (evAPIVersion, "session-inputs-v3", true),
    (evAPIVersion, "session-inputs-v2", false),
    (evAPIVersion - 1, "session-inputs-v3", false),
    (evAPIVersion + 1, "session-inputs-v3", false),
    (evAPIVersion, "", false),
])
func guardedCapabilityRequiresBothVersionAndExactName(api: Int, capability: String, supported: Bool) throws {
    let data = Data("{\"api\":\(api),\"capabilities\":[\"\(capability)\"]}".utf8)
    let info = try JSONDecoder().decode(ServerInfo.self, from: data)
    #expect(info.supportsSessionInputs == supported)
}

@Test func forkIncludesOptionalSourceIncarnation() async throws {
    let client = ServerStub.client { n, request in
        guard let body = try? JSONDecoder().decode(JSONValue.self, from: request.httpBody ?? bodyData(request)),
              case let .object(object) = body else { Issue.record("not an object"); return .init(status: 500) }
        #expect(object["expected_incarnation"] == (n == 0 ? nil : .string("source-life")))
        return .init(body: Data(#"{"id":"fork"}"#.utf8))
    }
    _ = try await client.fork("source", id: "fork", at: 3)
    _ = try await client.fork("source", id: "fork", at: 3, expectedIncarnation: "source-life")
}

@Test func guardedInputReceipt() async throws {
    let id = String(repeating: "a", count: 32)
    let client = ServerStub.client { _, request in
        guard let body = try? JSONDecoder().decode(JSONValue.self, from: request.httpBody ?? bodyData(request)),
              case let .object(object) = body else { Issue.record("not an object"); return .init(status: 500) }
        #expect(object["expected_incarnation"] == .string("life"))
        return .init(body: Data("{\"seq\":9,\"lineage\":\"l\",\"input\":{\"id\":\"\(id)\",\"seq\":7}}".utf8))
    }
    let receipt = try await client.commandReceipt(
        "s",
        .submitGuarded(id: id, text: "hi", mode: .queue, expectedIncarnation: "life")
    )
    #expect(receipt.seq == 9)
    #expect(receipt.input?.id == id)
    #expect(receipt.input?.seq == 7)
}

@Test func planSelectionGuardsTheQueueAlongsideLineage() throws {
    let id = String(repeating: "a", count: 32)
    var input: [String: JSONValue] = ["id": .string(id), "text": .string("hi"), "mode": .string("queue")]
    var expected: [String: JSONValue] = [
        "type": .string("input.submit_plan"), "lineage": .string("l"), "input": .object(input),
    ]
    #expect(try json(.submitPlan(id: id, text: "hi", mode: .queue, attachments: [], turn: nil, lineage: "l")) ==
        expected)
    input["expected_incarnation"] = .string("life")
    expected["input"] = .object(input)
    #expect(try json(.submitPlanGuarded(
        id: id, text: "hi", mode: .queue, attachments: [], turn: nil, lineage: "l", expectedIncarnation: "life"
    )) == expected)
    for selected in [true, false] {
        expected["expected_planning"] = .bool(selected)
        #expect(try json(.submitPlanGuarded(
            id: id, text: "hi", mode: .queue, attachments: [], turn: nil, lineage: "l",
            expectedIncarnation: "life", expectedPlanning: selected
        )) == expected)
    }
}

@Test func allNonblankInputsRequireCanonicalReceipts() async throws {
    let id = String(repeating: "a", count: 32)
    let client = ServerStub.client { n, _ in
        let bodies = [
            #"{"seq":1}"#,
            #"{"seq":1,"lineage":"l","input":{"id":"other","seq":1}}"#,
            #"{"seq":1,"lineage":"l","input":{"id":"%ID%","seq":1}}"#,
            #"{"seq":1}"#,
            #"{}"#,
        ]
        return .init(body: Data(bodies[n].replacingOccurrences(of: "%ID%", with: id).utf8))
    }
    let command = Command.submit(id: id, text: "hi", mode: .queue)
    await #expect(throws: EvError.self) { try await client.commandReceipt("s", command) }
    await #expect(throws: EvError.self) { try await client.commandReceipt("s", command) }
    #expect(try await client.commandReceipt("s", command).input?.id == id)
    let blank = Command.submit(id: String(repeating: "b", count: 32), text: " \n", mode: .queue)
    #expect(try await client.commandReceipt("s", blank).input == nil)
    await #expect(throws: EvError.self) { try await client.commandReceipt("s", blank) }
    #expect(ServerStub.requests(of: client).count == 5)
}

@Test func inputLookupValidatesIdentity() async throws {
    let id = String(repeating: "a", count: 32)
    let client = ServerStub.client { n, request in
        #expect(request.url?.path == "/v1/sessions/\(id)/inputs/\(id)")
        let returned = n == 0 ? id : String(repeating: "b", count: 32)
        return .init(
            body: Data(
                ("{\"id\":\"\(returned)\",\"seq\":2,\"lineage\":\"l\",\"incarnation\":\"life\","
                    + "\"status\":\"delivered\",\"resolved_seq\":3,\"turn\":\"t\"}").utf8
            )
        )
    }
    let input = try await client.input(id, id: id)
    #expect(input.status == .delivered)
    #expect(input.resolvedSeq == 3)
    #expect(input.turn == "t")
    await #expect(throws: EvError.self) { try await client.input(id, id: id) }
    await #expect(throws: EvError.self) { try await client.input(id, id: "../bad") }
    #expect(ServerStub.requests(of: client).count == 2)
}

@Test func sessionPageFiltersAndCursor() async throws {
    let client = ServerStub.client { n, request in
        #expect(request.url?.path == "/v1/session-page")
        let query = URLComponents(url: request.url!, resolvingAgainstBaseURL: false)!.queryItems ?? []
        if n == 0 {
            #expect(query.isEmpty)
        } else {
            #expect(query == [
                .init(name: "limit", value: "50"),
                .init(name: "status", value: "idle,running"),
                .init(name: "top_level", value: "true"),
                .init(name: "cursor", value: "a+/="),
            ])
        }
        return .init(body: Data(#"{"sessions":[{"id":"s","status":"idle"}],"next_cursor":"next"}"#.utf8))
    }
    let page = try await client.sessionPage()
    #expect(page.sessions.first?.id == "s")
    #expect(page.nextCursor == "next")
    _ = try await client.sessionPage(limit: 50, status: ["idle", "running"], topLevel: true, cursor: "a+/=")
    await #expect(throws: EvError.self) { try await client.sessionPage(limit: 0) }
    await #expect(throws: EvError.self) { try await client.sessionPage(limit: 101) }
    #expect(ServerStub.requests(of: client).count == 2)
}

func bodyData(_ request: URLRequest) -> Data {
    guard let stream = request.httpBodyStream else { return Data() }
    stream.open()
    defer { stream.close() }
    var data = Data()
    var buffer = [UInt8](repeating: 0, count: 1024)
    while stream.hasBytesAvailable {
        let count = stream.read(&buffer, maxLength: buffer.count)
        guard count > 0 else { break }
        data.append(buffer, count: count)
    }
    return data
}

@Test func consumedInputDecodesItsResolution() throws {
    let data = Data(#"{"id":"a","seq":2,"lineage":"l","status":"consumed","resolved_seq":3}"#.utf8)
    let input = try JSONDecoder().decode(SessionInput.self, from: data)
    #expect(input.status == .consumed)
    #expect(input.resolvedSeq == 3)
    #expect(input.turn == nil)
}

@Test(arguments: [
    #"{"id":"%ID%","seq":0,"lineage":"l","status":"queued"}"#,
    #"{"id":"%ID%","seq":2,"lineage":" ","status":"queued"}"#,
    #"{"id":"%ID%","seq":2,"lineage":"l","incarnation":"","status":"queued"}"#,
    #"{"id":"%ID%","seq":2,"lineage":"l","status":"queued","resolved_seq":3}"#,
    #"{"id":"%ID%","seq":2,"lineage":"l","status":"delivered"}"#,
    #"{"id":"%ID%","seq":2,"lineage":"l","status":"discarded","resolved_seq":2}"#,
    #"{"id":"%ID%","seq":2,"lineage":"l","status":"consumed","resolved_seq":1}"#,
])
func inputLookupRejectsInvalidState(body: String) async {
    let id = String(repeating: "a", count: 32)
    let client = ServerStub.client { _, _ in .init(body: Data(body.replacingOccurrences(of: "%ID%", with: id).utf8)) }
    await #expect(throws: EvError.self) { try await client.input(id, id: id) }
}

@Test(arguments: [
    #"{"seq":9}"#,
    #"{"seq":9,"lineage":"l","input":{"id":"other","seq":7}}"#,
    #"{"seq":9,"lineage":"l","input":{"id":"%ID%","seq":0}}"#,
    #"{"seq":6,"lineage":"l","input":{"id":"%ID%","seq":7}}"#,
    #"{"lineage":"l","input":{"id":"%ID%","seq":7}}"#,
    #"{"seq":9,"input":{"id":"%ID%","seq":7}}"#,
    #"{"seq":9,"lineage":" ","input":{"id":"%ID%","seq":7}}"#,
])
func guardedReceiptRejectsInvalidEvidence(body: String) async {
    let id = String(repeating: "a", count: 32)
    let client = ServerStub.client { _, _ in .init(body: Data(body.replacingOccurrences(of: "%ID%", with: id).utf8)) }
    await #expect(throws: EvError.self) {
        try await client.commandReceipt(
            "s",
            .submitGuarded(id: id, text: "hi", mode: .queue, expectedIncarnation: "life")
        )
    }
    #expect(ServerStub.requests(of: client).count == 1)
}

@Test func guardedPlanChecksLineageAndBlankInputCanBeNoOp() async throws {
    let id = String(repeating: "a", count: 32)
    let client = ServerStub.client { n, _ in
        let body = n < 2 ? "{\"seq\":9,\"lineage\":\"other\",\"input\":{\"id\":\"\(id)\",\"seq\":7}}" : #"{"seq":9}"#
        return .init(body: Data(body.utf8))
    }
    await #expect(throws: EvError.self) {
        try await client.commandReceipt(
            "s",
            .submitPlanGuarded(
                id: id,
                text: "hi",
                mode: .queue,
                attachments: [],
                turn: nil,
                lineage: "l",
                expectedIncarnation: "life"
            )
        )
    }
    await #expect(throws: EvError.self) {
        try await client.commandReceipt(
            "s",
            .submitPlan(id: id, text: "hi", mode: .queue, attachments: [], turn: nil, lineage: "l")
        )
    }
    #expect(try await client.commandReceipt(
        "s",
        .submitGuarded(id: id, text: " \n", mode: .queue, expectedIncarnation: "life")
    ).input == nil)
}

@Test(arguments: [
    #"{"sessions":[{"id":"1"},{"id":"2"}],"next_cursor":"next"}"#,
    #"{"sessions":[{"id":"1"}],"next_cursor":""}"#,
    #"{"sessions":[{"id":"1"}],"next_cursor":"old"}"#,
    #"{"sessions":[],"next_cursor":"next"}"#,
])
func sessionPageRejectsInvalidProgress(body: String) async {
    let client = ServerStub.client { _, _ in .init(body: Data(body.utf8)) }
    await #expect(throws: EvError.self) { try await client.sessionPage(limit: 1, cursor: "old") }
}

@Test func inputReceiptDistinguishesMissingFromNullAndModernOmission() async throws {
    let id = String(repeating: "a", count: 32)
    let client = ServerStub.client { n, _ in
        let bodies = [
            #"{"seq":9}"#,
            #"{"seq":9,"input":null}"#,
            #"{"seq":9,"lineage":"l"}"#,
            #"{"seq":9,"lineage":"other"}"#,
        ]
        return .init(body: Data(bodies[n].utf8))
    }
    let plain = Command.submit(id: id, text: "hi", mode: .queue)
    await #expect(throws: EvError.self) { try await client.commandReceipt("s", plain) }
    await #expect(throws: (any Error).self) { try await client.commandReceipt("s", plain) }
    await #expect(throws: EvError.self) { try await client.commandReceipt("s", plain) }
    await #expect(throws: EvError.self) {
        try await client.commandReceipt(
            "s",
            .submitPlan(id: id, text: "hi", mode: .queue, attachments: [], turn: nil, lineage: "l")
        )
    }
}

@Test func guardedImplementationEncodesThePinnedLife() throws {
    let command = Command.implementPlanGuarded(id: "a", version: "v", content: "plan", expectedIncarnation: "life")
    let encoded = try json(command)
    #expect(encoded["type"] == .string("input.submit"))
    #expect(encoded["expected_incarnation"] == .string("life"))
    #expect(encoded["implementation"] == .object([
        "version": .string("v"),
        "content": .string("plan"),
        "goal": .bool(true),
    ]))
}

@Test(arguments: [false, true])
func guardedInputsNeverAutomaticallyClaim(takeControl: Bool) async {
    let commands: [Command] = [
        .submitGuarded(id: "a", text: "hi", mode: .queue, expectedIncarnation: "life", takeControl: takeControl),
        .submitPlanGuarded(
            id: "a",
            text: "hi",
            mode: .queue,
            attachments: [],
            turn: nil,
            lineage: "l",
            expectedIncarnation: "life",
            takeControl: takeControl
        ),
        .revisePlanGuarded(id: "a", revision: "shown", text: "feedback", expectedIncarnation: "life"),
        .implementPlanGuarded(id: "a", version: "v", content: "plan", expectedIncarnation: "life"),
    ]
    for command in commands {
        let client = ServerStub.client { _, _ in .init(status: 409, body: Data(#"{"code":"not_controller"}"#.utf8)) }
        await #expect(throws: EvError.self) { try await client.commandReceiptClaiming("s", command) }
        #expect(ServerStub.requests(of: client).count == 1)
    }
}

@Test func guardedTakeoverPreservesInputAndPlanFields() throws {
    func absent(_ command: Command?) -> Bool {
        if case nil = command {
            true
        } else {
            false
        }
    }
    let photo = Attachment(ref: "blob", name: "photo", mime: "image/png")
    let queue = Command.submitGuarded(
        id: "id", text: "hello", mode: .queue, attachments: [photo], expectedIncarnation: "life"
    )
    let taking = try #require(queue.takingControl)
    var expected = try json(queue)
    #expect(expected["take_control"] == nil)
    expected["take_control"] = .bool(true)
    #expect(try json(taking) == expected)
    #expect(absent(taking.takingControl))

    let plan = Command.submitPlanGuarded(
        id: "id", text: "hello", mode: .steer, attachments: [photo], turn: "turn",
        lineage: "lineage", expectedIncarnation: "life", expectedPlanning: false
    )
    let takingPlan = try #require(plan.takingControl)
    var planExpected = try json(plan)
    guard case var .object(input) = planExpected["input"] else { Issue.record("missing input"); return }
    input["take_control"] = .bool(true)
    planExpected["input"] = .object(input)
    #expect(planExpected["take_control"] == nil)
    #expect(try json(takingPlan) == planExpected)
    #expect(absent(takingPlan.takingControl))

    #expect(absent(Command.submitGuarded(id: "id", text: "x", mode: .steer, expectedIncarnation: "life").takingControl))
    #expect(absent(
        Command.submitGuarded(id: "id", text: "x", mode: .steer, turn: " ", expectedIncarnation: "life")
            .takingControl
    ))
    #expect(absent(Command.submitGuarded(id: "id", text: "x", mode: .queue, expectedIncarnation: " ").takingControl))
}

@Test func usageReadsCacheWriteTokensAndDefaults() throws {
    let decoder = JSONDecoder()
    #expect(try decoder.decode(Usage.self, from: Data(#"{"cache_write_tokens":42}"#.utf8)).cacheWriteTokens == 42)
    #expect(try decoder.decode(Usage.self, from: Data(#"{}"#.utf8)).cacheWriteTokens == 0)
}

@Test func guardedSetupClaimsOnlyTheSameIncarnation() async throws {
    let client = ServerStub.client { n, _ in
        if n == 0 {
            return .init(status: 409, body: Data(#"{"code":"not_controller"}"#.utf8))
        }
        return .init(body: Data(#"{"seq":1}"#.utf8))
    }
    _ = try await client.commandReceiptClaiming("s", .setPlanning(true, expectedIncarnation: "life"))
    let requests = ServerStub.requests(of: client)
    #expect(requests.count == 3)
    let body = try JSONDecoder().decode(JSONValue.self, from: requests[1].httpBody ?? bodyData(requests[1]))
    #expect(body == .object(["type": .string("control.claim"), "expected_incarnation": .string("life")]))
}

@Test func witnessedGoalsTakeControlOnlyWithTheSameCommand() async throws {
    let expect = GoalExpectation(Goal(plan: "original", id: "old"))
    let commands: [Command] = [
        .setGoal(id: "new", objective: "next", expectedIncarnation: "life", expect: expect),
        .goalActionGuarded(.pause, expectedIncarnation: "life", expect: expect),
        .goalActionGuarded(.resume, expectedIncarnation: "life", expect: expect),
        .goalActionGuarded(.clear, expectedIncarnation: "life", expect: expect),
    ]
    for command in commands {
        let client = ServerStub.client { n, _ in
            n == 0 ? .init(status: 409, body: Data(#"{"code":"not_controller"}"#.utf8))
                : .init(body: Data(#"{"seq":1}"#.utf8))
        }
        _ = try await client.commandReceiptClaiming("s", command)
        let requests = ServerStub.requests(of: client)
        try #require(requests.count == 2)
        var original = try JSONDecoder().decode(
            [String: JSONValue].self, from: requests[0].httpBody ?? bodyData(requests[0])
        )
        let retry = try JSONDecoder().decode(
            [String: JSONValue].self, from: requests[1].httpBody ?? bodyData(requests[1])
        )
        #expect(original["take_control"] == nil)
        original["take_control"] = .bool(true)
        #expect(retry == original)
    }
}

@Test func witnessedGoalsNeverClaimAfterAmbiguousOrMalformedRefusal() async {
    let expect = GoalExpectation(nil)
    let malformed = GoalExpectation(Goal(plan: "", id: ""))
    let commands: [(Command, Int)] = [
        (.setGoal(id: "g", objective: "work", expectedIncarnation: nil, expect: expect), 409),
        (.setGoal(id: "g", objective: "work", expectedIncarnation: " ", expect: expect), 409),
        (.goalActionGuarded(.clear, expectedIncarnation: "life", expect: malformed), 409),
        (.goalActionGuarded(.clear, expectedIncarnation: "life", expect: GoalExpectation(nil)), 409),
        (.goalActionGuarded(.clear, expectedIncarnation: "life", expect: expect, takeControl: true), 409),
        (.goalActionGuarded(.clear, expectedIncarnation: "life", expect: expect), 502),
    ]
    for (command, status) in commands {
        let client = ServerStub.client { _, _ in
            .init(status: status, body: Data(#"{"code":"not_controller"}"#.utf8))
        }
        await #expect(throws: EvError.self) { try await client.commandReceiptClaiming("s", command) }
        #expect(ServerStub.requests(of: client).count == 1)
    }
}
