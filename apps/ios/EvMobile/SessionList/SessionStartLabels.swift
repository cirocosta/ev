import EvKit
import Foundation

extension SessionsModel {
    /// Whether the machine keeps labels on its sessions, as it said last.
    func keepsLabels(_ id: URL) -> Bool {
        machines.first { $0.id == id }?.info?.hasSessionLabels == true
    }

    /// The labels in use on the machine's sessions, to pick from.
    func labels(on id: URL) -> [SessionLabel] {
        (snapshots[id] ?? []).flatMap(\.labels).byName
    }

    /// The labels to pick from for a start: the machine's, or, while the
    /// app picks the machine, every name in use once.
    func startLabels(on id: URL?) -> [SessionLabel] {
        if let id {
            return labels(on: id)
        }
        var names: Set<String> = []
        return snapshots.values.joined().flatMap(\.labels).byName.filter { names.insert($0.name).inserted }
    }

    /// The chosen labels as a start on the machine sends them: nil for
    /// none. A label it already has under that name is that one, and an
    /// old project of another machine is a new label there.
    func labels(_ chosen: [SessionLabel], startingOn id: URL) throws -> [SessionLabel]? {
        guard !chosen.isEmpty else { return nil }
        guard keepsLabels(id) else {
            let machine = name(of: id) ?? "The server"
            throw StartRefusal("\(machine) does not support labels. Remove them, or update ev there.")
        }
        let known = labels(on: id)
        return chosen.map { label in
            let named = known.filter { $0.name == label.name }
            if known.contains(where: { $0.id == label.id }) {
                return label
            }
            if named.count == 1 {
                return named[0]
            }
            return label.id.hasPrefix("project:") ? SessionLabel(named: label.name) : label
        }.byName
    }

    /// A changed representative is evidence only on the original pairing.
    /// Unlike a new start, comparison never invents a fallback label ID.
    /// An exact known ID can be another label; a foreign ID can identify a
    /// sent label only if that name unambiguously refers to it on the owner.
    func labelsForRetry(_ chosen: [SessionLabel], after attempt: Attempt) -> [SessionLabel]? {
        guard let pairing = attempt.pairing,
              let owner = machines.first(where: { $0.client.endpoint == pairing }),
              owner.error == nil, owner.info?.hasSessionLabels == true
        else { return nil }
        let known = labels(on: attempt.machine)
        let sent = Set((attempt.labels ?? []).map(\.id))
        var resolved: [SessionLabel] = []
        for label in chosen {
            if sent.contains(label.id) || known.contains(where: { $0.id == label.id }) {
                resolved.append(label)
            } else {
                let named = known.filter { $0.name == label.name }
                guard named.count == 1, sent.contains(named[0].id) else { return nil }
                resolved.append(named[0])
            }
        }
        return resolved
    }
}
