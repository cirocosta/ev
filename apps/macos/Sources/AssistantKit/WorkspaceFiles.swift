import EvKit
import Foundation
import ImageIO

package struct WorkspaceKey: Equatable, Sendable {
    package let target: Target
    package let root: String
    package let lineage: String

    package init(_ view: Conversation) {
        target = view.target
        root = view.cwd
        lineage = view.lineage
    }
}

package struct FolderContents: Decodable, Sendable {
    package struct Entry: Decodable, Sendable {
        package let name: String
        package let directory: Bool
        package let gitStatus: String?
        enum CodingKeys: String, CodingKey { case name, directory, gitStatus = "git_status" }
    }

    package let path: String
    package let entries: [Entry]
    package let truncated: Bool
    package let gitDeferred: Bool?
    enum CodingKeys: String, CodingKey { case path, entries, truncated, gitDeferred = "git_deferred" }
}

package struct WorkspacePaths: Decodable, Sendable {
    package let files: [String]
    package let truncated: Bool
}

package struct RecordedChange: Decodable, Sendable {
    package struct Patch: Decodable, Sendable {
        package let more: Int
        package let hunks: [Hunk]
    }

    package struct Hunk: Decodable, Sendable {
        package let oldStart: Int
        package let newStart: Int
        package let oldLines: Int
        package let newLines: Int
        package let section: String?
        package let lines: [String]
        enum CodingKeys: String, CodingKey {
            case oldStart = "old_start", newStart = "new_start", oldLines = "old_lines", newLines = "new_lines"
            case section, lines
        }
    }

    package let path: String
    package let created: Bool
    package let added: Int?
    package let removed: Int?
    package let note: String?
    package let net: Patch?
}

package struct ChapterChanges: Decodable, Sendable {
    package let files: [RecordedChange]
    package let outside: Int?
}

/// Only the daemon knows which filesystem belongs to this chapter. Keep its
/// root spelling intact, including a possible alias for the project directory.
package struct WorkspaceFiles: Sendable {
    let daemon: Daemon
    package let key: WorkspaceKey

    package init(daemon: Daemon, key: WorkspaceKey) {
        self.daemon = daemon
        self.key = key
    }

    private func request(
        _ action: String, path: String? = nil, extra: [URLQueryItem] = [],
    ) async throws -> Data {
        try Task.checkCancellation()
        guard key.root.hasPrefix("/"), path.map({ $0.isEmpty || FileReference.valid($0) }) ?? true
        else { throw DaemonError.invalid("Choose a file in this workspace.") }
        let info = try await daemon.host()
        guard info.owner == key.target.domain else {
            throw DaemonError.invalid("The local server or account changed. Reconnect to the assistant.")
        }
        guard info.capabilities.contains("workspace-preview-v1") else {
            throw DaemonError.invalid("Update the ev server on this Mac to browse workspace files.")
        }
        var url = URLComponents()
        url.path = key.target.path + "/" + action
        var query = [
            URLQueryItem(name: "expected_root", value: key.root),
            URLQueryItem(name: "expected_incarnation", value: key.target.incarnation),
        ]
        if let path {
            query.append(.init(name: "path", value: path))
        }
        url.queryItems = query + extra
        // The server decodes form queries. A literal plus must survive that step.
        url.percentEncodedQuery = url.percentEncodedQuery?.replacingOccurrences(of: "+", with: "%2B")
        guard let route = url.string else { throw DaemonError.invalid("Invalid workspace path.") }
        try Task.checkCancellation()
        let result = try await daemon.http.request(route, method: "GET", body: Data(), consume: nil)
        try Task.checkCancellation()
        return result
    }

    @concurrent package func directory(_ path: String) async throws -> FolderContents {
        let bytes = try await request("files", path: path)
        let folder = try JSONDecoder().decode(FolderContents.self, from: bytes)
        guard folder.path.utf8.elementsEqual(path.utf8) else {
            throw DaemonError.invalid("The server returned a different folder.")
        }
        return folder
    }

    @concurrent package func status(_ path: String) async throws -> [String: String] {
        struct Status: Decodable {
            let path: String
            let entries: [String: String]
        }
        let bytes = try await request("files/status", path: path)
        let listing = try JSONDecoder().decode(Status.self, from: bytes)
        guard listing.path.utf8.elementsEqual(path.utf8) else {
            throw DaemonError.invalid("The server returned status for a different folder.")
        }
        return listing.entries
    }

    @concurrent package func paths() async throws -> WorkspacePaths {
        let bytes = try await request("files/all")
        return try JSONDecoder().decode(WorkspacePaths.self, from: bytes)
    }

    @concurrent package func source(_ path: String, known: String? = nil) async throws -> FileContent? {
        let extra = known.map { [URLQueryItem(name: "known_version", value: $0)] } ?? []
        let bytes = try await request("document/file", path: path, extra: extra)
        if let file = try JSONDecoder().decode(FileContent?.self, from: bytes),
           file.path.utf8.elementsEqual(path.utf8), !file.version.isEmpty
        {
            return file
        }
        if known != nil, bytes == Data("null".utf8) {
            return nil
        }
        throw DaemonError.invalid("The server did not return the requested file.")
    }

    @concurrent package func image(_ path: String) async throws -> CGImage {
        let bytes = try await request("document/image", path: path)
        guard bytes.count <= 8 << 20,
              let source = CGImageSourceCreateWithData(bytes as CFData, nil),
              let result = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: 3072,
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary) else { throw DaemonError.invalid("Could not preview this image.") }
        return result
    }

    @concurrent package func changes() async throws -> ChapterChanges {
        let bytes = try await request("changes", extra: [.init(name: "view", value: "summary")])
        return try JSONDecoder().decode(ChapterChanges.self, from: bytes)
    }

    @concurrent package func change(_ path: String) async throws -> RecordedChange {
        let bytes = try await request("changes/file", path: path)
        let result = try JSONDecoder().decode(ChapterChanges.self, from: bytes)
        guard result.files.count == 1, let file = result.files.first,
              FileReference.relative(file.path, root: key.root)?.utf8.elementsEqual(path.utf8) == true
        else { throw DaemonError.invalid("This change is no longer available in the chapter.") }
        return file
    }
}
