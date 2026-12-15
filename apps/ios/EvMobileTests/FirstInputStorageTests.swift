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
        try await store.keep(original, for: ref)
        let set = try #require(files.read(ref)?.photoSet)
        let root = directory.appending(path: files.manifest(ref).deletingPathExtension().lastPathComponent + ".photos")
        try Data([9, 9]).write(to: root.appending(path: set.id.uuidString).appending(path: "0"))
        let manifest = try Data(contentsOf: files.manifest(ref))
        #expect(files.read(ref) != nil)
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
}
