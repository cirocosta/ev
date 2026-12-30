@testable import AssistantKit
import EvKit
import Foundation
import Testing

private func decodeChapter(id: String = newID(), extra: String) throws -> Chapter {
    let source = """
    {"id":"\(id)","incarnation":"\(newID())","status":"idle","assistant":{"chapter":3\(extra)}}
    """
    return try JSONDecoder().decode(Chapter.self, from: Data(source.utf8))
}

@Test func `an omitted owner alone means default`() throws {
    #expect(try decodeChapter(extra: "").owner == .primary)
    let owner = newID()
    let named = try decodeChapter(extra: #","owner":"\#(owner)""#)
    #expect(named.owner == .named(owner))
    #expect(named.number == 3)
    for invalid in ["null", #""default""#, #""bad/path""#, "12"] {
        #expect(throws: (any Error).self) {
            try decodeChapter(extra: #","owner":\#(invalid)"#)
        }
    }
}

@Test func `named and default open different routes`() {
    let id = newID()
    #expect(ConversationID.primary.openPath == "/v1/assistant")
    #expect(ConversationID.named(id).openPath == "/v1/assistants/\(id)/open")
}

private let testSocket = ProcessInfo.processInfo.environment["EV_MAC_TEST_SOCKET"]

/// Run on a dedicated scratch server. The test creates one named assistant.
@Test(.enabled(if: testSocket != nil))
func `catalog and revision guards`() async throws {
    guard let testSocket else { return }
    let daemon = Daemon(socket: testSocket)
    let before = try await daemon.catalog()
    let first = try await daemon.http.sessions(ifNoneMatch: nil)
    let tag = try #require(first.tag)
    let same = try await daemon.http.sessions(ifNoneMatch: tag)
    #expect(same.tag == tag)
    #expect(same.data == nil)
    let request = NewAssistant(name: "Test assistant", project: nil, instructions: "Read only.")
    let domain = before.host.owner
    let created = try await daemon.create(request, on: domain)
    #expect(created.id == request.id)
    let changed = try await daemon.rename(created, to: "Test assistant 2", on: domain)
    #expect(changed.name == "Test assistant 2")
    #expect(try await daemon.create(request, on: domain) == changed)
    do {
        _ = try await daemon.save(created, instructions: "Stale edit", on: domain)
        Issue.record("saved stale instructions")
    } catch DaemonError.refused(409, _, "assistant_revision_mismatch", _) {}
    let saved = try await daemon.save(changed, instructions: "Ask me first.", on: domain)
    let chapter = try await daemon.open(.named(created.id), on: domain)
    let after = try await daemon.catalog(reusing: before)
    #expect(after.primary?.id == before.primary?.id)
    #expect(after.chapter(for: .named(created.id))?.id == chapter.id)
    #expect(after.named.first { $0.config.id == created.id }?.config == saved)
    #expect(chapter.owner == .named(created.id))
    let target = Target(domain: domain, chapter: chapter)
    try await checkControl(daemon, chapter: chapter, target: target)
    try await checkModel(daemon, chapter: chapter, target: target)
    try await checkPhoto(daemon, target: target)
}

private func checkModel(_ daemon: Daemon, chapter: Chapter, target: Target) async throws {
    let providers = try await daemon.modelProviders(on: target.domain)
    let stream = daemon.follow(domain: target.domain, chapter: chapter)
    let initial = try await stream.first { _ in true }
    guard case let .conversation(view) = initial else {
        Issue.record("no initial settings")
        return
    }
    let provider = try #require(providers.first { $0.id == view.settings.choice.provider })
    let model = try #require(provider.catalog.models.first { $0 != view.settings.choice.model })
    let next = ModelSelection(
        choice: ModelChoice(provider: provider.id, model: model),
        effort: provider.catalog.efforts(for: model).first ?? view.settings.effort,
    )
    let stale = try decodeChapter(id: chapter.id, extra: "")
    do {
        let wrong = Target(domain: target.domain, chapter: stale)
        _ = try await daemon.configure(wrong, from: view.settings, to: next)
        Issue.record("changed the model on a different incarnation")
    } catch DaemonError.refused(409, _, "session_incarnation_mismatch", _) {}
    let other = Daemon(socket: daemon.socket)
    try await other.claim(target)
    do {
        _ = try await daemon.configure(target, from: view.settings, to: next)
        Issue.record("changed the model while another client had control")
    } catch DaemonError.refused(409, "not_controller", _, _) {}
    try await other.release(target)
    let seq = try await daemon.configure(target, from: view.settings, to: next)
    #expect(seq == view.cursor + 1)
    let replay = try await daemon.follow(domain: target.domain, chapter: chapter).first { _ in true }
    guard case let .conversation(updated) = replay else {
        Issue.record("no updated settings")
        return
    }
    #expect(updated.cursor >= seq)
    #expect(updated.target == target)
    #expect(updated.settings == next)
    #expect(updated.controller.isEmpty)
}

private func checkControl(_ daemon: Daemon, chapter: Chapter, target: Target) async throws {
    struct Status: Decodable { let controller: String }
    let initial: Status = try await daemon.read(target.path)
    let update = try await daemon.follow(domain: target.domain, chapter: chapter).first { _ in true }
    guard case let .conversation(current) = update else {
        Issue.record("no live assistant chapter")
        return
    }
    #expect(current.target == target)
    #expect(current.cursor >= 1)
    #expect(!current.closed)
    #expect(current.controller == initial.controller)
    let final: Status = try await daemon.read(target.path)
    #expect(final.controller == initial.controller)

    let other = Daemon(socket: daemon.socket)
    try await other.claim(target)
    let input = try Submission(current, text: "Reply only with ready. Use no tools.")
    #expect(await daemon.submit(input) == .needsControl)
    let controlled: Status = try await daemon.read(target.path)
    #expect(controlled.controller == other.client)
    try await daemon.claim(target)
    try await other.release(target)
    let transferred: Status = try await daemon.read(target.path)
    #expect(transferred.controller == daemon.client)
    try await daemon.release(target)
    let released: Status = try await daemon.read(target.path)
    #expect(released.controller.isEmpty)
}

@MainActor private func checkPhoto(_ daemon: Daemon, target: Target) async throws {
    let image = FileManager.default.temporaryDirectory.appendingPathComponent(newID() + ".png")
    let pixel = try #require(Data(
        base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
    ))
    try pixel.write(to: image, options: .withoutOverwriting)
    defer { try? FileManager.default.removeItem(at: image) }
    let attachment = try await daemon.upload(image, to: target)
    #expect(attachment.size == pixel.count)
    #expect(attachment.name == image.lastPathComponent)
    let result = try await daemon.thumbnail(attachment, in: target)
    #expect(result.width == 1)
    #expect(result.height == 1)

    let temp = TemporaryOutbox()
    defer { withExtendedLifetime(temp) {} }
    let draft = Draft(target: target, outbox: temp.store)
    draft.attach([.screenshot(pixel)], via: daemon)
    draft.text = "Still typing"
    draft.attach([.file(image), .screenshot(pixel)], via: daemon)
    #expect(!draft.busy && draft.uploading)
    #expect(draft.availableSlots == 5)
    draft.attach(Array(repeating: .screenshot(pixel), count: 6), via: daemon)
    #expect(draft.notice?.contains("eight") == true)
    for _ in 0 ..< 500 where draft.uploading {
        try await Task.sleep(for: .milliseconds(10))
    }
    #expect(!draft.uploading)
    #expect(draft.text == "Still typing")
    #expect(draft.attachments.map(\.name) == ["Screenshot 1.png", image.lastPathComponent, "Screenshot 2.png"])
    #expect(draft.attachments.allSatisfy { $0.ref == attachment.ref })
}
