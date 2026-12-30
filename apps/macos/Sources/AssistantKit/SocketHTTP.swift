import EvKit
import Foundation
import LocalHTTP
import Synchronization

package enum DaemonError: LocalizedError, Equatable {
    case unavailable(String)
    case invalid(String)
    case refused(status: Int, code: String, reason: String?, message: String)

    package var errorDescription: String? {
        switch self {
        case let .unavailable(detail), let .invalid(detail): detail
        case let .refused(_, _, _, message): message
        }
    }
}

protocol LocalTransport: Sendable {
    var socket: String { get }
    var client: String { get }
    func request(
        _ path: String, method: String, body: Data, consume: SocketHTTP.Consumer?,
    ) async throws -> Data
    func sessions(ifNoneMatch tag: String?) async throws -> (data: Data?, tag: String?)
}

extension LocalTransport {
    func sessions(ifNoneMatch _: String?) async throws -> (data: Data?, tag: String?) {
        let rows = try await request("/v1/sessions?top_level=true", method: "GET", body: Data(), consume: nil)
        return (rows, nil)
    }
}

/// One connection per request. A streaming consumer runs on the transfer
/// thread, so a busy reader applies backpressure all the way to the socket.
struct SocketHTTP: LocalTransport {
    typealias Consumer = @Sendable (_ lineage: String, _ bytes: Data) throws -> Void

    let socket: String
    let client: String

    init(socket: String, client: String = "mac-" + UUID().uuidString.lowercased()) {
        self.socket = socket
        self.client = client
    }

    static func socketPath(environment: [String: String] = ProcessInfo.processInfo.environment) -> String {
        if let state = environment["EV_STATE"], !state.isEmpty {
            return URL(filePath: state, directoryHint: .isDirectory).appending(path: "ev.sock").path
        }
        let home = environment["HOME"].map { URL(filePath: $0, directoryHint: .isDirectory) }
            ?? FileManager.default.homeDirectoryForCurrentUser
        return home.appending(path: ".local/state/ev/ev.sock").path
    }

    func request(
        _ path: String, method: String = "GET", body: Data = Data(), consume: Consumer? = nil,
    ) async throws -> Data {
        try await exchange(path, method: method, body: body, consume: consume, extra: nil).data
    }

    func sessions(ifNoneMatch tag: String?) async throws -> (data: Data?, tag: String?) {
        let condition = tag.flatMap(Self.condition)
        let reply = try await exchange(
            "/v1/sessions?top_level=true", method: "GET", body: Data(), consume: nil,
            extra: condition.map(Extra.validator),
        )
        let validator = reply.tag.flatMap { Self.condition($0) == nil ? nil : $0 }
        return (reply.unchanged ? nil : reply.data, validator)
    }

    /// Accept only a single quoted tag. Never forward a wildcard, a list
    /// of validators or a second header supplied by a previous response.
    static func condition(_ tag: String) -> String? {
        let bytes = tag.utf8
        guard (2 ... 256).contains(bytes.count), bytes.first == 34, bytes.last == 34,
              bytes.dropFirst().dropLast().allSatisfy({ (33 ... 126).contains($0) && $0 != 34 && $0 != 44 })
        else { return nil }
        return "If-None-Match: " + tag
    }

    private func exchange(
        _ path: String, method: String, body: Data, consume: Consumer?, extra: Extra?,
    ) async throws -> Response {
        let cancelled = Cancellation()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                // libcurl performs blocking I/O. It must not occupy the
                // cooperative executor, even when the server is idle.
                DispatchQueue.global(qos: .userInitiated).async {
                    let transfer = Transfer(consume: consume, cancelled: cancelled)
                    continuation.resume(with: Result {
                        try transfer.run(self, path: path, method: method, body: body, extra: extra)
                    })
                }
            }
        } onCancel: {
            cancelled.flag.store(true, ordering: .relaxed)
        }
    }
}

extension SocketHTTP: RoomTransport {
    func roomData(_ request: RoomRequest) async throws -> Data {
        guard UUID(uuidString: request.attempt)?.uuidString.lowercased() == request.attempt else {
            throw DaemonError.invalid("Invalid voice attempt.")
        }
        var path = URLComponents()
        path.path = request.path
        if !request.query.isEmpty {
            path.queryItems = request.query
        }
        guard let route = path.string else { throw DaemonError.invalid("Invalid voice request.") }
        do {
            return try await exchange(
                route, method: request.method, body: request.body ?? Data(), consume: nil, extra: .room(request),
            ).data
        } catch let DaemonError.refused(status, code, reason, message) {
            // The shared room distinguishes a refusal from a lost admission.
            throw EvError(status: status, code: code, message: message, reason: reason)
        }
    }
}

