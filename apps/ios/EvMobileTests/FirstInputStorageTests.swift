@testable import ev
@testable import EvKit
import Foundation
import Testing

@MainActor
struct FirstInputStorageTests {
    let directory = FileManager.default.temporaryDirectory.appending(path: "first-storage-\(UUID().uuidString)")
    let ref = SessionRef(server: URL(string: "http://127.0.0.1:9")!, id: "s")

    @Test func receiptsKeepImmutablePhotosAndSmallManifest() async throws {
        let store = FirstInputs(directory: directory)
        let files = FirstInputFiles(directory: directory)
        let bytes = Data(repeating: 42, count: 8192)
        let photo = StagedPhoto(bytes: bytes, mime: "image/png")
        let (id, kept) = await store.start(
            "plan",
            photos: [photo],
            id: "input",
            pairing: "pair",
            incarnation: "life",
            requiresPlanning: true,
            for: ref
        )
        #expect(kept)
        let before = try #require(files.read(ref))
        let set = try #require(before.photoSet)
        let manifest = try Data(contentsOf: files.manifest(ref))
        #expect(manifest.count < 4096)
        let receipt = SessionModel.PlanningReceipt(lineage: "journal", sequence: 1)
        try await store.confirmPlanning(receipt, id: id, life: "life", at: ref, pairing: "pair")
        let attachment = Attachment(ref: "blob", mime: "image/png")
        try await store.attach([attachment], to: id, life: "life", at: ref, pairing: "pair")
        try await store.markAttempted(
            id,
            life: "life",
            text: "plan",
            attachments: [attachment],
            planningReceipt: receipt,
            at: ref,
            pairing: "pair"
        )
        let after = try #require(files.read(ref))
        #expect(after.photoSet?.id == set.id)
        let pending = try #require(await FirstInputs(directory: directory).pending(ref, pairing: "pair"))
        #expect(pending.input.photos == [photo])
        #expect(pending.input.planningReceipt == receipt)
        #expect(pending.input.attempted)
        #expect(await store.pending(ref, pairing: "another") == nil)
        await store.settle(id, at: ref, expectedIncarnation: "other")
        #expect(await store.pending(ref, pairing: "pair") != nil)
        await store.settle(id, at: ref, expectedIncarnation: "life")
        #expect(await store.pending(ref, pairing: "pair") == nil)
        #expect(!FileManager.default.fileExists(atPath: files.manifest(ref).path(percentEncoded: false)))
    }

