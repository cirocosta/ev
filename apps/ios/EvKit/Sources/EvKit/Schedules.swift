import Foundation

/// One row from the machine's schedule list, or a detail with history.
/// All timestamps are UTC epoch seconds.
public struct Schedule: Decodable, Identifiable, Equatable, Sendable {
    public let id: String
    /// "timer" runs once, "ticker" at an interval. Absent from older servers,
    /// which have only the second.
    public let kind: String?
    /// The wire value, kept verbatim so a newer state does not hide the row.
    public let state: String
    public let instruction: String?
    public let session: String?
    public let expires: Int64?
    public let interval: Interval?
    public let bound: Bool?
    public let budget: Budget?
    public let nextRun: Int64?
    public let putOff: Deferral?
    public let error: String?
    /// Absent on the machine's whole list, empty when nothing ran.
    public let history: [HistoryEntry]?

    private enum CodingKeys: String, CodingKey {
        case id, kind, state, instruction, session, expires, interval, bound, budget, error, history
        case nextRun = "next_run"
        case putOff = "put_off"
    }

    public struct Interval: Decodable, Equatable, Sendable {
        public let seconds: Int64
        public let nextDue: Int64?
        public let pending: Occurrence?
        public let revision: UInt64
        public let paused: Bool

        private enum CodingKeys: String, CodingKey {
            case seconds = "interval"
            case nextDue = "next_due"
            case pending, revision, paused
        }
    }

    public struct Occurrence: Decodable, Equatable, Sendable {
        public let due: Int64
        public let expires: Int64?
    }

    public struct Budget: Decodable, Equatable, Sendable {
        public let admitted: UInt32
        public let limit: UInt32
    }

    public struct Deferral: Decodable, Equatable, Sendable {
        public let at: Int64
        public let reason: String
    }

    public struct HistoryEntry: Decodable, Equatable, Sendable {
        public let run: Run
        public let observation: Observation

        public struct Run: Decodable, Equatable, Sendable {
            public let occurrence: Occurrence
            public let revision: UInt64
            public let inputID: String
            public let session: String
            public let incarnation: String
            public let admission: Admission

            private enum CodingKeys: String, CodingKey {
                case occurrence, revision, session, incarnation, admission
                case inputID = "input_id"
            }

            public struct Admission: Decodable, Equatable, Sendable {
                public let seq: UInt64
                public let lineage: String?
            }
        }

        public struct Observation: Decodable, Equatable, Sendable {
            public let delivery: String
            public let deliverySeq: UInt64?
            public let turn: String?
            public let outcome: Outcome?
            public let needsAttention: Bool?

            private enum CodingKeys: String, CodingKey {
                case delivery, turn, outcome
                case deliverySeq = "delivery_seq"
                case needsAttention = "needs_attention"
            }

            public struct Outcome: Decodable, Equatable, Sendable {
                public let status: String
                public let seq: UInt64
            }
        }
    }
}

public extension EvClient {
    /// Lists every page of one session's schedules, an assistant's across
    /// its chapters. `nil` means the machine does not have the route; an
    /// empty array means the route exists and there are no schedules.
    func schedules(of session: String) async throws -> [Schedule]? {
        struct Page: Decodable {
            let schedules: [Schedule]
            let nextAfter: String?

            enum CodingKeys: String, CodingKey {
                case schedules
                case nextAfter = "next_after"
            }
        }
        var rows: [Schedule] = []
        var after: String?
        repeat {
            let query = [URLQueryItem(name: "session", value: session)]
                + (after.map { [URLQueryItem(name: "after", value: $0)] } ?? [])
            let page: Page
            do {
                page = try await send(request("/v1/schedules", query: query), as: Page.self)
            } catch let error as EvError where error.status == 404 && after == nil {
                return nil
            }
            rows += page.schedules
            if let next = page.nextAfter, next <= (after ?? "") {
                throw EvError(status: 502, code: "invalid_result", message: "The schedule cursor did not advance")
            }
            after = page.nextAfter
        } while after != nil
        return rows
    }

    func schedule(_ id: String) async throws -> Schedule {
        let result = try await send(request(schedulePath(id)), as: Schedule.self)
        try checkScheduleID(result.id, matches: id)
        return result
    }

    func pauseSchedule(_ id: String, revision: UInt64) async throws {
        try await controlSchedule(id, action: "pause", revision: revision)
    }

    func resumeSchedule(_ id: String, revision: UInt64) async throws {
        try await controlSchedule(id, action: "resume", revision: revision)
    }

    func cancelSchedule(_ id: String, revision: UInt64) async throws {
        try await controlSchedule(id, action: "cancel", revision: revision)
    }

    func deleteSchedule(_ id: String) async throws {
        try await sendScheduleChange(id, request(schedulePath(id), method: "DELETE"))
    }

    private func controlSchedule(_ id: String, action: String, revision: UInt64) async throws {
        let body = try JSONEncoder().encode(["revision": revision])
        try await sendScheduleChange(id, request(schedulePath(id) + "/" + action, method: "POST", body: body))
    }

    private func sendScheduleChange(_ id: String, _ request: URLRequest) async throws {
        struct Receipt: Decodable { let id: String }
        let receipt = try await send(request, as: Receipt.self)
        try checkScheduleID(receipt.id, matches: id)
    }

    private func schedulePath(_ id: String) throws -> String {
        guard id.utf8.count == 32, id.utf8.allSatisfy({ (48 ... 57).contains($0) || (97 ... 102).contains($0) }) else {
            throw EvError(status: 400, code: "invalid_id", message: "Invalid schedule ID")
        }
        return "/v1/schedules/\(id)"
    }

    private func checkScheduleID(_ result: String, matches id: String) throws {
        guard result == id else {
            throw EvError(status: 502, code: "invalid_result", message: "The server answered with another schedule")
        }
    }
}
