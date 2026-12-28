@testable import AssistantKit
import Darwin
import EvKit
import Foundation
import Testing

final class TemporaryOutbox: Sendable {
    let directory = FileManager.default.temporaryDirectory.appending(path: newID(), directoryHint: .isDirectory)
    var store: Outbox {
        Outbox(directory: directory)
    }

    deinit {
        try? FileManager.default.removeItem(at: directory)
    }
}

@Test func `two launches cannot replace or replay a settled send`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let first = temp.store
    let second = temp.store
    let view = try SampleChapter().view()
    let photo = Attachment(
        ref: String(repeating: "e", count: 64),
        name: "one.jpg",
        mime: "image/jpeg",
        size: 120,
        width: 10,
        height: 4,
    )
    let input = try Submission(view, text: "Describe this", attachments: [photo])
    let send = SavedSend(input: input, takingControl: false)
    let transfer = SavedSend(input: input, takingControl: true)
    let other = try SavedSend(input: Submission(view, text: "Hello"), takingControl: false)
    let owner = view.target.domain
    #expect(try await first.load(for: owner).messages.isEmpty)
    #expect(!FileManager.default.fileExists(atPath: temp.directory.path))
    try await first.prepare(send, retry: false)
    let attributes = try FileManager.default.attributesOfItem(atPath: temp.directory.path)
    #expect(attributes[.posixPermissions] as? Int == 0o700)
    let path = temp.directory.appending(path: input.id + ".json")
    let record = try FileManager.default.attributesOfItem(atPath: path.path)
    #expect(record[.posixPermissions] as? Int == 0o600)
    #expect(try await second.load(for: owner).messages == [send])
    #expect(try await second.load(for: SampleChapter().domain).messages.isEmpty)
    await #expect(throws: (any Error).self) { try await second.prepare(transfer, retry: false) }
    await #expect(throws: (any Error).self) { try await second.remove(transfer) }
    try await second.prepare(other, retry: false)
    try await second.prepare(send, retry: true)
    try await first.remove(send)
    await #expect(throws: (any Error).self) { try await second.prepare(send, retry: true) }
    #expect(try await first.load(for: owner).messages == [other])
    try await first.prepare(transfer, retry: false)
    await #expect(throws: (any Error).self) { try await second.prepare(send, retry: true) }
    await #expect(throws: (any Error).self) { try await second.prepare(transfer, retry: true) }
    try await first.remove(other)
    #expect(try await second.load(for: owner).messages == [transfer])
}

@Test func `saved question actions survive a relaunch and never transfer control`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let q = SampleQuestion()
    let send = try await q.prepare(.reply([Reply(options: [1])]))
    let owner = q.sample.domain
    let first = temp.store
    try await first.prepare(send, retry: false)
    let second = temp.store
    let loaded = try await second.load(for: owner)
    #expect(loaded.messages.isEmpty)
    #expect(loaded.questions == [send])
    #expect(try await second.load(for: SampleChapter().domain).questions.isEmpty)
    try await second.prepare(send, retry: true)
    try await first.remove(send)
    await #expect(throws: (any Error).self) { try await second.prepare(send, retry: true) }

    let file = temp.directory.appending(path: send.filename)
    let data = try JSONEncoder().encode(send)
    var json = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
    let request = try #require(json["request"] as? [String: Any])
    for change in [["take_control": true] as [String: Any], ["action": ["action": "reply"]]] {
        json["request"] = request.merging(change) { _, new in new }
        try JSONSerialization.data(withJSONObject: json).write(to: file)
        let checked = try await second.load(for: owner)
        #expect(checked.questions.isEmpty)
        #expect(checked.unreadable == 1)
        await #expect(throws: (any Error).self) { try await second.prepare(send, retry: true) }
    }
}

@Test func `unreadable records cannot become a new message or a retry`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let store = temp.store
    let view = try SampleChapter().view()
    let send = try SavedSend(input: Submission(view, text: "Intact"), takingControl: false)
    let broken = try SavedSend(
        input: Submission(view, text: "Hello", attachments: [Attachment(ref: "lost")]),
        takingControl: false,
    )
    try await store.prepare(send, retry: false)
    await #expect(throws: (any Error).self) { try await store.prepare(broken, retry: false) }
    let invalid = temp.directory.appending(path: broken.input.id + ".json")
    try JSONEncoder().encode(broken).write(to: invalid)
    try JSONEncoder().encode(send).write(to: temp.directory.appending(path: newID() + ".json"))
    try Data("{".utf8).write(to: temp.directory.appending(path: newID() + ".json"))
    let recovered = try await store.load(for: view.target.domain)
    #expect(recovered.messages == [send])
    #expect(recovered.unreadable == 3)
}

@Test func `a busy outbox leaves the original safe to settle later`() async throws {
    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let store = temp.store
    let input = try Submission(SampleChapter().view(), text: "One copy")
    let send = SavedSend(input: input, takingControl: false)
    try await store.prepare(send, retry: false)
    let fd = open(temp.directory.path, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
    try #require(fd >= 0)
    defer { close(fd) }
    try #require(flock(fd, LOCK_EX | LOCK_NB) == 0)
    do {
        try await store.remove(send)
        Issue.record("removed a message while another launch held the outbox")
    } catch let DaemonError.unavailable(reason) {
        #expect(reason.contains("busy"))
    }
    try #require(flock(fd, LOCK_UN) == 0)
    #expect(try await store.load(for: input.target.domain).messages == [send])
    try await store.remove(send)
    #expect(try await store.load(for: input.target.domain).messages.isEmpty)
}
