import EvKit

/// A key/value pair and how many of the listed sessions have it.
struct LabelCount: Equatable, Identifiable {
    let label: SessionLabel
    let sessions: Int

    var id: SessionLabel {
        label
    }
}

extension [SessionInfo] {
    var labelCounts: [LabelCount] {
        var counts: [SessionLabel: Int] = [:]
        for session in self {
            for label in session.labels {
                counts[label, default: 0] += 1
            }
        }
        return counts.map { LabelCount(label: $0.key, sessions: $0.value) }.sorted { $0.label < $1.label }
    }
}
