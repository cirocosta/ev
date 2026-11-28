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
        #expect(offer == .init(goalID: "g1", revision: 41, limit: 8, used: 8, turns: 1 ... 92, objective: "Run tests"))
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

/// One id per confirmation, and a saved request checked whatever the
/// Goal shows (#1866).
extension GoalExtensionTests {
    /// Holds every save until released, and counts the saves that came.
    private actor Gate {
        private(set) var arrived = 0
        private var open = false
        private var waiting: [CheckedContinuation<Void, Never>] = []

        func pass() async {
            arrived += 1
            if !open {
                await withCheckedContinuation { waiting.append($0) }
            }
        }

        func release() {
            open = true
            waiting.forEach { $0.resume() }
            waiting = []
        }
    }

    private func arrivals(_ gate: Gate, reach count: Int) async {
        while await gate.arrived < count {
            await Task.yield()
        }
    }

    /// A second tap while the first save is on its way confirms nothing:
    /// one POST, one id, and a relaunch finds that same id.
    @Test func aSecondConfirmWhileSavingMakesNoSecondID() async throws {
        let gate = Gate()
        let store = GoalExtensions(directory: directory) { await gate.pass() }
        let owner = Owner()
        owner.replies = [.failure(URLError(.networkConnectionLost))]
        let m = model(owner, store: store)
        await m.load()
        let shown = try offer(m)
        let first = Task { await m.raise(by: 4, of: shown) }
        await arrivals(gate, reach: 1)
        await m.raise(by: 4, of: shown)
        guard case let .saving(saving) = m.phase else {
            Issue.record("the first confirmation holds the page while it saves, got \(m.phase)")
            return
        }
        await gate.release()
        await first.value
        #expect(await gate.arrived == 1, "the second confirmation saved nothing")
        #expect(owner.sent.count == 1)
        #expect(owner.sent.first?.operationID == saving.operationID)
        #expect(m.phase == .uncertain(saving))

        let relaunched = Owner()
        let after = model(relaunched, store: store)
        await after.load()
        #expect(after.phase == .uncertain(saving))
        #expect(relaunched.previews == 0)
    }

    /// A failed save puts the offer back, with nothing sent.
    @Test func aFailedSaveRestoresTheOffer() async throws {
        let owner = Owner()
        // a file where the directory should be: the write fails.
        try Data().write(to: directory)
        defer { try? FileManager.default.removeItem(at: directory) }
        let m = model(owner, store: GoalExtensions(directory: directory))
        await m.load()
        let shown = try offer(m)
        await m.raise(by: 4, of: shown)
        #expect(m.phase == .offer(shown))
        #expect(m.notice?.contains("could not be saved") == true)
        #expect(owner.sent.isEmpty)
    }

    /// Two pages of one session confirming different counts at once: one
    /// saves and sends its own; the other shows that one to be checked,
    /// with its limits, and sends nothing.
    @Test func twoPagesOfOneSessionSendOnlyTheFirstSaved() async throws {
        let gate = Gate()
        let store = GoalExtensions(directory: directory) { await gate.pass() }
        let owner = Owner()
        owner.replies = [.failure(URLError(.timedOut))]
        let a = model(owner, store: store)
        let b = model(owner, store: store)
        await a.load()
        await b.load()
        let (shownA, shownB) = try (offer(a), offer(b))
        let first = Task { await a.raise(by: 4, of: shownA) }
        let second = Task { await b.raise(by: 8, of: shownB) }
        await arrivals(gate, reach: 2)
        await gate.release()
        await first.value
        await second.value
        let sent = try #require(owner.sent.first)
        #expect(owner.sent.count == 1)
        #expect(await store.pending(ref) == sent)
        let (winner, loser) = sent.additionalTurns == 4 ? (a, b) : (b, a)
        #expect(winner.phase == .uncertain(sent))
        #expect(loser.phase == .uncertain(sent), "the other page shows the saved limits")
        #expect(loser.notice == GoalExtension.savedElsewhere)
    }

