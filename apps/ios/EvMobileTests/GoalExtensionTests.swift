@testable import ev
import EvKit
import Foundation
import Testing

private let eligible = #"{"goal_id":"g1","revision":41,"objective":"Run tests","turn_limit":8,"turns_used":8,"#
    + #""min_additional_turns":1,"max_additional_turns":92}"#

/// Add Turns on a Goal its turn limit stopped (#1866): offered only on
/// the owner's typed eligibility, sent once pinned to the snapshot shown,
/// and retried under the same operation id when the reply is lost.
@MainActor
struct GoalExtensionTests {
    private let ref = SessionRef(server: URL(string: "http://a.test:7448")!, id: "s1")
    private let directory = FileManager.default.temporaryDirectory.appending(path: "goal-ext-\(UUID().uuidString)")

    private final class Owner {
        var capabilities = [Command.goalExtendCapability]
        var snapshots: [String] = [eligible]
        var replies: [Result<String, Error>] = []
        var sent: [GoalExtensionRequest] = []
        var previews = 0
    }

    private func model(_ owner: Owner, store: GoalExtensions? = nil) -> GoalExtension {
        GoalExtension(
            ref: ref, store: store ?? GoalExtensions(directory: directory),
            capabilities: { owner.capabilities },
            preview: {
                owner.previews += 1
                let body = owner.snapshots.count > 1 ? owner.snapshots.removeFirst() : owner.snapshots[0]
                return try JSONDecoder().decode(GoalExtensionPreview.self, from: Data(body.utf8))
            },
            extend: { request in
                owner.sent.append(request)
                let reply = owner.replies.isEmpty
                    ? .success(Self.receipt(request.operationID, 12))
                    : owner.replies.removeFirst()
                return try JSONDecoder().decode(EvClient.CommandReceipt.self, from: Data(reply.get().utf8))
            }
        )
    }

    private static func receipt(_ operation: String, _ limit: Int) -> String {
        #"{"seq":42,"goal_extension":{"operation_id":"\#(operation)","goal_id":"g1","turn_limit":\#(limit)}}"#
    }

    private static func refusal(_ reason: String) -> EvError {
        EvError(status: 409, code: "conflict", message: "display text", reason: reason)
    }

    private func offer(_ m: GoalExtension) throws -> GoalExtension.Offer {
        guard case let .offer(offer) = m.phase else {
            Issue.record("expected an offer, got \(m.phase)")
            throw CancellationError()
        }
        return offer
    }

    // MARK: eligibility

    @Test func anOlderOwnerOffersNoActionAndNoFallback() async {
        let owner = Owner()
        owner.capabilities = []
        let m = model(owner)
        await m.load()
        #expect(m.phase == .upgrade)
        #expect(owner.previews == 0, "an owner without goal-extend-v1 has no route to ask")
        #expect(owner.sent.isEmpty)
    }

    @Test func anEligibleSnapshotOffersItsRange() async throws {
        let m = model(Owner())
        await m.load()
        let offer = try offer(m)
        #expect(offer == .init(goalID: "g1", revision: 41, limit: 8, used: 8, turns: 1 ... 92))
        #expect(offer.suggested == 4)
    }

