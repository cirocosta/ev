import EvKit
import Foundation

/// Keep the server's create identity stable if the reply is lost. Choosing
/// a group does not choose an execution directory.
package struct NewSession: Encodable, Sendable {
    package let id = newID()
    let cwd: String
    let general: Bool
    let labels: [SessionLabel]

    package init(directory: String?, labels: [SessionLabel]) {
        cwd = directory ?? ""
        general = directory == nil
        self.labels = labels.sorted()
    }
}

extension Daemon {
    func create(_ request: NewSession, on owner: DaemonInfo.Owner) async throws -> Chapter {
        try validateLabels(request.labels)
        try await verify(owner)
        let chapter: Chapter = try await read("/v1/sessions", method: "POST", body: JSONEncoder().encode(request))
        guard chapter.owner.isSession, chapter.id == request.id, chapter.status != "closed" else {
            throw DaemonError.invalid("The server returned a different session.")
        }
        return chapter
    }

    private struct SessionReceipt: Decodable {
        let requestID: String
        let revision: UInt64
        let current: UInt64
        let labels: [SessionLabel]
        enum CodingKeys: String, CodingKey {
            case requestID = "request_id", revision, current = "current_revision", labels
        }
    }

    func setLabels(_ labels: [SessionLabel], for target: LabelTarget) async throws -> LabelTarget {
        try validateLabels(labels)
        try await verify(target.domain)
        let labels = labels.sorted()
        let invalid = DaemonError.invalid("Could not confirm the label edit. Check the latest labels.")
        let revision: LabelTarget.Revision
        switch (target.id, target.revision) {
        case let (.session(id, life), .session(expected)):
            guard LinkedStatusRequest.validID(id), LinkedStatusRequest.validID(life), expected < UInt64.max else {
                throw invalid
            }
            let edit = LabelEdit(id: newID(), incarnation: life, revision: expected, labels: labels)
            let result: SessionReceipt = try await read(
                "/v1/sessions/\(id)/labels", method: "PUT", body: JSONEncoder().encode(edit),
            )
            guard result.requestID == edit.id, result.revision == expected + 1,
                  result.current == result.revision, result.labels == labels else { throw invalid }
            revision = .session(result.revision)
        case let (id, .profile(expected)):
            guard !expected.isEmpty else { throw invalid }
            let body = try JSONEncoder().encode(ProfileCatalog.Primary(revision: expected, labels: labels))
            let result: ProfileCatalog.Primary
            switch id {
            case .primary:
                result = try await read("/v1/assistant/labels", method: "PUT", body: body)
            case let .named(key):
                guard LinkedStatusRequest.validID(key) else { throw invalid }
                let updated: Profile = try await read("/v1/assistants/\(key)/labels", method: "PUT", body: body)
                guard updated.id == key else { throw invalid }
                result = .init(revision: updated.revision, labels: updated.labels)
            case .session: throw invalid
            }
            guard !result.revision.isEmpty, result.revision != expected, result.labels == labels else { throw invalid }
            revision = .profile(result.revision)
        default:
            throw invalid
        }
        return LabelTarget(id: target.id, labels: labels, revision: revision, domain: target.domain)
    }
}

package extension Notebook {
    func create(_ request: NewSession, on domain: DaemonInfo.Owner) async throws {
        guard !suspended, catalog?.host.owner == domain else {
            throw DaemonError.invalid("The server or account changed.")
        }
        let created = try await daemon.create(request, on: domain)
        await refresh(afterWrite: true)
        guard !suspended, catalog?.host.owner == domain, catalog?[created.owner] != nil else {
            throw DaemonError.invalid("Could not find the new session. Refresh to check again.")
        }
        select(created.owner)
    }

    /// A poll, another client or a different server can invalidate an open
    /// menu. Both the initial edit and its undo must still match the snapshot.
    func setLabels(_ labels: [SessionLabel], for target: LabelTarget) async throws -> LabelTarget {
        guard !suspended, let item = catalog?[target.id], item.canEditLabels, item.target == target else {
            throw DaemonError.invalid("This conversation changed. Check the latest labels before editing again.")
        }
        guard !editingLabels else { throw DaemonError.invalid("Another label edit is still saving.") }
        if labels.sorted() == target.labels {
            return target
        }
        editingLabels = true
        defer { editingLabels = false }
        let saved: LabelTarget
        do {
            saved = try await daemon.setLabels(labels, for: target)
        } catch {
            // A refused or lost reply is not permission to overwrite a
            // newer edit. Read the current values, never replay the PUT.
            await refresh(afterWrite: true)
            if case DaemonError.refused(409, _, _, _) = error {
                throw DaemonError.invalid("Labels changed elsewhere. Check the latest values and try again.")
            }
            throw error
        }
        await refresh(afterWrite: true)
        guard !suspended, catalog?[target.id]?.target == saved else {
            throw DaemonError.invalid("The save went through, but the list changed. Check the current labels.")
        }
        return saved
    }
}
