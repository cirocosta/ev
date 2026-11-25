@testable import ev
import Foundation
import Testing

/// The server takes the POST, End wins locally, then the POST loses its
/// reply. The room has no key to end, so it is let go by its attempt, and
/// counts as released only once the server confirms it (#1495).
@MainActor @Test func aLostRoomReceiptDoesNotConfirmRelease() async {
    let link = FakeLink()
    link.holdsOpens = true
    link.releaseAnswer.withLock { $0 = false }
    let room = CodexRoom(link: link, session: "s", sound: FakeSound()) { true }
    let start = Task { await room.start() }
    while link.opened == 0 {
        await Task.yield()
    }
    room.end()
    link.heldOpen.continuation.finish()
    await start.value

    #expect(await !room.release(), "not confirmed: not let go")
    link.releaseAnswer.withLock { $0 = true }
    #expect(await room.release())
    #expect(link.ended == 0, "no key to end by")
    #expect(!link.releasedAttempts.isEmpty && Set(link.releasedAttempts) == Set(link.openedAttempts))
}
