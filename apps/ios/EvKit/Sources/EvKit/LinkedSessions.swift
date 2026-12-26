import Foundation

/// Durable membership, not evidence of a live worker.
public struct DelegationRecord: Decodable, Sendable {
    public let action: String
    public let child: String?
    public let call: String?
    public let machine: String?
    public let task: String?
    public let status: String?
}

public struct LinkedChild: Equatable, Identifiable, Sendable {
    public let id: String
    public let call: String
    public let task: String
    public var machine: String?
    public var status: String
    public var revision: UInt64

    public var finished: Bool {
        switch status {
        case "done", "error", "interrupted": true
        default: false
        }
    }

    public var local: Bool {
        machine == ""
    }
}

public struct LinkedChildren: Sendable {
    private var order: [String] = []
    private var entries: [String: LinkedChild] = [:]
    public private(set) var revision: UInt64 = 0
    public var rows: [LinkedChild] {
        order.compactMap { entries[$0] }
    }

    mutating func apply(_ record: DelegationRecord, seq: UInt64) {
        guard seq > 0, let id = record.child, LinkedStatusRequest.validID(id) else { return }
        switch record.action {
        case "start":
            guard entries[id] == nil, let call = record.call, !call.isEmpty else { return }
            entries[id] = LinkedChild(
                id: id, call: call, task: record.task ?? "", machine: record.machine,
                status: record.status ?? "", revision: seq
            )
            order.append(id)
        case "update":
            guard var child = entries[id], !child.finished else { return }
            child.status = record.status ?? ""
            if let machine = record.machine, !machine.isEmpty {
                child.machine = machine
            }
            child.revision = seq
            entries[id] = child
        default: return // pause is a delivery fact, not child activity.
        }
        revision = seq
    }
}

public struct LinkedStatusRequest: Hashable, Sendable {
    public let parent: String
    public let incarnation: String
    public let lineage: String
    public let children: [String]

    public init?(parent: String, incarnation: String, lineage: String, children: [String]) {
        guard Self.validID(parent), Self.validID(incarnation), Self.validID(lineage),
              (1 ... 20).contains(children.count), children.allSatisfy(Self.validID),
              Set(children).count == children.count else { return nil }
        self.parent = parent
        self.incarnation = incarnation
        self.lineage = lineage
        self.children = children
    }

    public static func validID(_ value: String) -> Bool {
        value.utf8.count == 32 && value.utf8.allSatisfy { (48 ... 57).contains($0) || (97 ... 102).contains($0) }
    }
}

public enum LinkedWorkerStatus: String, Sendable, Decodable {
    case running = "observed_running"
    case approval = "waiting_approval"
    case question = "waiting_question"
    case unknown
}

public struct LinkedStatusResponse: Decodable, Sendable {
    public struct Child: Decodable, Sendable {
        public let session: String
        public let status: LinkedWorkerStatus
    }

    public let parent: String
    public let incarnation: String
    public let lineage: String
    public let children: [Child]

    public func matches(_ request: LinkedStatusRequest) -> Bool {
        parent == request.parent && incarnation == request.incarnation && lineage == request.lineage
            && children.map(\.session) == request.children
    }
}

public extension EvClient {
    func linkedStatus(_ selection: LinkedStatusRequest) async throws -> LinkedStatusResponse {
        var r = request(
            "/v1/sessions/\(selection.parent)/incarnations/\(selection.incarnation)/linked-status",
            query: [
                URLQueryItem(name: "lineage", value: selection.lineage),
                URLQueryItem(name: "children", value: selection.children.joined(separator: ",")),
            ]
        )
        r.cachePolicy = .reloadIgnoringLocalCacheData
        let response = try await send(r, as: LinkedStatusResponse.self)
        guard response.matches(selection) else {
            throw EvError(
                status: 502,
                code: "invalid_result",
                message: "The server answered with another linked selection"
            )
        }
        return response
    }
}
