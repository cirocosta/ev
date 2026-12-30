import EvKit
import Foundation

extension SessionsModel {
    /// Whether the machine keeps labels on its sessions, as it said last.
    func keepsLabels(_ id: URL) -> Bool {
        machines.first { $0.id == id }?.info?.hasSessionLabels == true
    }

    /// The labels in use on the machine's sessions, to pick from.
    func labels(on id: URL) -> [SessionLabel] {
        Set((snapshots[id] ?? []).flatMap(\.labels)).sorted()
    }

    /// On Any Machine, offer each pair once across all paired machines.
    func startLabels(on id: URL?) -> [SessionLabel] {
        if let id {
            return labels(on: id)
        }
        return Set(snapshots.values.joined().flatMap(\.labels)).sorted()
    }

    func labels(_ chosen: [SessionLabel], startingOn id: URL) throws -> [SessionLabel]? {
        guard !chosen.isEmpty else { return nil }
        guard keepsLabels(id) else {
            let machine = name(of: id) ?? "The server"
            throw StartRefusal("\(machine) does not support labels. Remove them, or update ev there.")
        }
        return chosen.sorted()
    }
}
