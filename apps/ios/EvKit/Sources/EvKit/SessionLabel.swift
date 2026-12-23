import CryptoKit
import Foundation

/// A name that groups sessions. A label is told by its id: two labels can
/// share a name, and a project made before labels keeps its own id.
public struct SessionLabel: Codable, Hashable, Sendable, Identifiable {
    public var id: String
    public var name: String

    /// The bytes the server takes in a name, and the labels in a session.
    public static let nameLimit = 256
    public static let sessionLimit = 32

    public init(id: String, name: String) {
        self.id = id
        self.name = name
    }

    /// A new label. Its id is made from its name as Desk makes it, so the
    /// same name given in two places is one label.
    public init(named name: String) {
        let digest = SHA256.hash(data: Data("ev session label name\0\(name)".utf8))
        self.init(id: digest.prefix(16).map { String(format: "%02x", $0) }.joined(), name: name)
    }

    /// What keeps `name`, trimmed, from being a new label's; nil for one
    /// that can be. Desk edits labels as a list with commas, so a name
    /// with one could not be edited there.
    public static func problem(with name: String) -> String? {
        if name.utf8.count > nameLimit {
            return "The name is too long."
        }
        if name.contains(",") || name.unicodeScalars.contains(where: { $0.properties.generalCategory == .control }) {
            return "A label name cannot have a comma or a line break."
        }
        return nil
    }
}

public extension Sequence<SessionLabel> {
    /// Each label once, by name as a person reads names.
    var byName: [SessionLabel] {
        let one = Dictionary(map { ($0.id, $0) }, uniquingKeysWith: { $0.name <= $1.name ? $0 : $1 })
        return one.values.sorted { a, b in
            switch a.name.localizedStandardCompare(b.name) {
            case .orderedAscending: true
            case .orderedDescending: false
            case .orderedSame: a.id < b.id
            }
        }
    }
}

/// One request to replace a session's labels: the whole set, what it was
/// chosen over, and the id that makes sending it again safe.
public struct LabelEdit: Encodable, Equatable, Sendable {
    public let id: String
    public let incarnation: String
    public let revision: UInt64
    public let labels: [SessionLabel]

    enum CodingKeys: String, CodingKey {
        case id = "request_id"
        case incarnation = "expected_incarnation"
        case revision = "expected_revision"
        case labels
    }
}

/// What a label sheet edits against: the labels the person saw, their
/// revision, and a save whose outcome is not known. Like `RenameForm`, it
/// is read when the sheet opens and again only after a conflict: a
/// refresh behind the sheet must not let it overwrite labels the person
/// never saw.
public struct LabelForm: Equatable, Sendable {
    /// The labels when the sheet opened, or the ones a conflict told.
    public private(set) var saved: [SessionLabel]
    public private(set) var incarnation: String
    public private(set) var revision: UInt64
    /// The labels as chosen so far.
    public private(set) var chosen: [SessionLabel]
    /// A save whose answer was lost: the same labels go again as the same
    /// request, which the server answers with what it recorded.
    public private(set) var unconfirmed: LabelEdit?

    public init(info: SessionInfo?) {
        saved = info?.labels ?? []
        chosen = saved
        incarnation = info?.incarnation ?? ""
        revision = info?.labelRevision ?? 0
    }

    public func has(_ label: SessionLabel) -> Bool {
        chosen.contains { $0.id == label.id }
    }

    public var isFull: Bool {
        chosen.count >= SessionLabel.sessionLimit
    }

    /// Adds the label, or takes it off.
    public mutating func toggle(_ label: SessionLabel) {
        if has(label) {
            chosen.removeAll { $0.id == label.id }
        } else if !isFull {
            chosen = (chosen + [label]).byName
        }
    }

    /// Another set of labels than the session has, or a save that could
    /// not be confirmed, which can go again as it is.
    public var canSave: Bool {
        guard chosen.count <= SessionLabel.sessionLimit else { return false }
        return unconfirmed?.labels == chosen || Set(chosen.map(\.id)) != Set(saved.map(\.id))
    }

    /// The request that saves what is chosen.
    public func request(id: () -> String = EvID.make) -> LabelEdit {
        if let unconfirmed, unconfirmed.labels == chosen {
            return unconfirmed
        }
        return LabelEdit(id: id(), incarnation: incarnation, revision: revision, labels: chosen)
    }

    /// A refused request is settled; any other failure leaves it in doubt.
    /// A refusal of a retry says nothing of the send before it. True for a
    /// conflict: the session is read again, and shown to `moved`.
    public mutating func failed(_ request: LabelEdit, _ error: Error) -> Bool {
        let refusal = error as? EvError
        if unconfirmed != request {
            unconfirmed = refusal?.isRefusal == true ? nil : request
        }
        return refusal?.status == 409
    }

    /// The session as it is after a conflict. When its labels changed
    /// since, what the person added and removed is kept over what it has
    /// now, to look at and save against that. False when nothing changed:
    /// the conflict was about something else.
    public mutating func moved(to info: SessionInfo) -> Bool {
        guard info.labelRevision != revision || info.incarnation != incarnation else { return false }
        let added = chosen.filter { label in !saved.contains { $0.id == label.id } }
        let removed = Set(saved.map(\.id)).subtracting(chosen.map(\.id))
        self = LabelForm(info: info)
        chosen = (saved.filter { !removed.contains($0.id) } + added).byName
        return true
    }
}

public extension EvClient {
    /// `PUT /v1/sessions/{id}/labels`: replaces the session's labels, if
    /// they are still the ones the edit was made over. It starts no turn
    /// and needs no control. Returns the labels and revision recorded.
    func setLabels(_ session: String, _ edit: LabelEdit) async throws -> (labels: [SessionLabel], revision: UInt64) {
        struct Receipt: Decodable {
            var request_id: String // swiftlint:disable:this identifier_name
            var revision: UInt64
            var labels: [SessionLabel]
        }
        let body = try JSONEncoder().encode(edit)
        let receipt = try await send(
            request("/v1/sessions/\(session)/labels", method: "PUT", body: body), as: Receipt.self
        )
        guard receipt.request_id == edit.id, receipt.revision > edit.revision,
              Set(receipt.labels.map(\.id)) == Set(edit.labels.map(\.id))
        else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered another label edit")
        }
        return (receipt.labels.byName, receipt.revision)
    }
}