    /// Page A saved 8 to 12 and its send is held; page B confirms 8 to 16.
    /// B never posts A's request: it shows it to be checked.
    @Test func aConfirmFindingAnotherSavedRequestSendsNothing() async throws {
        let store = GoalExtensions(directory: directory)
        let held = Gate()
        var posts: [GoalExtensionRequest] = []
        func page(holding: Bool) -> GoalExtension {
            GoalExtension(
                ref: ref, store: store, capabilities: { [Command.goalExtendCapability] },
                preview: { try JSONDecoder().decode(GoalExtensionPreview.self, from: Data(eligible.utf8)) },
                extend: { request in
                    posts.append(request)
                    if holding {
                        await held.pass()
                    }
                    throw URLError(.networkConnectionLost)
                }
            )
        }
        let a = page(holding: true)
        let b = page(holding: false)
        await a.load()
        await b.load()
        let shownA = try offer(a)
        let sending = Task { await a.raise(by: 4, of: shownA) }
        await arrivals(held, reach: 1)
        try await b.raise(by: 8, of: offer(b))
        let saved = try #require(posts.first)
        #expect(saved.toLimit == 12)
        #expect(posts.count == 1, "B posted nothing")
        #expect(b.phase == .uncertain(saved))
        #expect(b.notice == GoalExtension.savedElsewhere)
        await held.release()
        await sending.value
        #expect(posts.count == 1)
        #expect(await store.pending(ref) == saved)
    }

    /// A read of the owner that began while idle and answers after the
    /// confirmation never brings the offer back, during the save or
    /// after the receipt.
    @Test(arguments: [true, false])
    func aLateReadNeverRepublishesTheOffer(duringSave: Bool) async throws {
        let reads = Gate()
        let saves = Gate()
        let store = GoalExtensions(directory: directory) { await saves.pass() }
        var previews = 0
        let m = GoalExtension(
            ref: ref, store: store, capabilities: { [Command.goalExtendCapability] },
            preview: {
                previews += 1
                if previews == 2 {
                    await reads.pass()
                }
                return try JSONDecoder().decode(GoalExtensionPreview.self, from: Data(eligible.utf8))
            },
            extend: { request in
                let receipt = Self.receipt(request.operationID, 12)
                return try JSONDecoder().decode(EvClient.CommandReceipt.self, from: Data(receipt.utf8))
            }
        )
        await m.load()
        let shown = try offer(m)
        let late = Task { await m.load() }
        await arrivals(reads, reach: 1)
        let raising = Task { await m.raise(by: 4, of: shown) }
        await arrivals(saves, reach: 1)
        if duringSave {
            await reads.release()
            await late.value
            guard case .saving = m.phase else {
                Issue.record("a late read replaced the save with \(m.phase)")
                return
            }
            await saves.release()
            await raising.value
        } else {
            await saves.release()
            await raising.value
            await reads.release()
            await late.value
        }
        #expect(m.phase == .raised(12))
    }

    /// The owner admitted the extension and the reply was lost; by the
    /// time Goal Details opens again the Goal works on. The saved request
    /// is still offered for checking, and checking it gets the original
    /// receipt with one entry in the journal.
    @Test func aSavedRequestIsCheckedOnAGoalNoLongerSpent() async throws {
        let store = GoalExtensions(directory: directory)
        var journal: [String: String] = [:]
        var posts = 0
        var loseReply = true
        var asked = 0
        func page() -> GoalExtension {
            GoalExtension(
                ref: ref, store: store,
                capabilities: {
                    asked += 1
                    return [Command.goalExtendCapability]
                },
                preview: { try JSONDecoder().decode(GoalExtensionPreview.self, from: Data(eligible.utf8)) },
                extend: { request in
                    posts += 1
                    // admitted once by its operation id; a repeat gets the
                    // first receipt back.
                    let receipt = journal[request.operationID] ?? Self.receipt(request.operationID, 12)
                    journal[request.operationID] = receipt
                    if loseReply {
                        loseReply = false
                        throw URLError(.networkConnectionLost)
                    }
                    return try JSONDecoder().decode(EvClient.CommandReceipt.self, from: Data(receipt.utf8))
                }
            )
        }
        let before = page()
        await before.load()
        try await before.raise(by: 4, of: offer(before))
        let saved = try #require(await store.pending(ref))

        // reopened on a working Goal: no offer is read, the saved one is.
        asked = 0
        let after = page()
        await after.recover()
        #expect(after.phase == .uncertain(saved))
        #expect(asked == 0, "checking a saved request asks for no new turns")
        await after.retry()
        #expect(after.phase == .raised(12))
        #expect(posts == 2)
        #expect(journal.count == 1)
        #expect(await store.pending(ref) == nil)
    }

