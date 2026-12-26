@testable import ev
import EvKit
import Foundation
import Synchronization
import Testing

private final class PhotoReads: Sendable {
    private let paths = Mutex<[URL]>([])

    func read(_ url: URL) throws -> Data {
        paths.withLock { $0.append(url) }
        return try Data(contentsOf: url)
    }

    var files: [URL] {
        paths.withLock { $0 }
    }
}

/// An inbox with one share of two photos, and a start of the first,
/// handed off: its first message is kept by `FirstInputs`.
private struct HandedOff {
    let root: URL
    let inbox: ShareInbox
    let photo: URL
    let other: URL
    let starts: PendingStarts
    let firsts: FirstInputs
    let attempt: Attempt
}

/// A photo start is on disk before its create request (#1568), and a
/// relaunch resumes that same attempt: same id, server, pairing, first
/// input and request, or nothing at all.
@MainActor
struct PendingStartTests {
    let directory = FileManager.default.temporaryDirectory.appending(path: "pending-starts-\(UUID().uuidString)")
    let firstsDirectory = FileManager.default.temporaryDirectory.appending(path: "firsts-\(UUID().uuidString)")
    let server = URL(string: "http://127.0.0.1:9")!
    let repository = EvClient.Repository(url: "https://github.com/cirocosta/ev", branch: "main")
    var pairing: Endpoint {
        Endpoint(baseURL: server, token: "first-token", pairing: "pairing-1")
    }

    func sent(photos: Int, issues: [EvClient.GitHubIssueInput] = []) -> Attempt {
        var attempt = Attempt.next(
            after: nil, place: .repositories([repository]), project: "p",
            labels: [SessionLabel(named: "release")], chosen: nil, target: server
        )
        let photo = Composer.Photo(bytes: Data([1, 2, 3]), mime: "image/png")
        _ = attempt.confirms(
            StartSettings(provider: "codex", model: "gpt-6.2-sol", effort: "low"), projectID: "pid",
            permissions: "full-access", prompt: Draft(text: "/plan look", revision: 4),
            photos: Array(repeating: StartPhoto(photo: photo), count: photos), issues: issues
        )
        attempt.pairing = pairing
        return attempt
    }

