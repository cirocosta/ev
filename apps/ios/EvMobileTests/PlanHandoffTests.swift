@testable import ev
import EvKit
import Foundation
import Testing
import UIKit

/// Stands in for the server's command route for plan handoffs: records
/// each body sent and holds its answer until the test gives one.
@MainActor
private final class Handoffs {
    private(set) var bodies: [Data] = []
    private var waiting: [CheckedContinuation<Void, Error>] = []

    func submit(_ command: Command) async throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        try bodies.append(encoder.encode(command))
        try await withCheckedThrowingContinuation { waiting.append($0) }
    }

    func answer(_ error: Error? = nil) {
        let next = waiting.removeFirst()
        if let error {
            next.resume(throwing: error)
        } else {
            next.resume()
        }
    }

    func settle(posts count: Int) async {
        while bodies.count < count {
            await Task.yield()
        }
    }

    func id(_ i: Int) throws -> String {
        let object = try JSONSerialization.jsonObject(with: bodies[i]) as? [String: Any]
        return object?["id"] as? String ?? ""
    }
}

@MainActor
private func planning(_ handoffs: Handoffs) -> SessionModel {
    let client = EvClient(endpoint: Endpoint(baseURL: URL(string: "http://127.0.0.1:9")!, token: ""))
    let model = SessionModel(client: client, id: "s", info: nil, submit: handoffs.submit)
    model.receive(liveFrame())
    return model
}

private func plan(_ version: String, _ content: String) throws -> FileContent {
    let json = #"{"path":".ev.local/plans/s.md","content":"\#(content)","version":"\#(version)"}"#
    return try JSONDecoder().decode(FileContent.self, from: Data(json.utf8))
}

@MainActor
private func until(_ model: SessionModel, _ phase: PlanHandoff.Phase) async {
    while model.handoff?.phase != phase {
        await Task.yield()
    }
}

/// The server took the plan, its answer was lost and the journal is held:
/// what goes again, from a sheet reopened on a newer draft, is the same
/// body under the same id, and the handoff settles once (#1376).
@MainActor
@Test func aLostAnswerRetriesTheSameHandoff() async throws {
    let handoffs = Handoffs()
    let model = planning(handoffs)
    let first = Task { try await model.accept(plan: plan("v1", "# Plan")) }
    await handoffs.settle(posts: 1)
    #expect(model.handoff?.phase == .sending)
    handoffs.answer(URLError(.networkConnectionLost))
    try await first.value
    #expect(model.handoff?.phase == .unconfirmed)

    // the sheet closed and opened again, on a draft that moved on.
    let second = Task { try await model.accept(plan: plan("v2", "# Newer")) }
    await handoffs.settle(posts: 2)
    #expect(handoffs.bodies[0] == handoffs.bodies[1], "the same id, revision and text")
    handoffs.answer()
    try await second.value
    #expect(model.handoff?.phase == .settled)
    #expect(handoffs.bodies.count == 2)
}

/// The journal's record settles the handoff first; the answer that then
/// fails takes nothing back, and nothing is sent again.
@MainActor
@Test func theJournalSettlesAHandoffBeforeALateFailedAnswer() async throws {
    let handoffs = Handoffs()
    let model = planning(handoffs)
    let first = Task { try await model.accept(plan: plan("v1", "# Plan")) }
    await handoffs.settle(posts: 1)
    try model.receive(recordedInput(handoffs.id(0), seq: 2))
    #expect(model.handoff?.phase == .settled)
    handoffs.answer(URLError(.timedOut))
    try await first.value
    #expect(model.handoff?.phase == .settled)
    #expect(handoffs.bodies.count == 1)
}

/// The first send times out and the journal is held; the retry is refused
/// before the server looks for the input, as a 401 is. The handoff stays
/// unconfirmed under its id, the next try sends the same body, and the
/// journal's record of the first send settles it (#1422).
@MainActor
@Test func aRetryRefusedBeforeLookupKeepsTheHandoff() async throws {
    let handoffs = Handoffs()
    let model = planning(handoffs)
    var task = Task { try await model.accept(plan: plan("v1", "# Plan")) }
    await handoffs.settle(posts: 1)
    handoffs.answer(URLError(.timedOut))
    try await task.value
    task = Task { try await model.accept(plan: plan("v1", "# Plan")) }
    await handoffs.settle(posts: 2)
    handoffs.answer(EvError(status: 401, code: "unauthorized", message: "missing or wrong token"))
    try await task.value
    #expect(model.handoff?.phase == .unconfirmed)
    #expect(model.handoff?.refusal == "Missing or wrong token.")

    task = Task { try await model.accept(plan: plan("v2", "# Newer")) }
    await handoffs.settle(posts: 3)
    #expect(handoffs.bodies[2] == handoffs.bodies[0], "the same id, revision and text")
    try model.receive(recordedInput(handoffs.id(0), seq: 2))
    #expect(model.handoff?.phase == .settled)
    handoffs.answer(URLError(.timedOut))
    try await task.value
    #expect(model.handoff?.phase == .settled)
}

/// A request lost before the server recorded anything is admitted when it
/// goes again under its id; a stale revision is refused, appends nothing,
/// and the next review goes under a new id.
@MainActor
@Test func aLostRequestIsAdmittedOnRetryAndAStaleOneIsRefused() async throws {
    let handoffs = Handoffs()
    let model = planning(handoffs)
    var task = Task { try await model.accept(plan: plan("v1", "# Plan")) }
    await handoffs.settle(posts: 1)
    handoffs.answer(URLError(.cannotConnectToHost))
    try await task.value
    task = Task { try await model.accept(plan: plan("v1", "# Plan")) }
    await handoffs.settle(posts: 2)
    handoffs.answer()
    try await task.value
    #expect(model.handoff?.phase == .settled)
    #expect(try handoffs.id(0) == handoffs.id(1))

    task = Task { try await model.accept(plan: plan("v2", "# Next")) }
    await handoffs.settle(posts: 3)
    handoffs.answer(EvError(status: 409, code: "conflict", message: "the plan changed"))
    try await task.value
    #expect(model.handoff?.phase == .refused("The plan changed."))
    task = Task { try await model.accept(plan: plan("v3", "# Fresh")) }
    await handoffs.settle(posts: 4)
    #expect(try handoffs.id(3) != handoffs.id(2))
    handoffs.answer()
    try await task.value
    await until(model, .settled)
}

/// Code in a plan is never hyphenated: a wrapped `.unwrap()` read
/// `.un-wrap()` in a real plan review.
@MainActor
@Test func planCodeIsNotHyphenated() {
    let traits = UITraitCollection(preferredContentSizeCategory: .large)
    let code = PlanSelectableText(text: "call `stream.set_nonblocking(false).unwrap()`", style: .body, comment: nil)
        .attributed(compatibleWith: traits)
    // the text itself is untouched: a copy of the wrapped span is the token.
    #expect(code.string == "call stream.set_nonblocking(false).unwrap()")
    let at = (code.string as NSString).range(of: "unwrap").location
    #expect(code.attribute(PlanSelectableText.language, at: at, effectiveRange: nil) as? String == "zxx")
    #expect(code.attribute(PlanSelectableText.language, at: 0, effectiveRange: nil) == nil, "prose keeps its language")
}
