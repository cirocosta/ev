@testable import ev
@testable import EvKit
import Foundation
import Network
import Observation
import Synchronization
import Testing

@MainActor
@Test func planningConfirmationNeedsCurrentFeedAndReceipt() throws {
    let model = session(Receipts())
    let receipt = SessionModel.PlanningReceipt(lineage: "one", sequence: 2)
    model.receive(.named("one"))
    try model.receive(planningFrame(true, seq: 1))
    model.receive(liveFrame())
    #expect(!model.confirmsPlanning(receipt))
    try model.receive(planningFrame(true, seq: 2))
    #expect(model.confirmsPlanning(receipt))
    model.receive(.disconnected)
    #expect(!model.confirmsPlanning(receipt))
    model.receive(liveFrame())
    #expect(model.confirmsPlanning(receipt))
    model.receive(.reset)
    model.receive(.named("two"))
    try model.receive(planningFrame(true, seq: 3))
    model.receive(liveFrame())
    #expect(!model.confirmsPlanning(receipt))
}

@MainActor
@Test func planningReceiptObservationIgnoresTenThousandCursorAdvances() throws {
    let model = session(Receipts())
    model.receive(.named("one"))
    try model.receive(planningFrame(true, seq: 1))
    model.receive(liveFrame())
    model.watchPlanningReceipt(.init(lineage: "one", sequence: 10002))
    let changes = Mutex(0)
    withObservationTracking {
        #expect(!model.canSendPlanningDraft)
    } onChange: {
        changes.withLock { $0 += 1 }
    }
    for seq in 2 ... 10001 {
        try model.receive(planningFrame(true, seq: UInt64(seq)))
    }
    #expect(model.transcript.cursor == 10001)
    #expect(!model.canSendPlanningDraft)
    #expect(changes.withLock { $0 } == 0)
    try model.receive(planningFrame(true, seq: 10002))
    #expect(changes.withLock { $0 } == 1)
    #expect(model.canSendPlanningDraft)
    withObservationTracking {
        #expect(model.canSendPlanningDraft)
    } onChange: {
        changes.withLock { $0 += 1 }
    }
    for seq in 10003 ... 20002 {
        try model.receive(planningFrame(true, seq: UInt64(seq)))
    }
    #expect(model.transcript.cursor == 20002)
    #expect(model.canSendPlanningDraft)
    #expect(changes.withLock { $0 } == 1)
    try model.receive(planningFrame(false, seq: 20003))
    #expect(changes.withLock { $0 } == 2)
    #expect(!model.canSendPlanningDraft)
}

@Test func planRecoveryCanReplaceBlankGoalButOrdinaryEditCannot() {
    #expect(SessionBar.canRestore(planPending: false, planSelected: false, goalSelected: true, restoringPlan: true))
    #expect(!SessionBar.canRestore(planPending: false, planSelected: false, goalSelected: true, restoringPlan: false))
    #expect(!SessionBar.canRestore(planPending: true, planSelected: false, goalSelected: true, restoringPlan: true))
    #expect(!SessionBar.canRestore(planPending: false, planSelected: true, goalSelected: false, restoringPlan: false))
}

@Test func explicitPlanIntentSurvivesEveryConfirmationOutcome() {
    let receipt = SessionModel.PlanningReceipt(lineage: "one", sequence: 4)
    #expect(Composer.planDraft(after: .accepted(receipt), generation: 2) == .receipt(receipt))
    #expect(Composer.planDraft(after: .notAttempted, generation: 2) == .notAttempted)
    #expect(Composer.planDraft(after: .refused, generation: 2) == .refused)
    #expect(Composer.planDraft(after: .unknown, generation: 2) == .unknown(2))
    #expect(SessionBar.canRestore(
        planPending: false,
        planSelected: true,
        goalSelected: false,
        restoringPlan: true,
        matchingPlan: true
    ))
}

@Test func planMenuReceiptCanBeSuperseded() {
    #expect(Composer.modeWasSuperseded(sameLineage: false, reachedReceipt: false, matchesMode: true))
    #expect(Composer.modeWasSuperseded(sameLineage: true, reachedReceipt: true, matchesMode: false))
    #expect(!Composer.modeWasSuperseded(sameLineage: true, reachedReceipt: false, matchesMode: false))
    #expect(!Composer.modeWasSuperseded(sameLineage: true, reachedReceipt: true, matchesMode: true))
}

@MainActor
@Test func unknownPlanWaitsForReplayOnAReplacementJournal() {
    let model = session(Receipts())
    model.receive(.named("original"))
    model.receive(liveFrame())
    let generation = model.planningFeedGeneration
    model.reconcilePlanning()
    #expect(!model.planningFeedReplayed(after: generation))
    model.receive(.named("replacement"))
    #expect(!model.planningFeedReplayed(after: generation))
    model.receive(liveFrame())
    #expect(model.planningFeedReplayed(after: generation))
}

@Test func goalChoiceIsDisabledWhilePlanIsPending() {
    #expect(!Composer.canChooseGoal(planPending: true, settingGoal: false, goalAvailable: true))
    #expect(Composer.canChooseGoal(planPending: false, settingGoal: false, goalAvailable: true))
}

@MainActor
@Test func planningOutgoingRechecksBeforeDispatchAndRetry() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.receive(.named("one"))
    try model.receive(planningFrame(true, seq: 1))
    model.receive(liveFrame())
    let proof = SessionModel.PlanningReceipt(lineage: "one", sequence: 1)
    #expect(model.confirmsPlanning(proof))
    let id = try #require(model.send("plan this", mode: .queue, planningReceipt: proof))
    try model.receive(planningFrame(false, seq: 2))
    for _ in 0 ..< 100 where model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    let blocked = try #require(model.outgoing.first)
    #expect(blocked.rejected)
    #expect(receipts.posted.isEmpty)
    model.retry(blocked)
    for _ in 0 ..< 100 where model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    #expect(receipts.posted.isEmpty)
    let restored = try #require(model.takeBack(blocked))
    #expect(restored.id == id)
    #expect(restored.text == "plan this")
    #expect(restored.planningReceipt == proof)
}

@MainActor
@Test func planningRetryAfterControlRefusalRechecksFeed() async throws {
    let receipts = Receipts()
    let model = session(receipts)
    model.receive(.named("one"))
    try model.receive(planningFrame(true, seq: 1))
    model.receive(liveFrame())
    let proof = SessionModel.PlanningReceipt(lineage: "one", sequence: 1)
    let id = try #require(model.send("keep this", mode: .queue, planningReceipt: proof))
    await receipts.settle(posts: 1)
    try model.receive(planningFrame(false, seq: 2))
    receipts.fail(id, with: EvError(status: 409, code: "not_controller", message: "Take control"))
    for _ in 0 ..< 100 where model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    let refused = try #require(model.outgoing.first)
    #expect(refused.rejected)
    model.retry(refused)
    for _ in 0 ..< 100 where model.outgoing.first?.failure == nil {
        await Task.yield()
    }
    #expect(receipts.posted == [id])
    #expect(model.outgoing.first?.failure == "Plan is not confirmed. No message sent on this attempt.")
    #expect(model.outgoing.first?.text == "keep this")
}