    func issue(_ number: Int) throws -> EvClient.GitHubIssueInput {
        try #require(EvClient.GitHubIssueInput(
            number: number, address: "https://github.com/cirocosta/ev/issues/\(number)",
            repository: GitHub.Repository(owner: "cirocosta", name: "ev")
        ))
    }

    /// Remove A, add B, then resume after a lost create reply or a failed
    /// upload: the saved A and the shown B differ, so nothing goes until
    /// the person chooses; Use Draft sends B under the same id.
    @Test func aResumeWaitsForAChoiceWhenTheDraftChanged() {
        var saved = sent(photos: 1)
        let photoA = saved.photos[0]
        let draft = Draft(text: "/plan look", revision: 4)
        #expect(!ResumePayload.differs(saved, draft: draft, photos: [photoA]), "unchanged: resume at once")
        let photoB = StartPhoto(photo: Composer.Photo(bytes: Data([9]), mime: "image/png"))
        #expect(ResumePayload.differs(saved, draft: draft, photos: [photoB]), "A removed, B added")
        #expect(ResumePayload.differs(saved, draft: Draft(text: "/plan look again", revision: 5), photos: [photoA]))

        let (id, input) = (saved.id, saved.firstInput)
        ResumePayload.useDraft(&saved, draft: draft, photos: [photoB])
        #expect(saved.id == id && saved.firstInput == input, "the pinned create and input ids stay")
        #expect(saved.photos.map(\.id) == [photoB.id] && !saved.photos.contains(photoA))
    }

    @Test func repeatedUncertainCreateOffersUnboundRecoveryAndRetiresItsStart() async throws {
        var attempt = sent(photos: 1)
        attempt.uncertain = true
        let ref = SessionRef(server: server, id: attempt.id)
        let firsts = FirstInputs(directory: firstsDirectory)
        let starts = PendingStarts(directory: directory)
        try await starts.save(#require(PendingStart(attempt)))
        let message = try #require(attempt.prompt?.message)
        let written = try #require(await StartPairing.keep(
            message, photos: attempt.photos.map(\.staged), for: ref,
            after: attempt, in: firsts, current: { pairing }
        ))
        let other = Endpoint(baseURL: server, token: "other", pairing: "other")
        #expect(await !StartPairing.recoverUnbound(
            attempt, at: ref, written: written, firsts: firsts, starts: starts, current: { other }
        ))
        #expect(await starts.retire(
            server: server, session: attempt.id, input: attempt.firstInput, pairing: "other"
        ) == nil)
        #expect(await starts.all().count == 1)
        #expect(await StartPairing.recoverUnbound(
            attempt, at: ref, written: written, firsts: firsts, starts: starts, current: { pairing }
        ))
        let reopened = FirstInputs(directory: firstsDirectory)
        let recovered = try #require(await reopened.pending(ref, pairing: pairing.pairing)?.input)
        #expect(recovered.expectedIncarnation == nil && recovered.attempted)
        #expect(recovered.text == attempt.prompt?.message && recovered.photos == attempt.photos.map(\.staged))
        #expect(await starts.all().isEmpty)
        let started = Started(ref: ref, message: "", pairing: pairing, recovers: true)
        let model = SessionModel(
            client: EvClient(endpoint: pairing), id: started.ref.id, info: nil,
            first: started.message, firstID: started.input, recovers: started.recovers, firsts: firsts,
            submit: { _ in Issue.record("recovery must not send by itself") }
        )
        await model.recoverFirst()
        #expect(model.recovered == recovered)
        #expect(model.outgoing.isEmpty)
    }

    /// After a relaunch the saved message is shown against an empty
    /// draft: Start waits for the choice.
    @Test func aRestoredStartAsksBeforeItGoes() throws {
        let pending = try #require(PendingStart(sent(photos: 1)))
        let restored = try #require(pending.attempt(pairing: pairing))
        #expect(restored.restored)
        #expect(ResumePayload.differs(restored, draft: Draft(text: "", revision: 0), photos: []))
    }

    @Test func onlyAPhotoStartIsKept() {
        #expect(PendingStart(sent(photos: 0)) == nil)
        #expect(PendingStart(sent(photos: 2))?.photos.count == 2)
    }

    /// The whole request survives a relaunch: create id, first input id,
    /// typed issues, place and settings.
    @Test func aPendingStartSurvivesARelaunchAndResumesTheSameAttempt() async throws {
        let original = try sent(photos: 1, issues: [issue(12), issue(13)])
        let pending = try #require(PendingStart(original))
        try await PendingStarts(directory: directory).save(pending)

        // a new process: a new store over the same directory.
        let found = await PendingStarts(directory: directory).all()
        #expect(found == [pending])
        let resumed = try #require(found[0].attempt(pairing: pairing))
        #expect(resumed.id == original.id && resumed.machine == server)
        #expect(resumed.firstInput == original.firstInput)
        #expect(resumed.issues == original.issues && resumed.issues.map(\.number) == [12, 13])
        #expect(resumed.place == original.place && resumed.project == "p" && resumed.projectID == "pid")
        #expect(resumed.labels == [SessionLabel(named: "release")])
        #expect(resumed.settings == original.settings && resumed.permissions == "full-access")
        #expect(resumed.prompt?.message == "look" && resumed.prompt?.mode == .plan)
        #expect(resumed.photos.map(\.staged) == [StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")])
        #expect(resumed.uncertain && resumed.pairing == pairing)

        await PendingStarts(directory: directory).remove(server: server, session: original.id)
        #expect(await PendingStarts(directory: directory).all().isEmpty)
    }

    @Test func aRestoredStartMatchesTheLabelsItShows() throws {
        var original = sent(photos: 1)
        let selected = SessionLabel(
            id: "project:" + String(repeating: "a", count: 32), name: "release"
        )
        let other = SessionLabel(
            id: "project:" + String(repeating: "b", count: 32), name: "release"
        )
        original.labels = [selected] // resolved on the receiving machine before sending
        let stored = try #require(PendingStart(original))
        let restored = try #require(stored.attempt(pairing: pairing))
        #expect(restored.matches(
            place: original.place, project: original.project, labels: [selected], live: false, chosen: server
        ))
        #expect(!restored.matches(
            place: original.place, project: original.project, labels: [other], live: false, chosen: server
        ))
        #expect(restored.labels == [selected])
    }

    /// A start an earlier version kept says nothing of labels, and is
    /// sent again without the field.
    @Test func aStartKeptBeforeLabelsHasNone() throws {
        let kept = try JSONEncoder().encode(#require(PendingStart(sent(photos: 1))))
        var record = try #require(JSONSerialization.jsonObject(with: kept) as? [String: Any])
        #expect(record.removeValue(forKey: "labels") != nil)
        let older = try JSONDecoder().decode(
            PendingStart.self, from: JSONSerialization.data(withJSONObject: record)
        )
        let resumed = try #require(older.attempt(pairing: pairing))
        #expect(resumed.labels == nil && resumed.projectID == "pid")
    }

    /// The same address paired again under another token is another
    /// owner: the start is not restored there, nor its first message
    /// offered, so nothing is created or uploaded.
    @Test func anotherPairingAtTheSameAddressGetsNothing() async throws {
        let original = sent(photos: 1)
        let starts = PendingStarts(directory: directory)
        try await starts.save(#require(PendingStart(original)))
        let other = Endpoint(baseURL: server, token: "first-token", pairing: "pairing-2")
        #expect(PendingStart(original)?.attempt(pairing: other) == nil)
        let model = SessionsModel(clients: [EvClient(endpoint: other)])
        let firsts = FirstInputs(directory: firstsDirectory, starts: starts)
        #expect(await starts.offered(in: model, firsts: firsts) == nil, "not offered on the new pairing")
        #expect(await starts.all().count == 1, "kept for the pairing it belongs to")

        let ref = SessionRef(server: server, id: original.id)
        _ = await firsts.start(FirstInput(id: original.firstInput, text: "look"), pairing: pairing.pairing, for: ref)
        #expect(await firsts.pending(ref, pairing: other.pairing) == nil)
        #expect(await firsts.pending(ref, pairing: pairing.pairing) != nil)
    }
}

// MARK: - Handoff and shared-file recovery

extension PendingStartTests {
    /// A start handed off before the app ended lets its shared photos go
    /// as a page does (#1893): claimed before the cleanup is awaited, so
    /// no New Session page takes them back while it is held, and a file
    /// the cleanup could neither remove nor record stays taken.
    @Test func aRecoveredHandoffClaimsItsSharedFilesFirst() async throws {
        let s = try await handedOff()
        let removing = Mutex(false)
        let resume = DispatchSemaphore(value: 0)
        let starts = PendingStarts(directory: directory, inbox: s.inbox, removeRecord: { url in
            removing.withLock { $0 = true }
            _ = resume.wait(timeout: .now() + 5)
            try FileManager.default.removeItem(at: url)
        })
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        let offered = Task {
            await starts.offered(in: model, firsts: s.firsts) { $0 } // neither removed nor recorded
        }
        defer { resume.signal() }
        try #require(await waitForDelivery { removing.withLock { $0 } })
        let otherPage = ShareIntake(inbox: s.inbox)
        #expect(await otherPage.claim(room: 2) == [s.other], "the handed-off photo belongs to recovery")
        resume.signal()
        #expect(await offered.value == nil)
        #expect(ShareIntake.isClaimed(s.photo), "a file neither removed nor recorded was given back")
    }

    private func handedOff() async throws -> HandedOff {
        let root = FileManager.default.temporaryDirectory.appending(path: "share-\(UUID().uuidString)")
        let inbox = ShareInbox(root: root)
        var share = try inbox.stage()
        for name in ["a", "b"] {
            let source = root.deletingLastPathComponent().appending(path: "src-\(name)-\(UUID().uuidString)")
            try Data("picture \(name)".utf8).write(to: source)
            try share.add(fileAt: source)
        }
        try share.publish()
        let waiting = inbox.waiting()
        var attempt = sent(photos: 1)
        attempt.photos[0].source = waiting[0]
        let starts = PendingStarts(directory: directory, inbox: inbox)
        try await starts.save(#require(PendingStart(attempt, inbox: inbox)))
        let firsts = FirstInputs(directory: firstsDirectory, starts: starts)
        _ = await firsts.start(
            FirstInput(id: attempt.firstInput, text: "look"),
            pairing: pairing.pairing,
            for: SessionRef(server: server, id: attempt.id)
        )
        return HandedOff(
            root: root, inbox: inbox, photo: waiting[0], other: waiting[1], starts: starts, firsts: firsts,
            attempt: attempt
        )
    }

    /// [dot]'s case on #1941, the recovery path: the start's record goes
    /// while its photo's cleanup is held, and the app is killed there. A
    /// cold launch, with no claims in memory, reads the inbox from disk:
    /// the handed-off photo stays hidden, the other is still offered, and
    /// the first input is not replayed as a start.
    @Test func aKillDuringARecoveredCleanupKeepsThePhotoHidden() async throws {
        let s = try await handedOff()
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        let held = Task {
            await s.starts.offered(in: model, firsts: s.firsts, inbox: s.inbox) { files in
                try? await Task.sleep(for: .seconds(3600)) // killed here
                return files
            }
        }
        for _ in 0 ..< 500 where await !s.starts.all().isEmpty {
            try await Task.sleep(for: .milliseconds(2))
        }
        #expect(await s.starts.all().isEmpty)
        let cold = ShareInbox(root: s.root)
        #expect(cold.waiting() == [s.other], "the handed-off photo is offered again")
        #expect(await PendingStarts(directory: directory, inbox: cold).offered(in: model, firsts: s.firsts) == nil)
        held.cancel()
    }

    /// The other path: the session settles the first input, which settles
    /// the start, and no cleanup ran at all before the app ended.
    @Test func aSettledHandoffKeepsThePhotoHidden() async throws {
        let s = try await handedOff()
        await s.firsts.settle(s.attempt.firstInput, at: SessionRef(server: server, id: s.attempt.id))
        #expect(await s.starts.all().isEmpty)
        #expect(ShareInbox(root: s.root).waiting() == [s.other], "the handed-off photo is offered again")
    }

    /// Neither removed nor marked: the share's folder refuses unlinks and
    /// the markers cannot be written. The start stays on disk for its
    /// cleanup alone, and is never offered for its input again.
    @Test func aCleanupThatCannotMarkKeepsACleanupOnlyStart() async throws {
        let s = try await handedOff()
        let folder = s.photo.deletingLastPathComponent()
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: folder.path())
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: folder.path()) }
        try Data().write(to: s.root.appending(path: ".acknowledged.d"))
        await s.firsts.settle(s.attempt.firstInput, at: SessionRef(server: server, id: s.attempt.id))
        let name = try #require(s.inbox.name(of: s.photo))
        #expect(await s.starts.retired().map(\.sources) == [[name]], "the only record of the photo's cleanup went")
        #expect(await s.starts.all().isEmpty, "still offered as a start")
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        #expect(await s.starts.offered(in: model, firsts: s.firsts, inbox: s.inbox) { $0 } == nil)
        #expect(ShareIntake.isClaimed(s.photo), "a photo no cleanup could retire was given back")
    }

    /// Retiring a start with eight 1 MiB photos (#1893 review): the
    /// record that makes it authoritative is a small receipt, and the
    /// start with its photo bytes is never written again. Here no marker
    /// can be written, so the receipt is what stays.
    @Test func aRetirementWritesAReceiptNotThePhotos() async throws {
        let s = try await handedOff()
        let photo = Composer.Photo(bytes: Data(repeating: 7, count: 1 << 20), mime: "image/jpeg")
        var attempt = s.attempt
        attempt.photos = (0 ..< 8).map { _ in
            var p = StartPhoto(photo: photo)
            p.source = s.photo
            return p
        }
        try await s.starts.save(#require(PendingStart(attempt, inbox: s.inbox)))
        try Data().write(to: s.root.appending(path: ".acknowledged.d"))
        let before = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        #expect(before.contains { $0.pathExtension == "json" })
        #expect(before.contains { $0.pathExtension == "photos" })

        let clock = ContinuousClock()
        let ref = SessionRef(server: server, id: attempt.id)
        let took = await clock.measure { await s.firsts.settle(attempt.firstInput, at: ref) }
        let after = try FileManager.default.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: [.fileSizeKey]
        )
        let written = try after.map { try $0.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0 }.reduce(0, +)
        print("RETIRE 8 x 1 MiB: \(took), \(written) bytes left on disk in \(after.count) file(s)")
        #expect(written < 4096, "the photos were written again: \(written) bytes")
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        #expect(await s.starts.offered(in: model, firsts: s.firsts, inbox: s.inbox) { $0 } == nil)
        #expect(ShareIntake.isClaimed(s.photo))
    }

    /// [dot]'s case on #1941: no marker can be written and the start's
    /// directory refuses the cleanup-only record too. Settling the input
    /// then keeps the first input on disk, as the start was not retired:
    /// reopened from disk, the start is not offered for a new attempt,
    /// and its photo is taken by the recovery, not by a page.
    @Test func aRetirementThatCannotCommitKeepsTheFirstInput() async throws {
        let s = try await handedOff()
        let folder = s.photo.deletingLastPathComponent()
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: folder.path())
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: folder.path()) }
        try Data().write(to: s.root.appending(path: ".acknowledged.d"))
        try FileManager.default.setAttributes([.posixPermissions: 0o555], ofItemAtPath: directory.path())
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: directory.path()) }

        let ref = SessionRef(server: server, id: s.attempt.id)
        await s.firsts.settle(s.attempt.firstInput, at: ref)
        #expect(await s.starts.retired().isEmpty, "retired without a receipt")
        #expect(await s.starts.all().count == 1)

        let starts = PendingStarts(directory: directory, inbox: s.inbox)
        let firsts = FirstInputs(directory: firstsDirectory, starts: starts)
        #expect(await firsts.pending(ref, pairing: pairing.pairing) != nil, "the first input went before the start")
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        let offer = await starts.offered(in: model, firsts: firsts, inbox: s.inbox) { files in
            Issue.record("Shared files must survive a failed retirement")
            return files
        }
        #expect(offer == nil, "offered as a new start")
        #expect(await !ShareIntake(inbox: s.inbox).available().contains(s.photo), "a page can claim the photo again")
    }

    /// Killed after the first message was kept and before the pending
    /// start went: the start defers to that message's recovery, and
    /// settling the message from the session settles the start too, so
    /// no second input is made under a fresh id.
    @Test func aStartHandedOffDefersToItsFirstInput() async throws {
        let original = sent(photos: 1)
        let starts = PendingStarts(directory: directory)
        let firsts = FirstInputs(directory: firstsDirectory, starts: starts)
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        let ref = SessionRef(server: server, id: original.id)
        try await starts.save(#require(PendingStart(original)))
        #expect(await starts.offered(in: model, firsts: firsts)?.start.session == original.id, "not handed off yet")

        // the handoff: kept under the attempt's own input id.
        let written = await firsts.start(
            FirstInput(id: original.firstInput, text: "look"),
            pairing: pairing.pairing,
            for: ref
        )
        #expect(written?.saved.input.id == original.firstInput)
        #expect(await starts.offered(in: model, firsts: firsts) == nil, "the session's recovery offers it")
        #expect(await starts.all().isEmpty)

        // or recovery sent it first: settling the input settles the start.
        try await starts.save(#require(PendingStart(original)))
        await firsts.settle(original.firstInput, at: ref)
        #expect(await starts.all().isEmpty)
        #expect(await firsts.pending(ref) == nil)
    }

    /// A start from shared pictures keeps where they came from, so it can
    /// still acknowledge them after a relaunch.
    @Test func aRestoredStartKnowsItsSharedFiles() throws {
        let inbox = ShareInbox(root: directory.appending(path: "inbox"))
        var original = sent(photos: 2)
        let shared = inbox.file(named: "0001-share/00")
        original.photos[0].source = shared
        let pending = try #require(PendingStart(original, inbox: inbox))
        #expect(pending.sources == ["0001-share/00", nil])
        let restored = try #require(pending.attempt(pairing: pairing, inbox: inbox))
        #expect(restored.photos.map(\.source) == [shared, nil])
    }
}

extension PendingStartTests {
    @Test func coldDiscoveryReadsOnlyTheOldestEligiblePayload() async throws {
        let writer = PendingStarts(directory: directory, inbox: nil)
        var stale = sent(photos: 1)
        stale.pairing = Endpoint(baseURL: server, token: "old", pairing: "old")
        let handed = sent(photos: 1)
        let chosen = sent(photos: 2)
        let newer = sent(photos: 1)
        for (at, attempt) in [stale, handed, chosen, newer].enumerated() {
            try await writer.save(#require(PendingStart(attempt, now: Date(timeIntervalSince1970: Double(at + 1)))))
        }
        let firsts = FirstInputs(directory: firstsDirectory)
        let first = FirstInput(
            id: handed.firstInput, text: "look", photos: handed.photos.map(\.staged), requiresPlanning: true
        )
        #expect(await firsts
            .start(first, pairing: pairing.pairing, for: SessionRef(server: server, id: handed.id)) != nil)
        let reads = PhotoReads()
        let cold = PendingStarts(directory: directory, inbox: nil, readPhoto: reads.read)
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        let result = try #require(await cold.offered(in: model, firsts: firsts))
        #expect(result.start.session == chosen.id)
        #expect(result.start.photos == chosen.photos.map(\.staged))
        let ref = SessionRef(server: server, id: chosen.id)
        let key = StagedPhotoFiles(directory: directory).manifest(ref).deletingPathExtension().lastPathComponent
        #expect(reads.files.count == chosen.photos.count)
        #expect(reads.files.allSatisfy { $0.pathComponents.contains(key + ".photos") })
        #expect(await cold.isCurrent(result))
        try await writer.save(#require(PendingStart(chosen)))
        #expect(await !cold.isCurrent(result), "a new record replaced the offer during thumbnail preparation")
    }

    @Test func coldDiscoveryDoesNotReadIneligiblePayloads() async throws {
        let writer = PendingStarts(directory: directory, inbox: nil)
        var stale = sent(photos: 1)
        stale.pairing = Endpoint(baseURL: server, token: "old", pairing: "old")
        let handed = sent(photos: 1)
        try await writer.save(#require(PendingStart(stale, now: Date(timeIntervalSince1970: 1))))
        try await writer.save(#require(PendingStart(handed, now: Date(timeIntervalSince1970: 2))))
        let firsts = FirstInputs(directory: firstsDirectory)
        let first = FirstInput(
            id: handed.firstInput, text: "look", photos: handed.photos.map(\.staged), requiresPlanning: true
        )
        #expect(await firsts
            .start(first, pairing: pairing.pairing, for: SessionRef(server: server, id: handed.id)) != nil)
        let reads = PhotoReads()
        let cold = PendingStarts(directory: directory, inbox: nil, readPhoto: reads.read)
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        #expect(await cold.offered(in: model, firsts: firsts) == nil)
        #expect(reads.files.isEmpty)
    }

    @Test func pairingChangedDuringPhotoReadCancelsTheOffer() async throws {
        let reading = Mutex(false)
        let resume = DispatchSemaphore(value: 0)
        let starts = PendingStarts(directory: directory, inbox: nil, readPhoto: { url in
            reading.withLock { $0 = true }
            _ = resume.wait(timeout: .now() + 5)
            return try Data(contentsOf: url)
        })
        try await starts.save(#require(PendingStart(sent(photos: 1))))
        let firsts = FirstInputs(directory: firstsDirectory)
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        let offer = Task { await starts.offered(in: model, firsts: firsts) }
        defer { resume.signal() }
        try #require(await waitForDelivery { reading.withLock { $0 } })
        model.reconcile([EvClient(endpoint: Endpoint(baseURL: server, token: "other", pairing: "new"))])
        resume.signal()
        #expect(await offer.value == nil)
    }

    @Test func legacyInlineRecordStillRecoversAndNewManifestFailsClosedForOldReaders() async throws {
        let pending = try #require(PendingStart(sent(photos: 1)))
        let writer = PendingStarts(directory: directory, inbox: nil)
        try await writer.save(pending)
        let manifest = try #require(FileManager.default.contentsOfDirectory(
            at: directory, includingPropertiesForKeys: nil
        ).first { $0.pathExtension == "json" })
        let newData = try Data(contentsOf: manifest)
        #expect((try? JSONDecoder().decode(PendingStart.self, from: newData)) == nil)
        try JSONEncoder().encode(pending).write(to: manifest, options: .atomic)
        let reads = PhotoReads()
        let cold = PendingStarts(directory: directory, inbox: nil, readPhoto: reads.read)
        let model = SessionsModel(clients: [EvClient(endpoint: pairing)])
        let found = try #require(await cold.offered(in: model, firsts: FirstInputs(directory: firstsDirectory)))
        #expect(found.start == pending)
        #expect(reads.files.isEmpty, "legacy photos are inline, not external reads")
    }
}
