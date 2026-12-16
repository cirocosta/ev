@testable import ev
import EvKit
import Foundation
import Testing

@MainActor
struct PendingStartRetirementTests {
    let directory = FileManager.default.temporaryDirectory.appending(path: "retirement-\(UUID())")
    let server = URL(string: "http://127.0.0.1:9")!

    func start() throws -> PendingStart {
        var attempt = Attempt.next(after: nil, place: .ownFolder, project: "p", chosen: nil, target: server)
        let photo = Composer.Photo(bytes: Data([1]), mime: "image/png")
        _ = attempt.confirms(
            StartSettings(provider: "codex", model: "model", effort: "low"), projectID: nil,
            permissions: "full-access", prompt: Draft(text: "hello", revision: 1),
            photos: [StartPhoto(photo: photo)], issues: []
        )
        attempt.pairing = Endpoint(baseURL: server, token: "token", pairing: "pair")
        return try #require(PendingStart(attempt))
    }

    @Test func failedRemovalKeepsReceiptAndRetryRemovesRecord() async throws {
        let pending = try start()
        let failing = PendingStarts(directory: directory, inbox: nil, removeRecord: { _ in
            throw CocoaError(.fileWriteNoPermission)
        })
        try await failing.save(pending)
        #expect(await failing.retire(server: server, session: pending.session) != nil)
        #expect(await failing.all().isEmpty)
        let receipt = try #require(await failing.retired().first)
        #expect(receipt.firstInput == pending.firstInput)
        let cold = PendingStarts(directory: directory, inbox: nil)
        #expect(await cold.all().isEmpty)
        _ = await cold.retry(receipt)
        #expect(await cold.retired().isEmpty)
        #expect(await cold.all().isEmpty)
    }

    @Test func unreadableRecordIsNotTreatedAsAbsent() async throws {
        let pending = try start()
        let starts = PendingStarts(directory: directory, inbox: nil)
        try await starts.save(pending)
        let record = try #require(FileManager.default
            .contentsOfDirectory(at: directory, includingPropertiesForKeys: nil).first { $0.pathExtension == "json" })
        try Data("invalid".utf8).write(to: record)
        #expect(await !starts.settle(server: server, session: pending.session, input: pending.firstInput))
        #expect(await starts.retire(server: server, session: pending.session) == nil)
        #expect(FileManager.default.fileExists(atPath: record.path()))
    }

    @Test func receiptCannotDeleteOrHideANewStartThroughSave() async throws {
        let pending = try start()
        let starts = PendingStarts(directory: directory, inbox: nil, removeRecord: { _ in
            throw CocoaError(.fileWriteNoPermission)
        })
        try await starts.save(pending)
        _ = await starts.retire(server: server, session: pending.session)
        let receipt = try #require(await starts.retired().first)
        await #expect(throws: CocoaError.self) {
            try await starts.save(pending)
        }
        // Simulate an older client replacing the record at the same key.
        let record = try #require(FileManager.default.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: nil
        )
        .first { $0.pathExtension == "json" })
        let endpoint = Endpoint(baseURL: server, token: "token", pairing: "pair")
        var newer = try #require(pending.attempt(pairing: endpoint))
        newer.firstInput = "new-input"
        try JSONEncoder().encode(#require(PendingStart(newer))).write(to: record)
        _ = await PendingStarts(directory: directory, inbox: nil).retry(receipt)
        #expect(FileManager.default.fileExists(atPath: record.path()))
        #expect(await starts.retired().isEmpty)
        #expect(await starts.all().first?.firstInput == "new-input")
    }

    @Test func retryPreservesCorruptAndMismatchedRecords() async throws {
        let pending = try start()
        let starts = PendingStarts(directory: directory, inbox: nil, removeRecord: { _ in })
        try await starts.save(pending)
        _ = await starts.retire(server: server, session: pending.session)
        let receipt = try #require(await starts.retired().first)
        let record = try #require(FileManager.default.contentsOfDirectory(
            at: directory, includingPropertiesForKeys: nil
        ).first { $0.pathExtension == "json" })
        let original = try Data(contentsOf: record)
        try Data("invalid".utf8).write(to: record)
        let cold = PendingStarts(directory: directory, inbox: nil)
        _ = await cold.retry(receipt)
        #expect(try Data(contentsOf: record) == Data("invalid".utf8))
        var json = try #require(JSONSerialization.jsonObject(with: original) as? [String: Any])
        var payload = try #require(json["payload"] as? [String: Any])
        payload["session"] = "different-session"
        json["payload"] = payload
        try JSONSerialization.data(withJSONObject: json).write(to: record)
        _ = await cold.retry(receipt)
        #expect(FileManager.default.fileExists(atPath: record.path()))
        #expect(await cold.retired().count == 1)
    }

    @Test func legacyReceiptDoesNotRemoveSurvivingRecord() async throws {
        let pending = try start()
        let starts = PendingStarts(directory: directory, inbox: nil, removeRecord: { _ in })
        try await starts.save(pending)
        _ = await starts.retire(server: server, session: pending.session)
        let receiptFile = try #require(FileManager.default.contentsOfDirectory(
            at: directory, includingPropertiesForKeys: nil
        ).first { $0.pathExtension == "retired" })
        var json = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: receiptFile)) as? [String: Any])
        json.removeValue(forKey: "firstInput")
        try JSONSerialization.data(withJSONObject: json).write(to: receiptFile)
        let cold = PendingStarts(directory: directory, inbox: nil)
        let receipt = try #require(await cold.retired().first)
        _ = await cold.retry(receipt)
        #expect(await cold.retired().count == 1)
        #expect(await cold.all().isEmpty)
        #expect(try FileManager.default.contentsOfDirectory(atPath: directory.path())
            .contains { $0.hasSuffix(".json") })
    }

    @Test func retryKeepsChangedPayloadWithSameInput() async throws {
        let pending = try start()
        let starts = PendingStarts(directory: directory, inbox: nil, removeRecord: { _ in })
        try await starts.save(pending)
        _ = await starts.retire(server: server, session: pending.session)
        let receipt = try #require(await starts.retired().first)
        let record = try #require(FileManager.default.contentsOfDirectory(
            at: directory, includingPropertiesForKeys: nil
        ).first { $0.pathExtension == "json" })
        var json = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: record)) as? [String: Any])
        var payload = try #require(json["payload"] as? [String: Any])
        payload["text"] = "changed"
        json["payload"] = payload
        try JSONSerialization.data(withJSONObject: json).write(to: record)
        let cold = PendingStarts(directory: directory, inbox: nil)
        _ = await cold.retry(receipt)
        #expect(await cold.all().first?.text == "changed")
        #expect(await cold.retired().isEmpty)
    }
}
