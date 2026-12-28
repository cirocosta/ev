@testable import AssistantKit
import EvKit
import Foundation
import Testing

extension SampleChapter {
    func view(_ events: [String] = []) throws -> Conversation {
        var journal = try journal()
        let bytes = line(([start] + events + [live]).joined(separator: "\n"))
        let view = try journal.receive(lineage: log, bytes: bytes)
        return try #require(view)
    }
}

private func object(_ body: Data) throws -> [String: Any] {
    try #require(JSONSerialization.jsonObject(with: body) as? [String: Any])
}

@Test func `a takeover needs a separate explicit send after refusal`() async throws {
    let sample = SampleChapter()
    let input = try Submission(sample.view(), text: "Which release?")
    let reply = #"{"input":{"id":"\#(input.id)","seq":2},"seq":6,"lineage":"\#(sample.log)"}"#
    let script = ScriptedHTTP(on: sample.domain, [
        .failure(.refused(status: 409, code: "not_controller", reason: nil, message: "In use")),
        .success(Data(reply.utf8)),
    ])
    let client = Daemon(http: script)
    #expect(await client.submit(input) == .needsControl)
    #expect(await script.calls == ["POST /v1/sessions/\(sample.id)/commands"])
    #expect(await client.submit(input, takeControl: true) == .accepted)
    let bodies = await script.bodies
    #expect(bodies.count == 2)
    for (i, body) in bodies.enumerated() {
        let fields = try object(body)
        #expect(fields["type"] as? String == "input.submit_plan")
        #expect(fields["lineage"] as? String == sample.log)
        #expect(fields["expected_planning"] as? Bool == false)
        let queued = try #require(fields["input"] as? [String: Any])
        #expect(queued["expected_incarnation"] as? String == sample.life)
        #expect(queued["id"] as? String == input.id)
        #expect(queued["mode"] as? String == "queue")
        #expect(queued["text"] as? String == input.text)
        #expect(queued["take_control"] as? Bool == (i == 1 ? true : nil))
    }
}

@Test func `only the original receipt confirms delivery`() async throws {
    let sample = SampleChapter()
    let input = try Submission(sample.view(), text: "What's the status?")
    let id = input.id
    let log = sample.log
    for invalid in [
        "",
        #"{"seq":3}"#,
        #"{"seq":3,"input":{"id":"\#(id)","seq":1}}"#,
        #"{"seq":3,"lineage":"\#(log)","input":{"id":"other","seq":1}}"#,
        #"{"seq":3,"lineage":"\#(log)","input":{"id":"\#(id)","seq":4}}"#,
        #"{"seq":3,"lineage":"\#(log)","input":{"id":"\#(id)","seq":0}}"#,
        #"{"seq":3,"lineage":"other","input":{"id":"\#(id)","seq":3}}"#,
    ] {
        let script = ScriptedHTTP(on: sample.domain, [.success(Data(invalid.utf8))])
        #expect(await Daemon(http: script).submit(input) == .uncertain)
        #expect(await script.calls.count == 1)
    }
    let wrongHost = ScriptedHTTP(on: SampleChapter().domain)
    guard case .refused = await Daemon(http: wrongHost).submit(input) else {
        Issue.record("changed server")
        return
    }
    #expect(await wrongHost.calls.isEmpty)
}

@Test func `after a lost reply only check the original input`() async throws {
    let sample = SampleChapter()
    let input = try Submission(sample.view(), text: "When?")
    let status = """
    {"id":"\(input.id)","incarnation":"\(sample.life)","lineage":"\(newID())",
     "seq":2,"status":"delivered","resolved_seq":4,"turn":"\(input.id)"}
    """
    let script = ScriptedHTTP(on: sample.domain, [
        .failure(.unavailable("Lost reply")),
        .success(Data(status.replacingOccurrences(of: sample.life, with: newID()).utf8)),
        .success(Data(status.replacingOccurrences(of: input.id, with: newID()).utf8)),
        .success(Data(status.utf8)),
    ])
    let client = Daemon(http: script)
    #expect(await client.submit(input) == .uncertain)
    for _ in 0 ..< 2 {
        await #expect(throws: DaemonError.self) { try await client.status(of: input) }
    }
    #expect(try await client.status(of: input) == .delivered)
    let path = "/v1/sessions/\(sample.id)"
    let lookup = "GET \(path)/inputs/\(input.id)"
    #expect(await script.calls == ["POST \(path)/commands", lookup, lookup, lookup])
}

