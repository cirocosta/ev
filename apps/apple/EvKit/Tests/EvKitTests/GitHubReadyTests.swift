@testable import EvKit
import Foundation
import Testing

// Marking a draft pull request ready (#1875): eligibility fenced by pull
// request and viewer, receipts that never claim current state, and a
// mounted list that shows the write without another visit.

private let server = URL(string: "http://127.0.0.1:7448")!
private let repo = GitHub.Repository(owner: "o", name: "r")

private func pull(_ id: Int, _ state: String = "open") -> GitHub.Item {
    GitHub.Item(id: id, number: id, kind: .pull, title: "pull \(id)", state: state)
}

private func page(
    _ items: [GitHub.Item], page: Int = 1, next: Int? = nil, source: String? = nil, revision: String? = nil,
    paging: String? = nil
) -> GitHub.Page {
    GitHub.Page(
        repository: repo.fullName, kind: .pull, state: "open", page: page, next: next, items: items,
        source: source, fetchedAt: source == nil || page > 1 ? nil : "2026-11-28T10:00:00Z", revision: revision,
        stale: source == nil || page > 1 ? nil : false, checking: source == nil || page > 1 ? nil : false,
        paging: paging
    )
}

private func eligible(_ number: Int) -> GitHub.ReadyCheck {
    GitHub.ReadyCheck(number: number, ready: GitHub.ReadyEligibility(pullNodeId: "PR_\(number)", viewerNodeId: "U_1"))
}

struct ReadyGateTests {
    let draft = GitHub.ReadyKey(repository: repo, number: 3, viewer: "me")

    @Test func aDraftReadsWhileEligibilityIsHeldAndALateAnswerNeverEnablesAnotherKey() {
        var gate = GitHub.ReadyGate()
        let held = gate.ask(draft)
        // the detail is on screen; only the action waits.
        #expect(gate.eligibility(for: draft) == nil)

        var other = draft
        other.number = 4
        let next = gate.ask(other)
        let r1 = gate.apply(draft, held, eligible(3))
        #expect(!r1)
        #expect(gate.eligibility(for: draft) == nil)
        #expect(gate.eligibility(for: other) == nil)

        var switched = draft
        switched.viewer = "someone-else"
        let fresh = gate.ask(switched)
        let r2 = gate.apply(other, next, eligible(4))
        #expect(!r2)
        #expect(gate.eligibility(for: other) == nil)
        let r3 = gate.apply(switched, fresh, eligible(3))
        #expect(r3)
        #expect(gate.eligibility(for: switched)?.pullNodeId == "PR_3")
        #expect(gate.eligibility(for: draft) == nil)
    }

    @Test func anAnswerAboutAnotherNumberOrWithoutEligibilityOffersNothing() {
        var gate = GitHub.ReadyGate()
        let serial = gate.ask(draft)
        let r4 = gate.apply(draft, serial, eligible(4))
        #expect(r4)
        #expect(gate.eligibility(for: draft) == nil)
        let again = gate.ask(draft)
        let r5 = gate.apply(draft, again, GitHub.ReadyCheck(number: 3, ready: nil))
        #expect(r5)
        #expect(gate.eligibility(for: draft) == nil)
    }
}

struct ReadyNoticeTests {
    private func status(
        _ phase: String, outcome: String? = nil, historical: Bool? = nil, observation: String? = nil
    ) -> GitHub.OperationStatus {
        var receipt = GitHub.Receipt()
        receipt.readyOutcome = outcome
        var status = GitHub.OperationStatus(id: "a", phase: phase, receipt: outcome == nil ? nil : receipt)
        status.historical = historical
        status.readyObservation = observation
        return status
    }

    @Test func receiptsAreInThePastAndHideWhenThePullRequestReadsAsADraftAgain() throws {
        let receipts: [GitHub.ReadyNotice] = [
            .init(status("applied", outcome: "marked_ready")),
            .init(status("applied", outcome: "already_ready")),
            .init(status("applied", outcome: "ready_on_github")),
            .init(status("applied", outcome: "marked_ready", historical: true)),
        ]
        #expect(receipts == [.marked, .alreadyReady, .found, .earlier])
        for receipt in receipts {
            let text = try #require(receipt.text(state: "open"))
            #expect(!text.contains("Ready on GitHub"))
            #expect(!text.hasPrefix("Ready"))
            // a newer redraft wins over this device's receipt.
            #expect(receipt.text(state: "draft") == nil)
            #expect(!receipt.resumable)
        }
    }

