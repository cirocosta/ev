import EvKit

/// A label and how many of the listed sessions have it.
struct LabelCount: Equatable, Identifiable {
    var label: SessionLabel
    var sessions = 0
    /// The machine its sessions are on, when another label has the same
    /// name: a project made before labels is another one on each machine.
    var machine: String?

    var id: String {
        label.id
    }
}

extension [SessionInfo] {
    /// The labels in use, by name, counted by id in one pass.
    var labelCounts: [LabelCount] {
        var counts: [String: (sessions: Int, machines: Set<String>)] = [:]
        for session in self {
            for label in session.labels {
                counts[label.id, default: (0, [])].sessions += 1
                counts[label.id]?.machines.insert(session.machine)
            }
        }
        let labels = flatMap(\.labels).byName
        let names = Dictionary(labels.map { ($0.name, 1) }, uniquingKeysWith: +)
        return labels.map { label in
            let (sessions, machines) = counts[label.id] ?? (0, [])
            let isShared = names[label.name, default: 0] > 1
            return LabelCount(
                label: label, sessions: sessions, machine: isShared ? machines.sorted().joined(separator: ", ") : nil
            )
        }
    }
}
