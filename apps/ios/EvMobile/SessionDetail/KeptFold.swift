import EvKit

extension SessionModel {
    /// How many kept records are folded in one turn of the main actor.
    nonisolated static let slice = 128

    /// Folds the records the kept log gave, a slice per turn of the main
    /// actor: a long session keeps thousands, and the stream hands them
    /// over at once, so the turns are taken here. Only this wait frees
    /// the actor between slices; a stream's next element that is already
    /// there does not suspend. False when a newer follower took over
    /// meanwhile, as the rest is that one's, or when the task was
    /// cancelled: the yield does not throw, and the session left the
    /// screen, so nobody would see the rest. Tests pass their own `pause`
    /// to act at an exact slice boundary.
    func fold(kept: [Event], as mine: Int, pause: () async -> Void = { await Task.yield() }) async -> Bool {
        for start in stride(from: 0, to: kept.count, by: Self.slice) {
            if start > 0 {
                await pause()
                guard mine == follower, !Task.isCancelled else { return false }
            }
            for e in kept[start ..< min(start + Self.slice, kept.count)] {
                receive(.event(e))
            }
        }
        return true
    }
}