    @Test func onlyAQueuedWriteResumesAndAMissingOneIsExplainedNotResent() throws {
        let queued = GitHub.ReadyNotice(status("queued"))
        #expect(queued == .queued)
        #expect(queued.resumable)
        #expect(!queued.forgettable)
        let missing = GitHub.ReadyNotice.missing
        #expect(!missing.resumable)
        #expect(missing.forgettable)
        #expect(try #require(missing.text(state: "draft")).contains("cannot be established"))
        let unknown = GitHub.ReadyNotice(status("unknown", observation: "still_draft"))
        #expect(unknown == .unknown(observation: "still_draft"))
        #expect(!unknown.resumable)
        #expect(try #require(unknown.text(state: "draft")).contains("still shows a draft"))
    }
}

struct ReadyListTests {
    let open = GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "open")
    let warm = GitHub.ListQuery(server: server, repository: repo, kind: .pull, state: "open", warm: true)

    /// The ordinary open list with [1, 2] on page 1 and the draft 3 on
    /// page 2.
    private func mounted() throws -> GitHub.ListModel {
        var model = GitHub.ListModel()
        model.apply(model.open(open), .success(page([pull(1), pull(2)], next: 2)))
        let secondTicket = model.more(atEnd: true)
        let second = try #require(secondTicket)
        model.apply(second, .success(page([pull(3, "draft")], page: 2)))
        #expect(model.rows.map(\.state) == ["open", "open", "draft"])
        return model
    }

    @Test func aWriteRereadsTheTailBehindAnIdenticalFirstPageAndBeatsTheOldReply() throws {
        var model = try mounted()
        let first = page([pull(1), pull(2)], next: 2)
        // the ordinary revalidation of the open list, its reply held.
        let oldTicket = model.refresh(keepingTail: true)
        let old = try #require(oldTicket)

        let rereadTicket = model.invalidate()

        let reread = try #require(rereadTicket)
        #expect(reread.cursor == 1)
        let r6 = model.apply(reread, .success(first))
        #expect(r6)
        #expect(model.wantsMore)
        let tailTicket = model.more()
        let tail = try #require(tailTicket)
        #expect(tail.cursor == 2)
        let r7 = model.apply(tail, .success(page([pull(3)], page: 2)))
        #expect(r7)
        #expect(model.rows.map(\.state) == ["open", "open", "open"])
        #expect(!model.wantsMore)

        // released last: it answers a ticket no longer in flight.
        let r8 = model.apply(old, .success(first))
        #expect(!r8)
        #expect(model.rows.map(\.state) == ["open", "open", "open"])

        // a genuinely newer redraft still wins on the next read.
        let manualTicket = model.refresh()
        let manual = try #require(manualTicket)
        model.apply(manual, .success(first))
        let againTicket = model.more(atEnd: true)
        let again = try #require(againTicket)
        model.apply(again, .success(page([pull(3, "draft")], page: 2)))
        #expect(model.rows.map(\.state) == ["open", "open", "draft"])
    }

    @Test func anOrdinaryRevalidationStillKeepsTheTail() throws {
        var model = try mounted()
        let checkTicket = model.refresh(keepingTail: true)
        let check = try #require(checkTicket)
        model.apply(check, .success(page([pull(1), pull(2)], next: 2)))
        #expect(model.rows.map(\.state) == ["open", "open", "draft"])
        #expect(!model.wantsMore)
    }

    @Test func aWarmListRereadsItsRunAfterAWriteEvenUnderTheSameRevision() throws {
        var model = GitHub.ListModel()
        model.apply(model.open(warm), .success(page([pull(1), pull(2)], source: "warm", revision: "r1")))
        let checkTicket = model.more(atEnd: true)
        let check = try #require(checkTicket)
        let live = page([pull(1), pull(2)], next: 2, source: "live", revision: "r1", paging: "p1")
        model.apply(check, .success(live))
        let secondTicket = model.more(atEnd: true)
        let second = try #require(secondTicket)
        model.apply(second, .success(page([pull(3, "draft")], page: 2, source: "live", revision: "r1")))
        #expect(model.rows.map(\.state) == ["open", "open", "draft"])
        let oldTicket = model.refresh(keepingTail: true)
        let old = try #require(oldTicket)

        let rereadTicket = model.invalidate()

        let reread = try #require(rereadTicket)
        let r9 = model.apply(reread, .success(live))
        #expect(r9)
        let tailTicket = model.more()
        let tail = try #require(tailTicket)
        #expect(tail.cursor == 2)
        #expect(tail.paging == "p1")
        let r10 = model.apply(tail, .success(page([pull(3)], page: 2, source: "live", revision: "r1")))
        #expect(r10)
        #expect(model.rows.map(\.state) == ["open", "open", "open"])
        #expect(!model.wantsMore)
        let r11 = model.apply(old, .success(live))
        #expect(!r11)
    }
}
