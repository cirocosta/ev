@testable import ev
import EvKit
import Foundation
import Testing

private let q = "13d3c70d30e554616cf12dfcdfa3d35f"
private let attempt = "fe2ffd5daafd50cc9f1a7eff8592f2ea"

private func detail(_ status: String) -> String {
    #"{"target":{"owner":{"server_id":"srv","account_id":"acct"},"session":"s1","lineage":"l1","#
        + #""question":"\#(q)"},"card":{"seq":7,"post":{"id":"\#(q)","turn":"t1","call_id":"c1","#
        + #""questions":[{"question":"Who is the audience?"}]},"status":"\#(status)","answer":null,"#
        + #""answers":null,"attempt":\#(status == "delivery_interrupted" ? "\"\(attempt)\"" : "null"),"#
        + #""delivery_uncertain":false}}"#
}

/// Replies to nonblocking questions (#1890): each operation is on disk
/// before it leaves, a lost reply goes again under the same operation id,
/// a relaunch recovers it, and Later only folds the card away.
@MainActor
struct AsyncQuestionsTests {
    private let ref = SessionRef(server: URL(string: "http://a.test:7448")!, id: "s1")
    private let directory = FileManager.default.temporaryDirectory.appending(path: "async-q-\(UUID().uuidString)")

    private final class Owner {
        var status = "open"
        var replies: [Result<Void, Error>] = []
        var sent: [AsyncRequest] = []
        var reads = 0
        var ids = 0
    }

    private func model(_ owner: Owner, pairing: String = "p1", store: AsyncOperations? = nil) -> AsyncQuestions {
        AsyncQuestions(
            ref: ref, pairing: pairing, store: store ?? AsyncOperations(directory: directory),
            detail: { _ in
                owner.reads += 1
                return try JSONDecoder().decode(AsyncQuestionDetail.self, from: Data(detail(owner.status).utf8))
            },
            operate: { request in
                owner.sent.append(request)
                if !owner.replies.isEmpty {
                    try owner.replies.removeFirst().get()
                }
                let json = #"{"seq":11,"question":"\#(q)","operation_id":"\#(request.operationID)"}"#
                return try JSONDecoder().decode(AsyncReceipt.self, from: Data(json.utf8))
            },
            newID: {
                owner.ids += 1
                return String(format: "%032x", owner.ids)
            }
        )
    }

    private var post: AsyncPost {
        get throws {
            try JSONDecoder().decode(AsyncQuestionDetail.self, from: Data(detail("open").utf8)).card.post
        }
    }

    private static let lost = URLError(.networkConnectionLost)

    @Test func aReplyIsKeptThenSentWithTheOwnersTargetAndSettled() async throws {
        let owner = Owner()
        let store = AsyncOperations(directory: directory)
        let m = model(owner, store: store)
        try await m.reply(post, answers: [Reply(text: "release managers")])
        let sent = try #require(owner.sent.first)
        #expect(owner.sent.count == 1)
        #expect(sent.target.owner.serverID == "srv" && sent.target.lineage == "l1" && sent.target.question == q)
        #expect(sent.action == .reply([Reply(text: "release managers")]))
        #expect(!sent.takeControl)
        #expect(m.phases[q] == .accepted(sent, from: .open))
        #expect(await store.pending(ref, pairing: "p1").isEmpty)
    }

    @Test func aLostReplyIsRetriedUnderTheSameOperationID() async throws {
        let owner = Owner()
        owner.replies = [.failure(Self.lost)]
        let store = AsyncOperations(directory: directory)
        let m = model(owner, store: store)
        try await m.reply(post, answers: [Reply(text: "readers")])
        let first = try #require(owner.sent.first)
        #expect(m.phases[q] == .uncertain(first))
        #expect(m.notices[q] == AsyncQuestions.unconfirmed)
        // kept on disk, the request waits to be sent again as itself.
        #expect(await store.pending(ref, pairing: "p1") == [first])
        // a second Reply cannot start another operation meanwhile.
        try await m.reply(post, answers: [Reply(text: "someone else")])
        #expect(owner.sent.count == 1)
        await m.retry(q)
        #expect(owner.sent.count == 2)
        #expect(owner.sent[1] == first)
        #expect(m.phases[q] == .accepted(first, from: .open))
        #expect(await store.pending(ref, pairing: "p1").isEmpty)
    }

