@testable import AssistantKit
import CryptoKit
import Darwin
import EvKit
import Foundation
import Network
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

@Test(arguments: [false, true])
func `dictation preserves a server refusal next to the close frame`(close: Bool) async throws {
    let peer = try Peer()
    let stream = try DictationStream(daemon: Daemon(socket: peer.path))
    defer { stream.close() }
    async let reply = peer.exchange { fd, request in
        let message = peer.event(#"{"type":"error","error":"Run codex login."}"#)
        let tail = close ? Data([0x88, 0]) : Data()
        try peer.writeBytes(Data(response(request).utf8) + message + tail, to: fd)
        try peer.waitForClose(fd, acceptReply: close)
        return Data()
    }
    // Give the socket time to process the close before reading the refusal.
    if close {
        _ = try await reply
    }
    await #expect(throws: DaemonError.invalid("Run codex login.")) { try await stream.ready() }
    stream.close()
    _ = try await reply
}

@Test(arguments: [false, true])
func `dictation reports a refusal while starting the microphone`(hasAudio: Bool) async throws {
    let peer = try Peer()
    let stream = try DictationStream(daemon: Daemon(socket: peer.path))
    defer { stream.close() }
    async let reply = peer.exchange { fd, request in
        let ready = peer.event(#"{"type":"ready"}"#)
        let error = peer.event(#"{"type":"error","error":"Run codex login."}"#)
        try peer.writeBytes(Data(response(request).utf8) + ready + error + Data([0x88, 0]), to: fd)
        try peer.waitForClose(fd, acceptReply: true)
        return Data()
    }
    // Wait for the WebSocket close acknowledgement before the reader runs.
    _ = try await reply
    try await stream.ready()
    let input = DictationStream.Audio.makeStream()
    defer { input.continuation.finish() }
    if hasAudio {
        input.continuation.yield(Data([1, 0]))
    }
    await #expect(throws: DaemonError.invalid("Run codex login.")) {
        _ = try await stream.transcribe(input.stream) { _ in Issue.record("unexpected preview") }
    }
}

@Test func `dictation reports the final when preview display falls behind`() async throws {
    let peer = try Peer()
    let socket = RoomMedia(path: peer.path, request: Handshake(dictation: "mac-test"), reply: .text)
    defer { socket.close() }
    let last = #"{"type":"preview","text":"part 6"}"#
    let final = #"{"type":"final","text":"confirmed"}"#
    async let reply = peer.exchange { fd, request in
        let ready = peer.event(#"{"type":"ready"}"#)
        try peer.writeBytes(Data(response(request).utf8) + ready, to: fd)
        _ = try peer.frame(0x82, from: fd)
        for i in 1 ... 6 {
            let preview = peer.event(#"{"type":"preview","text":"part \#(i)"}"#)
            try peer.writeBytes(preview, to: fd)
        }
        _ = try peer.frame(0x81, from: fd)
        try peer.writeBytes(peer.event(final), to: fd)
        // Cross both outstanding reads and one new one. Keep the
        // application reader paused until the peer has closed.
        for _ in 0 ..< 3 {
            try peer.writeBytes(Data([0x89, 1, 1]), to: fd)
            _ = try peer.frame(0x8A, from: fd)
        }
        try peer.writeBytes(Data([0x88, 0]), to: fd)
        try peer.waitForClose(fd, acceptReply: true)
        return Data()
    }
    _ = try await socket.receive()
    for (packet, opcode) in [(Data([1, 0]), NWProtocolWebSocket.Opcode.binary), (Data("finish".utf8), .text)] {
        let failed = await withCheckedContinuation { done in
            socket.send(packet, as: opcode) { done.resume(returning: $0) }
        }
        #expect(!failed)
    }
    _ = try await reply
    #expect(try await socket.receive() == Data(last.utf8))
    #expect(try await socket.receive() == Data(final.utf8))
}

private extension Peer {
    func waitForClose(_ fd: Int32, acceptReply: Bool = false) throws {
        var byte: UInt8 = 0
        while true {
            let count = Darwin.read(fd, &byte, 1)
            if count == 0 {
                return
            }
            guard count > 0 else { throw POSIXError(.EIO) }
            if acceptReply {
                #expect(byte == 0x88)
                return
            }
        }
    }

    func frame(_ opcode: UInt8, from fd: Int32) throws -> Data {
        let start = try readBytes(2, from: fd)
        guard start[0] == opcode, start[1] & 0x80 != 0 else { throw POSIXError(.EPROTO) }
        var length = Int(start[1] & 127)
        if length == 126 {
            let bytes = try readBytes(2, from: fd)
            length = Int(bytes[0]) * 256 + Int(bytes[1])
        }
        let mask = try readBytes(4, from: fd)
        return try Data(readBytes(length, from: fd).enumerated().map { $1 ^ mask[$0 % 4] })
    }

    func event(_ json: String) -> Data {
        let data = Data(json.utf8)
        if data.count < 126 {
            return Data([0x81, UInt8(data.count)]) + data
        }
        if data.count > 65535 {
            let length = withUnsafeBytes(of: UInt64(data.count).bigEndian) { Data($0) }
            return Data([0x81, 127]) + length + data
        }
        return Data([0x81, 126, UInt8(data.count >> 8), UInt8(data.count & 255)]) + data
    }
}

@Test(arguments: [404, 409, 503])
func `dictation explains an old daemon, a busy microphone and shutdown`(status: Int) async throws {
    let peer = try Peer()
    let stream = try DictationStream(daemon: Daemon(socket: peer.path))
    defer { stream.close() }
    async let reply = peer.exchange { fd, _ in
        try peer.writeBytes(Data("HTTP/1.1 \(status) Error\r\nContent-Length: 0\r\n\r\n".utf8), to: fd)
        // As in ev, keep the HTTP/1.1 connection alive. Immediate EOF
        // can tear down Network.framework before it reads the header.
        try peer.waitForClose(fd)
        return Data()
    }
    do {
        try await stream.ready()
        Issue.record("unexpected upgrade")
    } catch {
        let expected = switch status {
        case 404: "ev restart"
        case 409: "in progress"
        default: "stopping"
        }
        #expect(error.localizedDescription.contains(expected))
    }
    _ = try await reply
}

@Test func `a dropped connection during the upgrade cannot start dictation`() async throws {
    let peer = try Peer()
    let stream = try DictationStream(daemon: Daemon(socket: peer.path))
    defer { stream.close() }
    async let reply = peer.exchange { fd, _ in
        try peer.writeBytes(Data("HTTP/1.1 101 Switching Protocols\r\n".utf8), to: fd)
        return Data()
    }
    await #expect(throws: DaemonError.self) { try await stream.ready() }
    _ = try await reply
}

@Test func `dictation streams whole samples and keeps the final separate from the preview`() async throws {
    let peer = try Peer()
    let stream = try DictationStream(daemon: Daemon(socket: peer.path))
    defer { stream.close() }
    let words = String(repeating: "long preview ", count: 100)
    let samples = Data(repeating: 11, count: 4800) + Data([1, 2, 3, 4])
    async let reply = peer.exchange { fd, request in
        #expect(request.hasPrefix("GET /v1/dictation HTTP/1.1\r\n"))
        #expect(request.contains("\r\nX-Ev-Client: mac-"))
        #expect(!request.contains("X-Ev-Voice-Attempt"))
        try peer.writeBytes(Data(response(request).utf8) + peer.event(#"{"type":"ready"}"#), to: fd)
        let first = try peer.frame(0x82, from: fd)
        #expect(first.count == 4800)
        try peer.writeBytes(peer.event(#"{"type":"preview","text":"\#(words)"}"#), to: fd)
        let tail = try peer.frame(0x82, from: fd)
        let command = try peer.frame(0x81, from: fd)
        #expect(command == Data("finish".utf8))
        try peer.writeBytes(peer.event(#"{"type":"final","text":"confirmed"}"#), to: fd)
        try peer.waitForClose(fd)
        return first + tail
    }
    try await stream.ready()
    let input = DictationStream.Audio.makeStream()
    input.continuation.yield(samples)
    input.continuation.finish()
    let final = try await confirmation("one preview") { preview in
        try await stream.transcribe(input.stream) { text in
            #expect(text == words)
            preview()
        }
    }
    let received = try await reply
    #expect(received == samples)
    #expect(final == "confirmed")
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

    typealias Exchange = @Sendable (Int32, String) throws -> Data

    func exchange(_ handle: Exchange? = nil) async throws -> Data {
        try await withCheckedThrowingContinuation { result in
            DispatchQueue.global().async {
                result.resume(with: Result { try self.serve(handle) })
            }
        }
    }

    private func serve(_ handle: Exchange?) throws -> Data {
        var event = pollfd(fd: listener, events: Int16(POLLIN), revents: 0)
        guard poll(&event, 1, 4000) > 0 else { throw POSIXError(.ETIMEDOUT) }
        let fd = accept(listener, nil, nil)
        guard fd >= 0 else { throw POSIXError(.EIO) }
        defer { Darwin.close(fd) }
        // Bound a stalled protocol exchange independently of AppKit layout.
        var timeout = timeval(tv_sec: 15, tv_usec: 0)
        var one: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        var header = Data()
        while header.count < 8192, header.suffix(4) != Data("\r\n\r\n".utf8) {
            header += try readBytes(1, from: fd)
        }
        guard let text = String(data: header, encoding: .ascii) else { throw POSIXError(.EPROTO) }
        if let handle {
            return try handle(fd, text)
        }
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

    func readBytes(_ count: Int, from fd: Int32) throws -> Data {
        var data = Data(count: count)
        let read = data.withUnsafeMutableBytes { recv(fd, $0.baseAddress, count, MSG_WAITALL) }
        guard read == count else { throw POSIXError(.EIO) }
        return data
    }

    func writeBytes(_ bytes: Data, to fd: Int32) throws {
        let sent = bytes.withUnsafeBytes { Darwin.write(fd, $0.baseAddress, $0.count) }
        guard sent == bytes.count else { throw POSIXError(.EIO) }
    }
}

@Test(arguments: ["early", "malformed", "conflicting", "oversized", "disconnect", "cancel"])
func `dictation refuses unconfirmed text over the socket`(failure: String) async throws {
    let peer = try Peer()
    let stream = try DictationStream(daemon: Daemon(socket: peer.path))
    defer { stream.close() }
    async let reply = peer.exchange { fd, request in
        try peer.writeBytes(Data(response(request).utf8) + peer.event(#"{"type":"ready"}"#), to: fd)
        _ = try peer.frame(0x82, from: fd)
        try peer.writeBytes(peer.event(#"{"type":"preview","text":"temporary"}"#), to: fd)
        if failure == "cancel" {
            try peer.waitForClose(fd)
            return Data()
        }
        if failure != "early" {
            let command = try peer.frame(0x81, from: fd)
            #expect(command == Data("finish".utf8))
        }
        let result: String
        switch failure {
        case "disconnect": return Data()
        case "malformed": result = #"{"type":"final","text":99}"#
        case "conflicting": result = #"{"type":"final","error":"failed","text":"ignore"}"#
        case "oversized":
            let oversized = String(repeating: "x", count: 2 << 20)
            result = #"{"type":"final","text":"\#(oversized)"}"#
        default: result = #"{"type":"final","text":"too early"}"#
        }
        try peer.writeBytes(peer.event(result), to: fd)
        try peer.waitForClose(fd)
        return Data()
    }
    try await stream.ready()
    let input = DictationStream.Audio.makeStream()
    input.continuation.yield(Data([0, 0]))
    await #expect(throws: (any Error).self) {
        try await confirmation("temporary text before refusal") { preview in
            _ = try await stream.transcribe(input.stream) { text in
                #expect(text == "temporary")
                preview()
                if failure == "cancel" {
                    stream.close()
                } else if failure != "early" {
                    input.continuation.finish()
                }
            }
        }
    }
    _ = try await reply
}
