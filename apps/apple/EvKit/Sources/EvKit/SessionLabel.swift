import Foundation

/// A session has at most one value for a key. The same pair can be
/// selected across machines, independently of any project or directory.
public struct SessionLabel: Codable, Hashable, Comparable, Sendable, CustomStringConvertible {
    public let key: String
    public let value: String

    public static let keyLimit = 128
    public static let valueLimit = 256
    public static let sessionLimit = 32

    public init(key: String, value: String) {
        self.key = key
        self.value = value
    }

    public var description: String {
        "\(key)=\(value)"
    }

    /// Swift String equality normalizes Unicode. The server compares the
    /// original UTF-8 bytes, including those of canonically equivalent values.
    public static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.key.utf8.elementsEqual(rhs.key.utf8) && lhs.value.utf8.elementsEqual(rhs.value.utf8)
    }

    public static func < (lhs: Self, rhs: Self) -> Bool {
        if lhs.key.utf8.elementsEqual(rhs.key.utf8) {
            return lhs.value.utf8.lexicographicallyPrecedes(rhs.value.utf8)
        }
        return lhs.key.utf8.lexicographicallyPrecedes(rhs.key.utf8)
    }

    public func hash(into hasher: inout Hasher) {
        hasher.combine(key)
        for byte in value.utf8 {
            hasher.combine(byte)
        }
    }

    public static func problem(key: String, value: String) -> String? {
        guard let first = key.first, first.isASCII, first.isLetter || first.isNumber else {
            return "Start the key with an ASCII letter or digit."
        }
        guard key.utf8.count <= keyLimit else {
            return "A key can have at most \(keyLimit) characters."
        }
        guard key.allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || "._-/".contains($0)) }) else {
            return "Use ASCII letters, digits, dots, underscores, hyphens or slashes in the key."
        }
        guard !value.isEmpty else { return "Enter a value." }
        guard value.utf8.count <= valueLimit else {
            return "A value can have at most \(valueLimit) UTF-8 bytes."
        }
        let scalars = value.unicodeScalars
        if scalars.first?.properties.isWhitespace == true || scalars.last?.properties.isWhitespace == true {
            return "Remove spaces at the start or end of the value."
        }
        if scalars.contains(where: { $0 == "," || $0.properties.generalCategory == .control }) {
            return "A value cannot contain a comma or a control character."
        }
        return nil
    }
}

public extension [SessionLabel] {
    /// Tapping a different value for a selected key replaces it, even
    /// when every slot is in use. Tapping the selected value clears it.
    mutating func toggleLabel(_ label: SessionLabel) {
        if let index = firstIndex(where: { $0.key == label.key }) {
            if self[index] == label {
                remove(at: index)
            } else {
                self[index] = label
            }
        } else if count < SessionLabel.sessionLimit {
            append(label)
            sort()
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

    public init(id: String, incarnation: String, revision: UInt64, labels: [SessionLabel]) {
        self.id = id
        self.incarnation = incarnation
        self.revision = revision
        self.labels = labels.sorted()
    }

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
        saved = info?.labels.sorted() ?? []
        chosen = saved
        incarnation = info?.incarnation ?? ""
        revision = info?.labelRevision ?? 0
    }

    public var isFull: Bool {
        chosen.count >= SessionLabel.sessionLimit
    }

    public mutating func toggle(_ label: SessionLabel) {
        chosen.toggleLabel(label)
    }

    /// Another set of labels than the session has, or a save that could
    /// not be confirmed, which can go again as it is.
    public var canSave: Bool {
        guard chosen.count <= SessionLabel.sessionLimit else { return false }
        return unconfirmed?.labels == chosen || chosen != saved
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

    /// Reapply only edits whose original value is still current. A key
    /// changed elsewhere needs an explicit choice, and a new incarnation
    /// never inherits a pending edit.
    public mutating func moved(to info: SessionInfo) -> Bool {
        guard info.labelRevision != revision || info.incarnation != incarnation else { return false }
        var next = LabelForm(info: info)
        if info.incarnation == incarnation {
            let keys = Set((saved + chosen).map(\.key))
            for key in keys {
                let old = saved.first { $0.key == key }
                let edit = chosen.first { $0.key == key }
                guard edit != old, next.saved.first(where: { $0.key == key }) == old else { continue }
                next.chosen.removeAll { $0.key == key }
                if let edit {
                    next.chosen.append(edit)
                }
            }
            next.chosen.sort()
        }
        self = next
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
              receipt.labels.sorted() == edit.labels
        else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered another label edit")
        }
        return (edit.labels, receipt.revision)
    }
}
