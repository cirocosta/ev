import EvKit

extension SessionModel {
    /// Maximum kept records folded between explicit scheduling opportunities.
    nonisolated static let slice = 128

    /// The budget belongs to the follower, not a disk chunk: a buffered
    /// next element need not suspend, and chunks can be smaller than slice.
    func fold(
        kept: [Event], as mine: Int, reconnect: Int, sincePause: inout Int,
        pause: () async -> Void = { await Task.yield() }
    ) async -> Bool {
        var start = 0
        while start < kept.count {
            if sincePause == Self.slice {
                await pause()
                sincePause = 0
            }
            guard mine == follower, reconnect == planningReconnect, !Task.isCancelled else { return false }

            let end = min(start + Self.slice - sincePause, kept.count)
            for event in kept[start ..< end] {
                receive(.event(event))
            }
            sincePause += end - start
            start = end
        }
        return true
    }
}
