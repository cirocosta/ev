import Foundation

/// A chapter-relative path and one-based lines. Keep request paths separate
/// from the display label, including when a name itself contains a colon.
package struct FileReference: Hashable, Codable, Sendable {
    package let path: String
    package let lines: ClosedRange<Int>?

    package init(_ path: String, lines: ClosedRange<Int>? = nil) {
        self.path = path
        self.lines = lines
    }

    package var location: String {
        guard let lines else { return path }
        return path + ":" + Self.label(lines)
    }

    package static func label(_ range: ClosedRange<Int>) -> String {
        range.lowerBound == range.upperBound ? "\(range.lowerBound)" : "\(range.lowerBound)-\(range.upperBound)"
    }

    package static func valid(_ path: String) -> Bool {
        guard !path.isEmpty, !path.contains("\\"),
              !path.unicodeScalars.contains(where: { scalar in
                  switch scalar.properties.generalCategory {
                  case .control, .lineSeparator, .paragraphSeparator: true
                  default: scalar.properties.isBidiControl
                  }
              })
        else { return false }
        return path.split(separator: "/", omittingEmptySubsequences: false).allSatisfy {
            !$0.isEmpty && $0 != "." && $0 != ".." && $0.lowercased() != ".git"
        }
    }

    package static func relative(_ path: String, root: String) -> String? {
        let prefix = root.hasSuffix("/") ? root : root + "/"
        let relative: String
        if path.hasPrefix("/") {
            guard root.hasPrefix("/"), path.utf8.starts(with: prefix.utf8), let suffix = String(
                bytes: path.utf8.dropFirst(prefix.utf8.count),
                encoding: .utf8,
            ) else { return nil }
            relative = suffix
        } else {
            relative = path.hasPrefix("./") ? String(path.dropFirst(2)) : path
        }
        return valid(relative) ? relative : nil
    }

    /// Accept the spellings used by terminal tools and source links.
    package static func parse(_ raw: String, root: String) -> Self? {
        var value = raw
        var lines: ClosedRange<Int>?
        // Most inline code never names a line. Skip the regex on that path.
        if value.last?.isNumber == true, value.contains(":") || value.contains("#"),
           let match = value.firstMatch(of: /(?::|#L)([0-9]+)(?:[-–]L?([0-9]+)|:[0-9]+)?$/)
        {
            guard let start = Int(match.1), start > 0,
                  let end = Int(match.2 ?? match.1), end >= start else { return nil }
            lines = start ... end
            value.removeSubrange(match.range)
        }
        guard let path = relative(value, root: root) else { return nil }
        return Self(path, lines: lines)
    }

    package static func link(_ url: URL, root: String) -> Self? {
        let raw: String
        switch url.scheme?.lowercased() {
        case "file":
            guard url.host().map({ $0.isEmpty || $0 == "localhost" }) ?? true,
                  url.query() == nil else { return nil }
            raw = url.path(percentEncoded: false) + (url.fragment().map { "#" + $0 } ?? "")
        case "ev-source":
            guard let value = URLComponents(url: url, resolvingAgainstBaseURL: false)?
                .queryItems?.first(where: { $0.name == "location" })?.value else { return nil }
            raw = value
        case nil:
            guard url.host() == nil, url.query() == nil,
                  let value = url.relativeString.removingPercentEncoding else { return nil }
            raw = value
        default:
            // A Markdown destination such as File.swift:23 looks like a URL scheme.
            guard url.scheme?.contains(".") == true, url.host() == nil,
                  let value = url.absoluteString.removingPercentEncoding,
                  value.firstMatch(of: /:[0-9]+(?:[-–:][0-9]+)?$/) != nil else { return nil }
            raw = value
        }
        return parse(raw, root: root)
    }

    package static func url(_ location: String) -> URL? {
        var parts = URLComponents()
        parts.scheme = "ev-source"
        parts.queryItems = [URLQueryItem(name: "location", value: location)]
        return parts.url
    }
}