    @Test func aRelaunchRecoversTheKeptReplyAsItself() async throws {
        let owner = Owner()
        owner.replies = [.failure(Self.lost)]
        try await model(owner).reply(post, answers: [Reply(options: [0])])
        let first = try #require(owner.sent.first)
        // a new launch: a new page, the same disk. the card already moved
        // on in the journal; the same request still answers its receipt.
        owner.status = "reply_queued"
        let relaunched = model(owner)
        await relaunched.recover()
        #expect(owner.sent.count == 2)
        #expect(owner.sent[1] == first)
        #expect(owner.reads == 1) // the kept target is sent verbatim, not read again.
        #expect(await AsyncOperations(directory: directory).pending(ref, pairing: "p1").isEmpty)
        // nothing is left to recover a second time.
        await relaunched.recover()
        #expect(owner.sent.count == 2)
    }

    @Test func anotherPairingsRecordIsNeverSent() async throws {
        let owner = Owner()
        owner.replies = [.failure(Self.lost)]
        try await model(owner, pairing: "old").reply(post, answers: [Reply(text: "x")])
        await model(owner, pairing: "new").recover()
        #expect(owner.sent.count == 1)
    }

    @Test func anotherControllerMakesTheSameOperationTakeControlWithItself() async throws {
        let owner = Owner()
        owner.replies = [.failure(EvError(status: 409, code: "not_controller", message: "held"))]
        let m = model(owner)
        try await m.reply(post, answers: [Reply(text: "x")])
        #expect(owner.sent.count == 2)
        #expect(owner.sent[0].operationID == owner.sent[1].operationID)
        #expect(!owner.sent[0].takeControl && owner.sent[1].takeControl)
        #expect(owner.sent[0].action == owner.sent[1].action)
    }

    @Test func aRefusalSettlesAndSaysSo() async throws {
        let owner = Owner()
        owner.replies = [.failure(EvError(status: 409, code: "conflict", message: "answered"))]
        let store = AsyncOperations(directory: directory)
        let m = model(owner, store: store)
        try await m.reply(post, answers: [Reply(text: "x")])
        #expect(m.phases[q] == nil)
        #expect(m.notices[q]?.contains("elsewhere") == true)
        #expect(await store.pending(ref, pairing: "p1").isEmpty)
    }

    @Test func aCardThatMovedElsewhereSendsNothing() async throws {
        let owner = Owner()
        owner.status = "journaled"
        let m = model(owner)
        try await m.reply(post, answers: [Reply(text: "x")])
        #expect(owner.sent.isEmpty)
        #expect(m.notices[q] == AsyncQuestions.moved)
    }

    @Test func resumeNamesTheInterruptedAttempt() async throws {
        let owner = Owner()
        owner.status = "delivery_interrupted"
        let m = model(owner)
        await m.resume(q, attempt: attempt)
        let sent = try #require(owner.sent.first)
        #expect(sent.action == .resume(interruptedInput: attempt))
        #expect(m.phases[q] == .accepted(sent, from: .deliveryInterrupted))
    }

    @Test func laterFoldsTheCardAndSendsNothing() {
        let owner = Owner()
        let m = model(owner)
        m.putAway(q)
        #expect(m.later.contains(q))
        #expect(owner.sent.isEmpty && owner.reads == 0)
        // still answerable from where it was folded.
        #expect(m.idle(q))
        m.bringBack(q)
        #expect(!m.later.contains(q))
    }

    @Test func aDraftSendsWordsOrOptionsNeverBoth() throws {
        var draft = try AsyncDraft(post)
        #expect(!draft.answeredAll)
        draft.notes[0] = "  readers "
        #expect(draft.replies == [Reply(text: "readers")])
        draft.chosen[0] = [1]
        #expect(draft.replies == [Reply(options: [1])])
        #expect(draft.answeredAll)
    }
}
