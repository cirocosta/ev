import AssistantKit
import Foundation

/// Resolve path-shaped text alongside Markdown, once per measured block.
/// Do not inspect the filesystem here. The receiving chapter checks the
/// root only when someone follows the link.
enum SourceLinks {
    /// A fixed left boundary keeps matches out of URLs, including their
    /// fragments. Ignore prose times, host:port numbers and ordinary names.
    private static let citation = try? NSRegularExpression(
        pattern: #"(?<![^\s(\[<"'“])[\p{L}\p{N}_.+/@~-]*[./][\p{L}\p{N}_+@-]+"#
            + #"(?::\d+(?:[-–:]\d+)?|#L\d+(?:-L?\d+)?)(?![\p{L}\p{N}/:_-])"#,
    )

    static func adding(to input: AttributedString) -> AttributedString {
        var result = input
        var remaining = 64
        for run in input.runs {
            if remaining == 0 {
                break
            }
            guard run.link == nil else { continue }
            let piece = input[run.range]
            let code = run.inlinePresentationIntent?.contains(.code) == true
            guard code || piece.characters.contains(":") || piece.characters.contains("#") else { continue }
            let value = String(piece.characters)
            if code, path(value) {
                result[run.range].link = FileReference.url(value)
                remaining -= 1
                continue
            }
            let range = NSRange(value.startIndex..., in: value)
            citation?.enumerateMatches(in: value, range: range) { match, _, stop in
                guard let found = match?.range, let text = Range(found, in: value),
                      let indices = Range(found, in: piece) else { return }
                let location = String(value[text])
                guard path(location) else { return }
                result[indices].link = FileReference.url(location)
                remaining -= 1
                if remaining == 0 {
                    stop.pointee = true
                }
            }
        }
        return result
    }

    private static func path(_ value: String) -> Bool {
        guard !value.isEmpty, value.utf8.count <= 4096,
              !value.contains("://"), !value.contains("\n"),
              let file = FileReference.parse(value, root: "/") else { return false }
        let name = file.path as NSString
        if file.path.contains("/"), !name.pathExtension.isEmpty || file.lines != nil {
            return true
        }
        switch name.pathExtension.lowercased() {
        case "swift", "rs", "toml", "md", "json", "yaml", "yml", "plist", "py", "js", "ts", "c", "h", "cpp",
             "go", "kt", "java", "sh", "txt", "rb", "html", "css", "png", "jpg", "jpeg", "webp", "gif": return true
        default: return ["Makefile", "Dockerfile", "README", "LICENSE"].contains(name.lastPathComponent)
        }
    }
}
