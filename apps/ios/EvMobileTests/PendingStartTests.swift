@testable import ev
import EvKit
import Foundation
import Testing

/// A photo start is on disk before its create request (#1568), and a
/// relaunch resumes that same attempt: same id, server and request.
@MainActor
struct PendingStartTests {
    let directory = FileManager.default.temporaryDirectory.appending(path: "pending-starts-\(UUID().uuidString)")
    let server = URL(string: "http://127.0.0.1:9")!
    let repository = EvClient.Repository(url: "https://github.com/cirocosta/ev", branch: "main")

    func sent(photos: Int) -> Attempt {
        var attempt = Attempt.next(
            after: nil, place: .repositories([repository]), project: "p", chosen: nil, target: server
        )
        let photo = Composer.Photo(bytes: Data([1, 2, 3]), mime: "image/png")
        _ = attempt.confirms(
            StartSettings(provider: "codex", model: "gpt-6.2-sol", effort: "low"), projectID: "pid",
            permissions: "full-access", prompt: Draft(text: "/plan look", revision: 4),
            photos: Array(repeating: StartPhoto(photo: photo), count: photos)
        )
        return attempt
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

        let id = saved.id
        ResumePayload.useDraft(&saved, draft: draft, photos: [photoB])
        #expect(saved.id == id, "the pinned create id stays")
        #expect(saved.photos.map(\.id) == [photoB.id] && !saved.photos.contains(photoA))
    }

    /// After a relaunch the saved message is shown against an empty
    /// draft: Start waits for the choice.
    @Test func aRestoredStartAsksBeforeItGoes() throws {
        let pending = try #require(PendingStart(sent(photos: 1)))
        let restored = pending.attempt(pairing: Endpoint(baseURL: server, token: ""))
        #expect(restored.restored)
        #expect(ResumePayload.differs(restored, draft: Draft(text: "", revision: 0), photos: []))
    }

    @Test func onlyAPhotoStartIsKept() {
        #expect(PendingStart(sent(photos: 0)) == nil)
        #expect(PendingStart(sent(photos: 2))?.photos.count == 2)
    }

    @Test func aPendingStartSurvivesARelaunchAndResumesTheSameAttempt() async throws {
        let original = sent(photos: 1)
        let pending = try #require(PendingStart(original))
        try await PendingStarts(directory: directory).save(pending)

        // a new process: a new store over the same directory.
        let found = await PendingStarts(directory: directory).all()
        #expect(found == [pending])
        let pairing = Endpoint(baseURL: server, token: "")
        let resumed = found[0].attempt(pairing: pairing)
        #expect(resumed.id == original.id && resumed.machine == server)
        #expect(resumed.place == original.place && resumed.project == "p" && resumed.projectID == "pid")
        #expect(resumed.settings == original.settings && resumed.permissions == "full-access")
        #expect(resumed.prompt?.message == "look" && resumed.prompt?.mode == .plan)
        #expect(resumed.photos.map(\.staged) == [StagedPhoto(bytes: Data([1, 2, 3]), mime: "image/png")])
        #expect(resumed.uncertain && resumed.pairing == pairing)

        await PendingStarts(directory: directory).remove(server: server, session: original.id)
        #expect(await PendingStarts(directory: directory).all().isEmpty)
    }
}