    @Test func legacyInlineMigratesAndMissingPayloadNeverOverwrites() async throws {
        let store = FirstInputs(directory: directory)
        let files = FirstInputFiles(directory: directory)
        let photo = StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")
        let input = FirstInput(
            id: "input",
            text: "hello",
            photos: [photo],
            expectedIncarnation: "life",
            attempted: false
        )
        let legacy = FirstInputs.Kept(server: ref.server, session: ref.id, input: input, at: .now, pairing: "pair")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try JSONEncoder().encode(legacy).write(to: files.manifest(ref), options: .atomic)
        #expect(await store.pending(ref, pairing: "pair")?.input == input)
        try await store.markAttempted(
            "input",
            life: "life",
            text: "hello",
            attachments: [],
            planningReceipt: nil,
            at: ref,
            pairing: "pair"
        )
        let record = try #require(files.read(ref))
        let set = try #require(record.photoSet)
        let root = directory.appending(path: files.manifest(ref).deletingPathExtension().lastPathComponent + ".photos")
        try FileManager.default.removeItem(at: root.appending(path: set.id.uuidString).appending(path: "0"))
        let saved = try Data(contentsOf: files.manifest(ref))
        #expect(await store.pending(ref, pairing: "pair") == nil)
        let result = await store.start("new", id: "new", pairing: "pair", incarnation: "life", for: ref)
        #expect(!result.kept)
        await #expect(throws: (any Error).self) {
            try await store.keep(FirstInput(id: "new", text: "new"), for: ref, pairing: "pair")
        }
        #expect(try Data(contentsOf: files.manifest(ref)) == saved)
    }

    @Test func interruptedPayloadLeavesOldManifestAndCleansOrphan() async throws {
        let store = FirstInputs(directory: directory)
        let files = FirstInputFiles(directory: directory)
        let original = FirstInput(
            id: "input",
            text: "hello",
            photos: [StagedPhoto(bytes: Data([1]), mime: "image/png")],
            expectedIncarnation: "life",
            attempted: false
        )
        try await store.keep(original, for: ref, pairing: "pair")
        let record = try #require(files.read(ref))
        let set = try #require(record.photoSet)
        let root = directory.appending(path: files.manifest(ref).deletingPathExtension().lastPathComponent + ".photos")
        let orphan = root.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: orphan, withIntermediateDirectories: true)
        try Data([99]).write(to: orphan.appending(path: "0"))
        #expect(await FirstInputs(directory: directory).pending(ref, pairing: "pair")?.input == original)
        try await store.markAttempted(
            "input",
            life: "life",
            text: "hello",
            attachments: [],
            planningReceipt: nil,
            at: ref,
            pairing: "pair"
        )
        #expect(!FileManager.default.fileExists(atPath: orphan.path(percentEncoded: false)))
        #expect(files.read(ref)?.photoSet?.id == set.id)
        #expect(await store.pending(ref, pairing: "pair")?.input.photos == original.photos)
    }

    @Test func failedPayloadWritePreservesPreviousManifest() async throws {
        let store = FirstInputs(directory: directory)
        let files = FirstInputFiles(directory: directory)
        let original = FirstInput(id: "old", text: "old")
        try await store.keep(original, for: ref, pairing: "pair")
        let saved = try Data(contentsOf: files.manifest(ref))
        let root = directory.appending(path: files.manifest(ref).deletingPathExtension().lastPathComponent + ".photos")
        try Data([0]).write(to: root)
        let next = FirstInput(id: "new", text: "new", photos: [StagedPhoto(bytes: Data([1]), mime: "image/png")])
        await #expect(throws: (any Error).self) {
            try await store.keep(next, for: ref, pairing: "pair")
        }
        #expect(try Data(contentsOf: files.manifest(ref)) == saved)
        #expect(await store.pending(ref, pairing: "pair")?.input == original)
    }

    @Test func replacementDeletesOnlyPreviousPayload() async throws {
        let store = FirstInputs(directory: directory)
        let files = FirstInputFiles(directory: directory)
        let photo = StagedPhoto(bytes: Data([1]), mime: "image/png")
        try await store.keep(FirstInput(id: "old", text: "old", photos: [photo]), for: ref)
        let old = try #require(files.read(ref)?.photoSet)
        let next = FirstInput(id: "new", text: "new", photos: [StagedPhoto(bytes: Data([2]), mime: "image/png")])
        try await store.keep(next, for: ref)
        let new = try #require(files.read(ref)?.photoSet)
        let root = directory.appending(path: files.manifest(ref).deletingPathExtension().lastPathComponent + ".photos")
        #expect(!FileManager.default
            .fileExists(atPath: root.appending(path: old.id.uuidString).path(percentEncoded: false)))
        #expect(FileManager.default
            .fileExists(atPath: root.appending(path: new.id.uuidString).path(percentEncoded: false)))
        await store.settle("old", at: ref)
        #expect(await store.pending(ref)?.input == next)
    }

    @Test func sameLengthCorruptionIsRejectedWhenOpeningPayload() async throws {
        let store = FirstInputs(directory: directory)
        let files = FirstInputFiles(directory: directory)
        let original = FirstInput(
            id: "input",
            text: "hello",
            photos: [StagedPhoto(bytes: Data([1, 2]), mime: "image/png")]
        )
        let created = await store.startTracked(
            original.text, photos: original.photos, id: original.id, pairing: "", incarnation: nil,
            planningReceipt: nil, requiresPlanning: false, for: ref
        )
        let ticket = try #require(created.ticket)
        #expect(await store.isIntact(ticket, at: ref))
        let set = try #require(files.read(ref)?.photoSet)
        let root = directory.appending(path: files.manifest(ref).deletingPathExtension().lastPathComponent + ".photos")
        try Data([9, 9]).write(to: root.appending(path: set.id.uuidString).appending(path: "0"))
        let manifest = try Data(contentsOf: files.manifest(ref))
        #expect(files.read(ref) != nil)
        #expect(await store.isCurrent(ticket, at: ref))
        #expect(await !store.isIntact(ticket, at: ref))
        #expect(await store.pending(ref) == nil)
        let retry = await store.startTracked(
            "hello", photos: original.photos, id: "input", pairing: "", incarnation: nil,
            planningReceipt: nil, requiresPlanning: false, for: ref
        )
        #expect(!retry.kept)
        #expect(!retry.created)
        await #expect(throws: (any Error).self) {
            try await store.keep(original, for: ref)
        }
        #expect(try Data(contentsOf: files.manifest(ref)) == manifest)
    }

    @Test func existingInputRequiresTheSamePayloadAtHandoff() async throws {
        let store = FirstInputs(directory: directory)
        let photo = StagedPhoto(bytes: Data([1]), mime: "image/png")
        let original = FirstInput(id: "input", text: "hello", photos: [photo], requiresPlanning: true)
        try await store.keep(original, for: ref, pairing: "pair")
        let matching = await store.startTracked(
            "hello", photos: [photo], id: "input", pairing: "pair", incarnation: nil,
            planningReceipt: nil, requiresPlanning: true, for: ref
        )
        #expect(matching.kept && !matching.created)
        for candidate in [
            FirstInput(id: "input", text: "different", photos: [photo], requiresPlanning: true),
            FirstInput(
                id: "input",
                text: "hello",
                photos: [StagedPhoto(bytes: Data([2]), mime: "image/png")],
                requiresPlanning: true
            ),
            FirstInput(id: "input", text: "hello", photos: [photo], requiresPlanning: false),
        ] {
            let result = await store.startTracked(
                candidate.text, photos: candidate.photos, id: "input", pairing: "pair", incarnation: nil,
                planningReceipt: nil, requiresPlanning: candidate.requiresPlanning, for: ref
            )
            #expect(!result.kept && !result.created)
        }
        #expect(await store.pending(ref, pairing: "pair")?.input == original)
    }

    @Test func rollbackOnlyRemovesUnchangedCreatedRecordAndLeavesPendingStart() async throws {
        let pendingDir = directory.appending(path: "starts")
        let starts = PendingStarts(directory: pendingDir, inbox: nil)
        let firsts = FirstInputs(directory: directory.appending(path: "firsts"), starts: starts)
        var attempt = Attempt(machine: ref.server, id: ref.id, place: .ownFolder, project: nil)
        attempt.settings = StartSettings(provider: "codex", model: "model", effort: "low")
        attempt.pairing = Endpoint(baseURL: ref.server, token: "", pairing: "pair")
        attempt.prompt = Draft(text: "hello", revision: 1)
        attempt.photos = [StartPhoto(photo: Composer.Photo(bytes: Data([1]), mime: "image/png"))]
        try await starts.save(#require(PendingStart(attempt)))
        let result = await firsts.startTracked(
            "hello", photos: attempt.photos.map(\.staged), id: attempt.firstInput, pairing: "pair", incarnation: "life",
            planningReceipt: nil, requiresPlanning: false, for: ref
        )
        let ticket = try #require(result.ticket)
        #expect(await firsts.isCurrent(ticket, at: ref))
        await firsts.rollback(ticket, at: ref)
        #expect(await firsts.pending(ref, pairing: "pair") == nil)
        #expect(await starts.all().count == 1)
    }

    @Test func rollbackRetainsReplacementAndChangedMetadata() async throws {
        let store = FirstInputs(directory: directory)
        let result = await store.startTracked(
            "hello",
            photos: [],
            id: "input",
            pairing: "pair",
            incarnation: "life",
            planningReceipt: nil,
            requiresPlanning: true,
            for: ref
        )
        let ticket = try #require(result.ticket)
        let receipt = SessionModel.PlanningReceipt(lineage: "journal", sequence: 1)
        try await store.confirmPlanning(receipt, id: "input", life: "life", at: ref, pairing: "pair")
        #expect(await store.isCurrent(ticket, at: ref))
        await store.rollback(ticket, at: ref)
        #expect(await store.pending(ref, pairing: "pair")?.input.planningReceipt == receipt)
        let replacement = FirstInput(id: "input", text: "new", expectedIncarnation: "life", requiresPlanning: true)
        try await store.keep(replacement, for: ref, pairing: "pair")
        #expect(await !store.isCurrent(ticket, at: ref))
        await store.rollback(ticket, at: ref)
        #expect(await store.pending(ref, pairing: "pair")?.input == replacement)
    }

    @Test func relaunchReclaimsAbandonedPhotoSetsWithoutTouchingLiveOrUnreadableRecords() async throws {
        let files = FirstInputFiles(directory: directory)
        let manager = FileManager.default
        let store = FirstInputs(directory: directory)
        let input = FirstInput(id: "input", text: "hello", photos: [StagedPhoto(bytes: Data([1]), mime: "image/png")])
        func root(_ ref: SessionRef) -> URL {
            directory.appending(path: files.manifest(ref).deletingPathExtension().lastPathComponent + ".photos")
        }

        try await store.keep(input, for: ref)
        let staged = SessionRef(server: ref.server, id: "staged")
        let retired = SessionRef(server: ref.server, id: "retired")
        let unreadable = SessionRef(server: ref.server, id: "unreadable")
        for session in [staged, retired, unreadable] {
            try await store.keep(input, for: session)
        }
        // Interrupted before publishing a first manifest, or after unlinking it at settlement.
        try manager.removeItem(at: files.manifest(staged))
        try manager.removeItem(at: files.manifest(retired))
        try Data("unreadable".utf8).write(to: files.manifest(unreadable))
        // An interrupted replacement can also leave a second set beside a valid one.
        let extra = root(ref).appending(path: UUID().uuidString)
        try manager.createDirectory(at: extra, withIntermediateDirectories: false)
        let reopened = FirstInputs(directory: directory)
        #expect(await reopened.pending(ref)?.input == input)
        for orphan in [root(staged), root(retired), extra] {
            #expect(!manager.fileExists(atPath: orphan.path(percentEncoded: false)))
        }
        #expect(manager.fileExists(atPath: root(unreadable).path(percentEncoded: false)))
    }

    @Test func photoManifestIsNotReadableAsAnOldTextOnlyRecord() async throws {
        let files = FirstInputFiles(directory: directory)
        let store = FirstInputs(directory: directory)
        let input = FirstInput(id: "input", text: "hello", photos: [StagedPhoto(bytes: Data([1]), mime: "image/png")])
        try await store.keep(input, for: ref)
        let data = try Data(contentsOf: files.manifest(ref))
        #expect((try? JSONDecoder().decode(FirstInputs.Kept.self, from: data)) == nil)
        #expect(await store.pending(ref)?.input == input)
    }

    @Test func earlierPhotoManifestIsMadeSafeBeforeReturningIt() async throws {
        let store = FirstInputs(directory: directory)
        let files = FirstInputFiles(directory: directory)
        let input = FirstInput(id: "input", text: "hello", photos: [StagedPhoto(bytes: Data([1]), mime: "image/png")])
        try await store.keep(input, for: ref)
        let url = files.manifest(ref)
        var json = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        json["input"] = json.removeValue(forKey: "payload")
        try JSONSerialization.data(withJSONObject: json).write(to: url, options: .atomic)
        #expect(try JSONDecoder().decode(FirstInputs.Kept.self, from: Data(contentsOf: url)).input.photos.isEmpty)
        #expect(await store.pending(ref)?.input == input)
        #expect((try? JSONDecoder().decode(FirstInputs.Kept.self, from: Data(contentsOf: url))) == nil)
    }
}
