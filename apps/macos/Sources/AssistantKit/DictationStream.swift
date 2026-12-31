import Foundation
import Network
import Synchronization

/// One recording over the same Unix socket as the conversation. The daemon
/// owns provider selection and login. Only a confirmed final leaves this stream.
package final class DictationStream: Sendable {
    package typealias Audio = AsyncThrowingStream<Data, any Error>

    private let request: Handshake
    private let socket: RoomMedia
    private let finishing = Atomic(false)

    package init(daemon: Daemon) throws {
        guard let request = Handshake(dictation: daemon.client) else {
            throw DaemonError.invalid("Invalid dictation client.")
        }
        self.request = request
        socket = RoomMedia(path: daemon.socket, request: request, reply: .text)
    }

    package func close() {
        socket.close()
    }

    package func ready() async throws {
        try await withThrowingTaskGroup(of: Void.self) { group in
            group.addTask {
                try await Task.sleep(for: .seconds(15))
                throw DaemonError.unavailable("The ev server took too long to start dictation.")
            }
            group.addTask { [self] in
                guard try await next().type == "ready" else { throw Self.invalid }
            }
            defer { group.cancelAll() }
            try await group.next()
        }
    }

    /// Deliver previews in order. The consumer chooses where to display them.
    package func transcribe(
        _ audio: Audio, preview: @escaping @Sendable (String) async -> Void,
    ) async throws -> String {
        defer { close() }
        return try await withThrowingTaskGroup(of: String?.self) { group in
            group.addTask { [self] in
                for try await samples in audio {
                    guard samples.count.isMultiple(of: 2) else { throw Self.invalid }
                    var rest = samples[...]
                    // The daemon accepts up to 100 ms of mono 24 kHz PCM16.
                    while !rest.isEmpty {
                        let chunk = rest.prefix(4800)
                        guard try await send(chunk, as: .binary) else { return nil }
                        rest = rest.dropFirst(chunk.count)
                    }
                }
                try Task.checkCancellation()
                finishing.store(true, ordering: .releasing)
                _ = try await send(Data("finish".utf8), as: .text)
                return nil
            }
            group.addTask { [self] in
                while true {
                    let event = try await next()
                    guard let text = event.text else { throw Self.invalid }
                    switch event.type {
                    case "preview": await preview(text)
                    case "final" where finishing.load(ordering: .acquiring): return text
                    default: throw Self.invalid
                    }
                }
            }
            defer { group.cancelAll() }
            for try await result in group {
                if let result {
                    return result
                }
            }
            throw Self.invalid
        }
    }

    /// Stop writing on failure. The reader drains any server explanation
    /// before reporting the transport error.
    private func send(_ data: Data, as opcode: NWProtocolWebSocket.Opcode) async throws -> Bool {
        try Task.checkCancellation()
        let failed = await withTaskCancellationHandler {
            await withCheckedContinuation { next in
                socket.send(data, as: opcode) { next.resume(returning: $0) }
            }
        } onCancel: {
            close()
        }
        return !failed
    }

    private struct Event: Decodable {
        let type: String
        let text: String?
        let error: String?
    }

    private static let disconnected = DaemonError
        .unavailable("Lost the connection to the ev server. Try dictating again.")
    private static let invalid = DaemonError.invalid("Unexpected dictation response from the ev server.")

    private func next() async throws -> Event {
        while true {
            let frame: Data?
            do {
                frame = try await socket.receive()
            } catch {
                try Task.checkCancellation()
                switch request.refusedStatus {
                case 404: throw DaemonError.unavailable("Update the ev server and run ev restart to enable dictation.")
                case 409: throw DaemonError.unavailable("Another dictation is in progress. Finish it and try again.")
                case 503: throw DaemonError.unavailable("The ev server is stopping. Try again after it restarts.")
                default: throw Self.disconnected
                }
            }
            guard let frame else { continue }
            guard let event = try? JSONDecoder().decode(Event.self, from: frame) else { throw Self.invalid }
            if event.type == "error" {
                guard let message = event.error, message.utf8.count <= 512 else { throw Self.invalid }
                throw DaemonError.invalid(message)
            }
            // The service joins at most 1,000 utterances with a space.
            // Its 1 MiB limit applies before separators and JSON escaping.
            guard event.error == nil, (event.text?.utf8.count ?? 0) <= (1 << 20) + 999,
                  event.type != "ready" || event.text == nil else { throw Self.invalid }
            return event
        }
    }
}