@Test func `actions name the turn and the session that showed the question`() async throws {
    let sample = SampleChapter()
    let receipt = Data(#"{"seq":8}"#.utf8)
    let script = ScriptedHTTP(on: sample.domain, Array(repeating: .success(receipt), count: 3))
    let daemon = Daemon(http: script)
    let idle = try sample.view()
    await #expect(throws: DaemonError.self) { try await daemon.stop(idle) }
    await #expect(throws: DaemonError.self) { try await daemon.answer(idle, replies: nil) }
    #expect(await script.calls.isEmpty)
    let view = try sample.view([
        #"{"seq":2,"type":"turn.start","turn_start":{"id":"active"}}"#,
        #"{"seq":3,"type":"question","question":{"id":"q","questions":[{"question":"Which?"}]}}"#,
    ])
    #expect(throws: DaemonError.self) { try Submission(view, text: "This one") }
    try await daemon.stop(view)
    try await daemon.answer(view, replies: [Reply(text: "This one")])
    try await daemon.answer(view, replies: nil)
    let bodies = try await script.bodies.map(object)
    try #require(bodies.count == 3)
    let stop = bodies[0]
    #expect(stop["type"] as? String == "turn.interrupt")
    #expect(stop["expect"] as? [String: String] == ["turn": "active"])
    #expect(stop["expected_incarnation"] as? String == sample.life)
    for answer in bodies.dropFirst() {
        #expect(answer["type"] as? String == "question.answer")
        #expect(answer["question"] as? String == "q")
        #expect(answer["guard"] as? [String: String] == ["turn": "active", "expected_incarnation": sample.life])
        #expect(answer["take_control"] == nil)
    }
    #expect(bodies[1]["answers"] as? [[String: String]] == [["text": "This one"]])
    #expect(bodies[2]["reason"] as? String == "The user declined to answer.")
    #expect(bodies[2]["answers"] == nil)
}

@Test func `taking control never answers a pending question`() async throws {
    let s = SampleChapter()
    let view = try s.view([
        #"{"seq":2,"type":"turn.start","turn_start":{"id":"active"}}"#,
        #"{"seq":3,"type":"question","question":{"id":"q","questions":[{"question":"Which?"}]}}"#,
    ])
    let held = DaemonError.refused(status: 409, code: "not_controller", reason: nil, message: "Held")
    let receipt = Data(#"{"seq":3}"#.utf8)
    let script = ScriptedHTTP(on: s.domain, [.failure(held), .success(receipt), .success(receipt)])
    let daemon = Daemon(http: script)
    let reply = [Reply(text: "Yes")]
    await #expect(throws: held) { try await daemon.answer(view, replies: reply) }
    #expect(await script.calls.count == 1)
    try await daemon.claim(view.target)
    let claims = try await script.bodies.map(object)
    try #require(claims.count == 2)
    #expect(claims[1] as? [String: String] == ["type": "control.claim", "expected_incarnation": s.life])
    try await daemon.answer(view, replies: reply)
    let after = try await script.bodies.map(object)
    try #require(after.count == 3)
    #expect(after[2]["guard"] as? [String: String] == ["turn": "active", "expected_incarnation": s.life])
    #expect(after[2]["take_control"] == nil)
}

@Test func `quit releases only the chapters this client still controls`() async throws {
    let s = SampleChapter()
    let first = try s.view().target
    let other = try Target(domain: s.domain, chapter: SampleChapter().chapter())
    let receipt = Data(#"{"seq":3}"#.utf8)
    let script = ScriptedHTTP(on: s.domain, Array(repeating: .success(receipt), count: 4))
    let daemon = Daemon(http: script)
    await daemon.releaseControls()
    #expect(await script.calls.isEmpty)
    try await daemon.claim(first)
    try await daemon.claim(other)
    try await daemon.release(first)
    let copy = daemon
    await copy.releaseControls()
    await daemon.releaseControls()
    let calls = await script.calls
    try #require(calls.count == 4)
    #expect(calls.last == "POST \(other.path)/commands")
    let command = try await object(script.bodies[3])
    #expect(command as? [String: String] == ["type": "control.release", "expected_incarnation": other.incarnation])
}
