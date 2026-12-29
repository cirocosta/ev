import CryptoKit
import EvKit
import EvVoice
import Foundation
import Network
import Synchronization

/// Network.framework owns the WebSocket (masking, control frames, and
/// message boundaries). Its URL handshake cannot name a Unix socket.
final class RoomMedia: RoomSocket {
    private typealias DictationEvents = AsyncThrowingStream<Data, any Error>
    private let connection: NWConnection
    private let closed = Atomic(false)
    private let pending: (stream: DictationEvents, continuation: DictationEvents.Continuation)?
    private let reply: NWProtocolWebSocket.Opcode

    convenience init(http: SocketHTTP, key: RoomKey) {
        self.init(path: http.socket, request: Handshake(key: key, client: http.client), reply: .binary)
    }

    init(path: String, request: Handshake?, reply: NWProtocolWebSocket.Opcode) {
        self.reply = reply
        let parameters = NWParameters.tcp
        let frames = NWProtocolWebSocket.Options()
        frames.skipHandshake = true
        frames.autoReplyPing = true
        // Codex allows 1 MiB of transcript before JSON escaping.
        frames.maximumMessageSize = reply == .binary ? LiveRoom.packetBytes : 8 << 20
        let upgrade = NWProtocolFramer.Options(definition: .init(implementation: Upgrade.self))
        upgrade["request"] = request
        parameters.defaultProtocolStack.applicationProtocols = [frames, upgrade]
        let socket = NWConnection(to: .unix(path: path), using: parameters)
        connection = socket
        pending = reply == .text ? DictationEvents.makeStream(bufferingPolicy: .bufferingNewest(2)) : nil
        socket.stateUpdateHandler = { [weak socket] state in
            // A vanished daemon must not attach this room after a restart.
            if case .waiting = state {
                socket?.cancel()
            }
        }
        // Network.framework can process a close before an unclaimed
        // message. Before audio ev sends at most ready and an error.
        // Reserve both reads. Later previews replace one another and
        // the final or error is always last. ev waits for receipt before
        // closing, so the reader need not keep up with every preview.
        if let pending {
            read(into: pending.continuation)
            read(into: pending.continuation)
        }
        socket.start(queue: DispatchQueue(label: "ev.room.media", qos: .userInteractive))
    }

    func send(_ packet: Data, done: @escaping @Sendable (Bool) -> Void) {
        send(packet, as: .binary, done: done)
    }

    func send(_ packet: Data, as opcode: NWProtocolWebSocket.Opcode, done: @escaping @Sendable (Bool) -> Void) {
        guard !closed.load(ordering: .acquiring) else { return done(true) }
        let context = NWConnection.ContentContext(
            identifier: "voice", metadata: [NWProtocolWebSocket.Metadata(opcode: opcode)],
        )
        let sent = NWConnection.SendCompletion.contentProcessed { [events = pending?.continuation] error in
            // deliver an already queued refusal before a failed write.
            if let error {
                events?.finish(throwing: error)
            }
            done(error != nil)
        }
        connection.send(content: packet, contentContext: context, isComplete: true, completion: sent)
    }

    func receive() async throws -> Data? {
        try await withTaskCancellationHandler {
            guard !closed.load(ordering: .acquiring) else { throw CancellationError() }
            if let pending {
                var reader = pending.stream.makeAsyncIterator()
                guard let message = try await reader.next(), !closed.load(ordering: .acquiring) else {
                    throw CancellationError()
                }
                return message
            }
            return try await withCheckedThrowingContinuation { next in
                read { next.resume(with: $0) }
            }
        } onCancel: {
            close()
        }
    }

    /// keep reading while the main actor displays a preview.
    private func read(into output: DictationEvents.Continuation) {
        read { [weak self] result in
            guard let self, !closed.load(ordering: .acquiring) else { return }
            switch result {
            case let .success(data):
                if let data, case .terminated = output.yield(data) {
                    return
                }
                read(into: output)
            case let .failure(error): output.finish(throwing: error)
            }
        }
    }

    private func read(_ done: @Sendable @escaping (Result<Data?, any Error>) -> Void) {
        connection.receiveMessage { [reply] data, context, complete, error in
            let metadata = context?.protocolMetadata(definition: NWProtocolWebSocket.definition)
            let opcode = (metadata as? NWProtocolWebSocket.Metadata)?.opcode
            // a complete dictation reply can arrive with EPIPE when
            // Network.framework replies to a close on the same read.
            if opcode == reply, complete, let data, reply == .text || error == nil {
                return done(.success(data))
            }
            if let error {
                return done(.failure(error))
            }
            switch opcode {
            case .ping, .pong: done(.success(nil))
            default: done(.failure(NWError.posix(.ECONNRESET)))
            }
        }
    }

    func close() {
        guard !closed.exchange(true, ordering: .acquiringAndReleasing) else { return }
        // Dictation has a separate finish command. Cancelling must discard
        // pending audio even when the daemon has stopped reading.
        if let pending {
            pending.continuation.finish(throwing: CancellationError())
            return connection.forceCancel()
        }
        guard case .ready = connection.state else { return connection.cancel() }
        // An EOF before DELETE is a lost media link to ev. Tell it the
        // person hung up, even when the socket wins that race.
        let frame = NWProtocolWebSocket.Metadata(opcode: .close)
        frame.closeCode = .protocolCode(.normalClosure)
        let context = NWConnection.ContentContext(identifier: "close", metadata: [frame])
        let sent = NWConnection.SendCompletion.contentProcessed { [connection] _ in connection.cancel() }
        connection.send(content: Data(), contentContext: context, isComplete: true, completion: sent)
        DispatchQueue.global().asyncAfter(deadline: .now() + 0.5) { [weak connection] in connection?.cancel() }
    }