    /// `.spent` is shared by turn and token exhaustion: only the owner's
    /// reason decides, and a token ceiling never offers turns.
    @Test(arguments: [
        ("goal_extend_token_ceiling", GoalExtension.Phase.unavailable(.tokenCeiling)),
        ("goal_extend_max_budget", .unavailable(.maxBudget)),
        ("goal_extend_plan_mode", .unavailable(.planMode)),
        ("goal_extend_unsupported_provider", .unavailable(.unsupportedProvider)),
        ("goal_extend_busy", .unavailable(.busy)),
        ("goal_extend_not_turn_limited", .hidden),
        ("goal_extend_no_goal", .hidden),
        ("future_reason", .unavailable(nil)),
    ])
    func anIneligibleSnapshotOffersNothing(reason: String, expected: GoalExtension.Phase) async {
        let owner = Owner()
        // a range beside a reason is still no offer.
        let range = #""min_additional_turns":1,"max_additional_turns":92"#
        owner.snapshots = [#"{"goal_id":"g1","revision":41,"turn_limit":8,\#(range),"reason":"\#(reason)"}"#]
        let m = model(owner)
        await m.load()
        #expect(m.phase == expected)
    }

    // MARK: sending

    @Test func oneCommandPinnedToTheSnapshotShown() async throws {
        let owner = Owner()
        let store = GoalExtensions(directory: directory)
        let m = model(owner, store: store)
        await m.load()
        try await m.raise(by: 4, of: offer(m))
        let sent = try #require(owner.sent.first)
        #expect(owner.sent.count == 1)
        #expect(sent.goalID == "g1" && sent.revision == 41 && sent.additionalTurns == 4 && sent.toLimit == 12)
        #expect(sent.operationID.count == 32 && sent.operationID.allSatisfy { "0123456789abcdef".contains($0) })
        #expect(m.phase == .raised(12))
        #expect(await store.pending(ref) == nil, "a receipt settles the kept operation")
    }

    @Test func aCountOutsideTheRangeSendsNothing() async throws {
        let owner = Owner()
        let m = model(owner)
        await m.load()
        try await m.raise(by: 93, of: offer(m))
        try await m.raise(by: 0, of: offer(m))
        #expect(owner.sent.isEmpty)
    }

    @Test func theOperationIsOnDiskBeforeItLeaves() async throws {
        let owner = Owner()
        let store = GoalExtensions(directory: directory)
        var keptWhenSent: GoalExtensionRequest?
        let m = GoalExtension(
            ref: ref, store: store, capabilities: { owner.capabilities },
            preview: { try JSONDecoder().decode(GoalExtensionPreview.self, from: Data(eligible.utf8)) },
            extend: { [ref] _ in
                keptWhenSent = await store.pending(ref)
                throw URLError(.networkConnectionLost)
            }
        )
        await m.load()
        try await m.raise(by: 4, of: offer(m))
        #expect(keptWhenSent != nil)
        if case let .uncertain(request) = m.phase {
            #expect(request == keptWhenSent)
        } else {
            Issue.record("a lost reply must stay uncertain, got \(m.phase)")
        }
    }

    /// A lost reply sends the same four fields again, the original id
    /// included, and the owner's receipt for it ends the wait.
    @Test func aLostReplyRetriesTheSameOperation() async throws {
        let owner = Owner()
        owner.replies = [.failure(URLError(.timedOut))]
        let m = model(owner)
        await m.load()
        try await m.raise(by: 4, of: offer(m))
        #expect(m.notice == GoalExtension.unconfirmed)
        await m.retry()
        #expect(owner.sent.count == 2)
        #expect(owner.sent[0] == owner.sent[1])
        #expect(m.phase == .raised(12))
    }

    /// After a relaunch the kept operation comes first, before any new
    /// snapshot: it may already be admitted.
    @Test func aRelaunchFindsTheKeptOperation() async throws {
        let store = GoalExtensions(directory: directory)
        let first = Owner()
        first.replies = [.failure(URLError(.networkConnectionLost))]
        let before = model(first, store: store)
        await before.load()
        try await before.raise(by: 2, of: offer(before))

        let second = Owner()
        let after = model(second, store: store)
        await after.load()
        #expect(after.phase == .uncertain(first.sent[0]))
        #expect(second.previews == 0)
        await after.retry()
        #expect(second.sent == first.sent)
        #expect(await store.pending(ref) == nil)
    }

    @Test func aGatewayErrorIsNotARefusal() async throws {
        let owner = Owner()
        owner.replies = [.failure(EvError(status: 502, code: "", message: "bad gateway"))]
        let store = GoalExtensions(directory: directory)
        let m = model(owner, store: store)
        await m.load()
        try await m.raise(by: 4, of: offer(m))
        #expect(await store.pending(ref) != nil)
        guard case .uncertain = m.phase else {
            Issue.record("a 502 may follow an admission")
            return
        }
    }

    // MARK: refusals

    /// A stale refusal reads the owner again and offers the new snapshot,
    /// with words that say why; the next send pins the new revision.
    @Test func aStaleRefusalShowsTheNewSnapshot() async throws {
        let owner = Owner()
        owner.snapshots = [
            eligible,
            #"{"goal_id":"g1","revision":44,"turn_limit":10,"turns_used":10,"#
                + #""min_additional_turns":1,"max_additional_turns":90}"#,
        ]
        owner.replies = [.failure(Self.refusal("goal_extend_stale"))]
        let store = GoalExtensions(directory: directory)
        let m = model(owner, store: store)
        await m.load()
        try await m.raise(by: 4, of: offer(m))
        #expect(m.notice == GoalExtension.words(.stale))
        let fresh = try offer(m)
        #expect(fresh.revision == 44 && fresh.limit == 10)
        #expect(await store.pending(ref) == nil, "a refusal admitted nothing")
        await m.raise(by: 4, of: fresh)
        #expect(owner.sent.last?.revision == 44)
        #expect(owner.sent[0].operationID != owner.sent[1].operationID)
    }

    @Test func aRefusalSettlesAndSaysWhy() async throws {
        let owner = Owner()
        owner.snapshots = [eligible, #"{"reason":"goal_extend_token_ceiling"}"#]
        owner.replies = [.failure(Self.refusal("goal_extend_token_ceiling"))]
        let m = model(owner)
        await m.load()
        try await m.raise(by: 4, of: offer(m))
        #expect(m.phase == .unavailable(.tokenCeiling))
        #expect(m.notice?.contains("token budget is spent") == true)
    }

    @Test(arguments: [
        ("goal_extend_token_ceiling", "token budget is spent"),
        ("goal_extend_stale", "changed"),
        ("goal_extend_busy", "idle"),
        ("goal_extend_max_budget", "as high as it can go"),
        ("goal_extend_unsupported_provider", "can't run a Goal"),
        ("goal_extend_plan_mode", "Plan mode"),
    ])
    func eachReasonHasPlainWords(reason: String, words: String) {
        let said = GoalExtension.saying(Self.refusal(reason))
        #expect(said.contains(words))
        #expect(!said.contains("display text"), "the reason decides the words, not the server's text")
    }

    @Test func anotherControllerSaysTakeControl() {
        let error = EvError(status: 409, code: "not_controller", message: "x")
        #expect(GoalExtension.saying(error) == SessionModel.controlRefusal)
    }

    @Test func theConfirmationSaysTheLimitPersists() {
        let offer = GoalExtension.Offer(goalID: "g1", revision: 1, limit: 8, used: 8, turns: 1 ... 92)
        let words = GoalExtendView.after(offer, adding: 4)
        #expect(words.contains("4 turns left"))
        #expect(words.contains("later milestones"))
        #expect(words.contains("12 turns"))
    }
}
