import Darwin
import EvKit
import Foundation

/// A saved send may already be on the server. Reading it is never a
/// request to deliver it again, especially if control may have changed.
struct SavedSend: Codable, Sendable, Equatable {
    let input: Submission
    let takingControl: Bool

    var valid: Bool {
        let target = input.target
        if case let .named(id) = target.assistant, !LinkedStatusRequest.validID(id) {
            return false
        }
        guard [input.id, target.session, target.incarnation].allSatisfy(LinkedStatusRequest.validID),
              !target.domain.account.isEmpty, !target.domain.server.isEmpty, !input.lineage.isEmpty,
              input.text.utf8.count <= 1 << 20, input.attachments.count <= 8,
              !input.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !input.attachments.isEmpty
        else { return false }
        // Attachment can decode incomplete historical events. A retry
        // needs the exact uploaded references and names.
        return input.attachments.allSatisfy { file in
            file.ref.utf8.count == 64 && file.ref.utf8
                .allSatisfy { (48 ... 57).contains($0) || (97 ... 102).contains($0) }
                && !file.name.isEmpty && (1 ... 16 << 20).contains(file.size) && file.width > 0 && file.height > 0
        }
    }
}

/// Keep the files beside the selected socket so a test server never
/// reads the user's pending messages. Only the first send creates a file.
actor Outbox {
    struct Contents: Sendable {
        var messages: [SavedSend] = []
        var unreadable = 0
    }

    let directory: URL
    private let files = FileManager.default

    init(directory: URL) {
        self.directory = directory
    }

    func load(for owner: DaemonInfo.Owner) async throws -> Contents {
        guard files.fileExists(atPath: directory.path) else { return Contents() }
        return try await locked {
            var contents = Contents()
            let urls = try files.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
            for url in urls.sorted(by: { $0.lastPathComponent < $1.lastPathComponent })
                where url.pathExtension == "json"
            {
                guard let saved = try? read(url) else {
                    contents.unreadable += 1
                    continue
                }
                if saved.input.target.domain == owner {
                    contents.messages.append(saved)
                }
            }
            return contents
        }
    }

    /// Publish a complete private file without replacing another writer's
    /// entry. A retry may only use the still-present original payload.
    func prepare(_ send: SavedSend, retry: Bool) async throws {
        guard send.valid else { throw DaemonError.invalid("Could not verify the outgoing message.") }
        if !retry {
            try files.createDirectory(
                at: directory,
                withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700],
            )
        }
        try await locked {
            let url = file(send)
            if retry {
                guard !send.takingControl, try read(url) == send else {
                    throw DaemonError.invalid("The saved message changed. Check the conversation.")
                }
                return
            }
            let temporary = directory.appending(path: newID() + ".tmp")
            let bytes = try JSONEncoder().encode(send)
            let fd = open(temporary.path, O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC, 0o600)
            guard fd >= 0 else { throw POSIXError(.init(rawValue: errno) ?? .EIO) }
            defer { try? files.removeItem(at: temporary) }
            let handle = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
            try handle.write(contentsOf: bytes)
            try handle.synchronize()
            try handle.close()
            try files.linkItem(at: temporary, to: url)
        }
    }

    func remove(_ send: SavedSend) async throws {
        try await locked {
            let url = file(send)
            guard files.fileExists(atPath: url.path) else { return }
            guard try read(url) == send else { throw DaemonError.invalid("The saved message changed.") }
            try files.removeItem(at: url)
        }
    }

    private func file(_ send: SavedSend) -> URL {
        directory.appending(path: send.input.id + ".json")
    }

    private func read(_ url: URL) throws -> SavedSend {
        let attributes = try files.attributesOfItem(atPath: url.path)
        guard attributes[.type] as? FileAttributeType == .typeRegular,
              let size = attributes[.size] as? Int, size <= 8 << 20
        else {
            throw DaemonError.invalid("Invalid saved message file.")
        }
        let send = try JSONDecoder().decode(SavedSend.self, from: Data(contentsOf: url))
        guard send.valid, url.lastPathComponent == file(send).lastPathComponent else {
            throw DaemonError.invalid("Invalid saved message.")
        }
        return send
    }

    /// Separate launches may try to settle the same record. Lock only
    /// while accessing the files, never across a request to the daemon.
    private func locked<T>(_ body: () throws -> T) async throws -> T {
        let fd = open(directory.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard fd >= 0 else { throw POSIXError(.init(rawValue: errno) ?? .EIO) }
        defer { close(fd) }
        var info = stat()
        guard fstat(fd, &info) == 0, info.st_uid == getuid(), info.st_mode & 0o077 == 0 else {
            throw DaemonError.invalid("The private outbox is unavailable. Check its permissions and try again.")
        }
        // Another launch may be syncing a file. Yield the worker while
        // waiting, and keep recovery possible if that process stalls.
        let deadline = ContinuousClock.now + .seconds(1)
        while flock(fd, LOCK_EX | LOCK_NB) != 0 {
            let error = errno
            guard error == EWOULDBLOCK || error == EINTR else { throw POSIXError(.init(rawValue: error) ?? .EIO) }
            guard ContinuousClock.now < deadline else {
                throw DaemonError.unavailable("The outbox is busy. Try again.")
            }
            try await Task.sleep(for: .milliseconds(20))
        }
        return try body()
    }
}