    // MARK: the Goal shown, on this pairing

    /// The feed lags: it still shows spent Goal A while the owner has
    /// spent Goal B. B's snapshot offers nothing for the page showing A,
    /// and nothing can be sent; once the page shows B, B is offered.
    @Test func aSnapshotOfAnotherGoalOffersNothing() async throws {
        let owner = Owner()
        owner.snapshots = [#"{"goal_id":"gB","revision":7,"objective":"Ship B","turn_limit":8,"turns_used":8,"#
            + #""min_additional_turns":1,"max_additional_turns":92}"#]
        let m = model(owner)
        await m.load(showing: "gA")
        #expect(m.phase == .changed)
        let stale = GoalExtension.Offer(goalID: "gB", revision: 7, limit: 8, used: 8, turns: 1 ... 92)
        await m.raise(by: 4, of: stale)
        #expect(owner.sent.isEmpty)

        await m.load(showing: "gB")
        let offer = try offer(m)
        #expect(offer.goalID == "gB" && offer.objective == "Ship B", "the confirmation names the owner's Goal")
    }

    /// The fold carries the owner's id for a Goal: the `set` record's, or
    /// the accepted plan's input id.
    @Test func theFeedsGoalCarriesTheOwnersID() throws {
        let set = try JSONDecoder().decode(
            GoalChange.self, from: Data(#"{"id":"gA","action":"set","objective":"Ship A"}"#.utf8)
        )
        #expect(Goal(set: set)?.id == "gA")
        let paused = try JSONDecoder().decode(GoalChange.self, from: Data(#"{"action":"pause"}"#.utf8))
        #expect(Goal(set: set)?.applying(paused)?.id == "gA")
        #expect(Goal(plan: "Ship", id: "input-1").id == "input-1")
    }

    /// A request kept under one pairing is not offered or sent under a
    /// pairing made again at the same address with a new token.
    @Test func aRequestKeptUnderAnotherPairingIsNotOffered() async throws {
        let store = GoalExtensions(directory: directory)
        let url = try #require(URL(string: "http://a.test:7448"))
        let before = GoalExtensions.pairing(of: Endpoint(baseURL: url, token: "old"))
        let after = GoalExtensions.pairing(of: Endpoint(baseURL: url, token: "new"))
        #expect(before != after)
        #expect(!before.contains("old"), "the mark is a digest, not the token")
        let first = Owner()
        first.replies = [.failure(URLError(.networkConnectionLost))]
        let old = GoalExtension(
            ref: ref, pairing: before, store: store, capabilities: { first.capabilities },
            preview: { try JSONDecoder().decode(GoalExtensionPreview.self, from: Data(eligible.utf8)) },
            extend: { request in
                first.sent.append(request)
                throw URLError(.networkConnectionLost)
            }
        )
        await old.load()
        try await old.raise(by: 4, of: offer(old))
        #expect(await store.pending(ref, pairing: before) != nil)

        let second = Owner()
        let paired = GoalExtension(
            ref: ref, pairing: after, store: store, capabilities: { second.capabilities },
            preview: { try JSONDecoder().decode(GoalExtensionPreview.self, from: Data(eligible.utf8)) },
            extend: { request in
                second.sent.append(request)
                return try JSONDecoder().decode(
                    EvClient.CommandReceipt.self, from: Data(Self.receipt(request.operationID, 12).utf8)
                )
            }
        )
        await paired.recover()
        #expect(paired.phase == .checking, "nothing kept for this pairing")
        await paired.load()
        let fresh = try offer(paired)
        await paired.raise(by: 2, of: fresh)
        #expect(second.sent.count == 1)
        #expect(second.sent[0].operationID != first.sent[0].operationID)
        #expect(paired.phase == .raised(12))
    }
}
