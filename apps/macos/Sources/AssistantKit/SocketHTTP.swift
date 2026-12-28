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
}

/// One connection per request. A streaming consumer runs on the transfer
/// thread, so a busy reader applies backpressure all the way to the socket.
struct SocketHTTP: LocalTransport {
    typealias Consumer = @Sendable (_ lineage: String, _ bytes: Data) throws -> Void

    let socket: String
    let client = "mac-" + UUID().uuidString.lowercased()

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
        let cancelled = Cancellation()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                // libcurl performs blocking I/O. It must not occupy the
                // cooperative executor, even when the server is idle.
                DispatchQueue.global(qos: .userInitiated).async {
                    let transfer = Transfer(consume: consume, cancelled: cancelled)
                    continuation.resume(with: Result {
                        try transfer.run(self, path: path, method: method, body: body)
                    })
                }
            }
        } onCancel: {
            cancelled.flag.store(true, ordering: .relaxed)
        }
    }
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
    private var failure: Error?

    init(consume: SocketHTTP.Consumer?, cancelled: Cancellation) {
        self.consume = consume
        self.cancelled = cancelled
    }

    func run(_ http: SocketHTTP, path: String, method: String, body: Data) throws -> Data {
        guard !cancelled.flag.load(ordering: .relaxed) else { throw CancellationError() }
        var status = 0
        let error = body.withUnsafeBytes { bytes in
            ev_exchange(
                http.socket, "http://localhost" + path, "X-Ev-Client: " + http.client,
                path.hasSuffix("/blobs") ? "Content-Type: application/octet-stream" : "Content-Type: application/json",
                method,
                bytes.baseAddress, bytes.count, consume != nil, Unmanaged.passUnretained(self).toOpaque(),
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
        guard status == 200 else {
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
        return data
    }

    private func receive(header: Bool, status: Int, bytes: Data) throws {
        if header {
            guard let line = String(data: bytes, encoding: .utf8) else { return }
            if let colon = line.firstIndex(of: ":"), line[..<colon].lowercased() == "x-ev-lineage" {
                let value = line[line.index(after: colon)...].trimmingCharacters(in: .whitespacesAndNewlines)
                guard lineage == nil, !value.isEmpty, value.utf8.allSatisfy({ (33 ... 126).contains($0) && $0 != 44 })
                else { throw DaemonError.invalid("Invalid stream lineage.") }
                lineage = value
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