    var closing: String {
        "local media ended"
    }
}

/// One HTTP/1.1 upgrade. No redirects, subprotocols or extensions.
final class Handshake: Sendable {
    let request: Data
    private let accept: String
    private let refusal = Atomic(0)

    var refusedStatus: Int {
        refusal.load(ordering: .acquiring)
    }

    convenience init?(key: RoomKey, client: String) {
        guard LinkedStatusRequest.validID(key.session), LinkedStatusRequest.validID(key.room),
              key.generation > 0,
              UUID(uuidString: key.attempt)?.uuidString.lowercased() == key.attempt else { return nil }
        let path = "/v1/sessions/\(key.session)/voice/rooms/\(key.room)/media?generation=\(key.generation)"
        self.init(path: path, client: client, headers: ["X-Ev-Voice-Attempt: \(key.attempt)"])
    }

    convenience init?(dictation client: String) {
        self.init(path: "/v1/dictation", client: client, headers: [])
    }

    private init?(path: String, client: String, headers: [String]) {
        guard !client.isEmpty, client.utf8.allSatisfy({ (33 ... 126).contains($0) }) else { return nil }
        let nonce = Data((0 ..< 16).map { _ in UInt8.random(in: .min ... .max) }).base64EncodedString()
        // RFC 6455, section 4.2.2.
        let challenge = nonce + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        accept = Data(Insecure.SHA1.hash(data: Data(challenge.utf8))).base64EncodedString()
        let fields = [
            "GET \(path) HTTP/1.1", "Host: localhost", "Upgrade: websocket", "Connection: Upgrade",
            "Sec-WebSocket-Key: \(nonce)", "Sec-WebSocket-Version: 13", "X-Ev-Client: \(client)",
        ] + headers + ["", ""]
        request = Data(fields.joined(separator: "\r\n").utf8)
    }

    func accepts(_ header: Data) -> Bool {
        guard let text = String(data: header, encoding: .ascii) else { return false }
        let lines = text.components(separatedBy: "\r\n")
        guard let parts = lines.first?.split(separator: " "), parts.count >= 2,
              parts[0] == "HTTP/1.1" else { return false }
        guard parts[1] == "101" else {
            refusal.store(Int(parts[1]) ?? 0, ordering: .releasing)
            return false
        }
        var fields = [String: String]()
        for line in lines.dropFirst() where !line.isEmpty {
            guard let colon = line.firstIndex(of: ":") else { return false }
            let field = line[..<colon].lowercased()
            guard fields[field] == nil else { return false }
            fields[field] = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
        }
        return fields["upgrade"]?.lowercased() == "websocket" &&
            fields["connection"]?.lowercased().split(separator: ",").contains {
                $0.trimmingCharacters(in: .whitespaces) == "upgrade"
            } == true && fields["sec-websocket-accept"] == accept &&
            fields["sec-websocket-extensions"] == nil && fields["sec-websocket-protocol"] == nil
    }
}

private final class Upgrade: NWProtocolFramerImplementation {
    typealias Pipe = NWProtocolFramer.Instance
    static let label = "ev room upgrade"
    private let handshake: Handshake?
    private let limit = 16384
    private let terminator = Data("\r\n\r\n".utf8)
    private var upgraded = false
    private var header = Data()

    required init(framer: Pipe) {
        handshake = framer.options["request"] as? Handshake
    }

    func start(framer: Pipe) -> NWProtocolFramer.StartResult {
        guard let handshake else {
            framer.markFailed(error: .posix(.EINVAL))
            return .willMarkReady
        }
        framer.scheduleWakeup(wakeupTime: .milliseconds(5000))
        framer.writeOutput(data: handshake.request)
        return .willMarkReady
    }

    func handleInput(framer: Pipe) -> Int {
        var extra = 0
        var failed = false
        _ = framer.parseInput(minimumIncompleteLength: 1, maximumLength: limit - header.count) { buffer, last in
            guard let buffer else {
                failed = last
                return 0
            }
            // Consume the whole fragment. An incomplete first buffer
            // otherwise remains at the front of every subsequent read.
            let prior = header.count
            header.append(contentsOf: buffer)
            let range = max(0, prior - 3) ..< header.count
            guard let end = header.range(of: terminator, in: range)?.upperBound else {
                failed = last || header.count >= limit
                return buffer.count
            }
            guard handshake?.accepts(header.prefix(end)) == true else {
                failed = true
                return 0
            }
            extra = header.count - end
            header = Data()
            upgraded = true
            return end - prior
        }
        if failed {
            framer.markFailed(error: .posix(.EPROTO))
            return 0
        }
        guard upgraded else { return 1 }
        framer.passThroughOutput()
        // The first audio frame or ping may share the last header read.
        if extra > 0 {
            // A false return schedules delivery when more input arrives.
            _ = framer.deliverInputNoCopy(length: extra, message: .init(instance: framer), isComplete: false)
        }
        framer.passThroughInput()
        framer.markReady()
        return 0
    }

    func handleOutput(framer: Pipe, message _: NWProtocolFramer.Message, messageLength: Int, isComplete _: Bool) {
        guard upgraded else { return framer.markFailed(error: .posix(.EPROTO)) }
        do { try framer.writeOutputNoCopy(length: messageLength) } catch { framer.markFailed(error: .posix(.EIO)) }
    }

    func wakeup(framer: Pipe) {
        if !upgraded {
            framer.markFailed(error: .posix(.ETIMEDOUT))
        }
    }

    func stop(framer _: Pipe) -> Bool {
        true
    }

    func cleanup(framer _: Pipe) {}
}