private enum Extra {
    case validator(String)
    case room(RoomRequest)

    var header: String {
        switch self {
        case let .validator(value): value
        case let .room(request): "X-Ev-Voice-Attempt: " + request.attempt
        }
    }

    var timeout: Int {
        guard case let .room(room) = self else { return 30 }
        // A status poll reads an in-memory snapshot on this Mac. The
        // call allows ten misses before shutting down the microphone.
        return room.timeout ?? (room.method == "GET" ? 1 : 30)
    }
}

private struct Response {
    let data: Data
    let tag: String?
    let unchanged: Bool
}

private final class Cancellation: Sendable {
    let flag = Atomic(false)
}

/// Owned by the calling thread until ev_exchange returns. Only the
/// cancellation flag is shared with the task that started the request.
private final class Transfer {
    private let cancelled: Cancellation
    private let consume: SocketHTTP.Consumer?
    private var data = Data()
    private var lineage: String?
    private var tag: String?
    private var failure: Error?

    init(consume: SocketHTTP.Consumer?, cancelled: Cancellation) {
        self.consume = consume
        self.cancelled = cancelled
    }

    func run(_ http: SocketHTTP, path: String, method: String, body: Data, extra: Extra?) throws -> Response {
        guard !cancelled.flag.load(ordering: .relaxed) else { throw CancellationError() }
        var status = 0
        let error = body.withUnsafeBytes { bytes in
            ev_exchange(
                http.socket, "http://localhost" + path, "X-Ev-Client: " + http.client,
                path.hasSuffix("/blobs") ? "Content-Type: application/octet-stream" : "Content-Type: application/json",
                extra?.header, method,
                bytes.baseAddress, bytes.count, consume == nil ? (extra?.timeout ?? 30) : 0,
                Unmanaged.passUnretained(self).toOpaque(),
                { context, header, status, bytes, count in
                    let transfer = Unmanaged<Transfer>.fromOpaque(context!).takeUnretainedValue()
                    do {
                        try transfer.receive(header: header, status: status, bytes: Data(bytes: bytes!, count: count))
                        return true
                    } catch {
                        transfer.failure = error
                        return false
                    }
                }, { context in
                    Unmanaged<Transfer>.fromOpaque(context!).takeUnretainedValue().cancelled.flag
                        .load(ordering: .relaxed)
                }, &status,
            )
        }
        guard !cancelled.flag.load(ordering: .relaxed) else { throw CancellationError() }
        if let failure {
            throw failure
        }
        if let error {
            throw DaemonError.unavailable(String(cString: error))
        }
        if status == 304, case .validator = extra {
            return Response(data: data, tag: tag, unchanged: true)
        }
        let expected = method == "DELETE" && extra != nil ? 204 : 200
        guard status == expected else {
            struct Refusal: Decodable {
                var error: String
                var code: String
                var reason: String?
            }
            let refusal = try? JSONDecoder().decode(Refusal.self, from: data)
            throw DaemonError.refused(
                status: status, code: refusal?.code ?? "", reason: refusal?.reason,
                message: refusal?.error ?? "ev returned HTTP \(status).",
            )
        }
        return Response(data: data, tag: tag, unchanged: false)
    }

    private func receive(header: Bool, status: Int, bytes: Data) throws {
        if header {
            guard let line = String(data: bytes, encoding: .utf8), let colon = line.firstIndex(of: ":")
            else { return }
            let value = line[line.index(after: colon)...].trimmingCharacters(in: .whitespacesAndNewlines)
            switch line[..<colon].lowercased() {
            case "etag":
                // An ambiguous validator disables reuse of a good body.
                tag = tag == nil ? value : ""
            case "x-ev-lineage":
                guard lineage == nil, !value.isEmpty, value.utf8.allSatisfy({ (33 ... 126).contains($0) && $0 != 44 })
                else { throw DaemonError.invalid("Invalid stream lineage.") }
                lineage = value
            default: break
            }
        } else if status == 200, let consume {
            guard let lineage else { throw DaemonError.invalid("Missing stream lineage.") }
            try consume(lineage, bytes)
        } else {
            guard data.count + bytes.count <= 32 << 20 else {
                throw DaemonError.invalid("The server reply exceeds 32 MiB.")
            }
            data.append(bytes)
        }
    }
}
