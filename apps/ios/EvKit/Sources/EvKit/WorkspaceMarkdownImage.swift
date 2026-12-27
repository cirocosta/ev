import Foundation

public enum WorkspaceMarkdownImage {
    public static func path(for url: URL, root: String) -> String? {
        guard root.hasPrefix("/"), url.baseURL == nil, url.scheme == nil, url.host == nil,
              !url.absoluteString.hasPrefix("//"), url.query == nil, url.fragment == nil else { return nil }
        var path = url.path(percentEncoded: false)
        if path.hasPrefix("/") {
            let prefix = root.hasSuffix("/") ? root : root + "/"
            guard path.utf8.starts(with: prefix.utf8),
                  let relative = String(bytes: path.utf8.dropFirst(prefix.utf8.count), encoding: .utf8)
            else { return nil }
            path = relative
        }
        guard path.lowercased().hasSuffix(".png"), !path.contains("\\"), !path.contains("\0"),
              path.split(separator: "/", omittingEmptySubsequences: false).allSatisfy({
                  !$0.isEmpty && $0 != "." && $0 != ".." && $0.lowercased() != ".git"
              }) else { return nil }
        return path
    }
}

public extension EvClient {
    func workspacePNG(session id: String, root: String, destination: URL) async throws -> PreviewPNG {
        guard let path = WorkspaceMarkdownImage.path(for: destination, root: root), !id.isEmpty,
              id != ".", id != "..",
              id.utf8
                  .allSatisfy({
                      (48 ... 57).contains($0) || (65 ... 90).contains($0) || (97 ... 122)
                          .contains($0) || $0 == 45 || $0 == 95
                  }) else { throw URLError(.badURL) }
        var r = request(
            "/v1/sessions/\(id)/document/image",
            query: [.init(name: "path", value: path), .init(name: "expected_root", value: root)]
        )
        r.cachePolicy = .reloadIgnoringLocalCacheData
        let (data, response) = try await session.data(for: r)
        try Self.check(response, data)
        return try PreviewPNG(data, mime: response.mimeType, maxSide: 8192, maxBytes: 8 << 20)
    }
}
