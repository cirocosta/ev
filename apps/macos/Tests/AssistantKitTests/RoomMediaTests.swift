@testable import AssistantKit
import CryptoKit
import Darwin
import EvKit
import Foundation
import Testing

private func room() -> RoomKey {
    RoomKey(session: newID(), room: newID(), generation: 7, attempt: UUID().uuidString.lowercased())
}

private let audio = Data(repeating: 41, count: LiveRoom.packetBytes)

@Test func `upgrade binds the media request and refuses wrong responses`() throws {
    var key = room()
    let request = try #require(Handshake(key: key, client: "mac-demo"))
    let text = try #require(String(data: request.request, encoding: .ascii))
    #expect(text.hasPrefix("GET /v1/sessions/\(key.session)/voice/rooms/\(key.room)/media?generation=7 HTTP/1.1\r\n"))
    #expect(text.contains("\r\nX-Ev-Client: mac-demo\r\n"))
    #expect(text.contains("\r\nX-Ev-Voice-Attempt: \(key.attempt)\r\n"))
    let reply = try response(text)
    #expect(request.accepts(Data(reply.utf8)))
    for other in [
        reply.replacingOccurrences(of: "101", with: "302"),
        reply.replacingOccurrences(of: "Upgrade: websocket", with: "Upgrade: other"),
        reply.replacingOccurrences(of: "Accept: ", with: "Accept: x"),
        reply.replacingOccurrences(of: "Connection:", with: "Sec-WebSocket-Extensions: test\r\nConnection:"),
    ] {
        #expect(!request.accepts(Data(other.utf8)))
    }
    key.room = "../room"
    #expect(Handshake(key: key, client: "mac-demo") == nil)
}

private func response(_ request: String) throws -> String {
    let field = "Sec-WebSocket-Key: "
    let lines = request.components(separatedBy: "\r\n")
    let nonce = try #require(lines.first { $0.hasPrefix(field) }).dropFirst(field.count)
    let challenge = nonce + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
    let answer = Data(Insecure.SHA1.hash(data: Data(challenge.utf8))).base64EncodedString()
    return "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
        + "Sec-WebSocket-Accept: \(answer)\r\n\r\n"
}

@Test func `a split upgrade preserves a coalesced ping and the first media frame`() async throws {
    let peer = try Peer()
    let media = RoomMedia(http: SocketHTTP(socket: peer.path), key: room())
    defer { media.close() }
    async let reply = peer.exchange()
    var first = try await media.receive()
    if first == nil {
        first = try await media.receive()
    }
    #expect(first == audio)
    let failed = await withCheckedContinuation { done in
        media.send(audio) { done.resume(returning: $0) }
    }
    #expect(!failed)
    media.close()
    let received = try await reply
    #expect(received == audio)
    await #expect(throws: CancellationError.self) { _ = try await media.receive() }
}

@Test func `a missing media socket ends a pending receive`() async {
    let media = RoomMedia(http: SocketHTTP(socket: "/tmp/\(newID())/missing.sock"), key: room())
    defer { media.close() }
    await #expect(throws: (any Error).self) { _ = try await media.receive() }
}

@Test func `a voice status poll times out promptly on a silent local socket`() async throws {
    // Listen, but never answer the status request.
    let peer = try Peer()
    defer { withExtendedLifetime(peer) {} }
    let poll = Task { try await SocketHTTP(socket: peer.path).room(room()) }
    let watchdog = Task {
        try await Task.sleep(for: .seconds(4))
        poll.cancel()
    }
    defer { watchdog.cancel() }
    do {
        _ = try await poll.value
        Issue.record("A silent peer returned a snapshot")
    } catch DaemonError.unavailable {
        // The local poll has its own deadline.
    } catch is CancellationError {
        Issue.record("Room status still pending after four seconds")
    }
}

/// Exercise the actual Network.framework protocol stack. A plain Unix
/// listener can split the header and write the ping in the same packet.
private final class Peer: Sendable {
    let path = "/tmp/ev-\(UUID().uuidString).sock"
    let listener: Int32

    init() throws {
        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw POSIXError(.ENOTSOCK) }
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let length = MemoryLayout<sockaddr_un>.size
        address.sun_len = UInt8(length)
        let bytes = path.utf8
        withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: bytes) }
        let bound = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.bind(fd, $0, socklen_t(length)) }
        }
        guard bound == 0, listen(fd, 1) == 0 else {
            if bound == 0 {
                unlink(path)
            }
            Darwin.close(fd)
            throw POSIXError(.EADDRINUSE)
        }
        listener = fd
    }

    deinit {
        Darwin.close(listener)
        unlink(path)
    }

    func exchange() async throws -> Data {
        try await withCheckedThrowingContinuation { result in
            DispatchQueue.global().async {
                result.resume(with: Result { try self.serve() })
            }
        }
    }

    private func serve() throws -> Data {
        var event = pollfd(fd: listener, events: Int16(POLLIN), revents: 0)
        guard poll(&event, 1, 4000) > 0 else { throw POSIXError(.ETIMEDOUT) }
        let fd = accept(listener, nil, nil)
        guard fd >= 0 else { throw POSIXError(.EIO) }
        defer { Darwin.close(fd) }
        var timeout = timeval(tv_sec: 4, tv_usec: 0)
        var one: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        var header = Data()
        while header.count < 8192, header.suffix(4) != Data("\r\n\r\n".utf8) {
            header += try readBytes(1, from: fd)
        }
        guard let text = String(data: header, encoding: .ascii) else { throw POSIXError(.EPROTO) }
        let reply = try Data(response(text).utf8)
        try writeBytes(reply.prefix(13), to: fd)
        usleep(20000)
        let frames = Data([0x89, 1, 0x41, 0x82, 126, 3, 208]) + audio
        try writeBytes(reply.dropFirst(13) + frames, to: fd)
        let pong = try readBytes(2, from: fd)
        guard pong == Data([0x8A, 0x81]) else { throw POSIXError(.EPROTO) }
        let ping = try readBytes(5, from: fd)
        guard ping[0] ^ ping[4] == 0x41 else { throw POSIXError(.EPROTO) }
        let packet = try readBytes(4, from: fd)
        guard packet == Data([0x82, 0xFE, 3, 208]) else { throw POSIXError(.EPROTO) }
        let mask = try readBytes(4, from: fd)
        let payload = try readBytes(LiveRoom.packetBytes, from: fd)
        let close = try readBytes(8, from: fd)
        guard close.prefix(2) == Data([0x88, 0x82]), close[2] ^ close[6] == 3, close[3] ^ close[7] == 232 else {
            throw POSIXError(.EPROTO)
        }
        return Data(payload.enumerated().map { $1 ^ mask[$0 % 4] })
    }

    private func readBytes(_ count: Int, from fd: Int32) throws -> Data {
        var data = Data(count: count)
        let read = data.withUnsafeMutableBytes { recv(fd, $0.baseAddress, count, MSG_WAITALL) }
        guard read == count else { throw POSIXError(.EIO) }
        return data
    }

    private func writeBytes(_ bytes: Data, to fd: Int32) throws {
        let sent = bytes.withUnsafeBytes { Darwin.write(fd, $0.baseAddress, $0.count) }
        guard sent == bytes.count else { throw POSIXError(.EIO) }
    }
}
