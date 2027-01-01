import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

/// The size and the pixels of a whole code block in a reply.
@MainActor private func render(
    _ code: String, streaming: Bool, direction: LayoutDirection,
) throws -> (size: CGSize, pixels: Data) {
    let content = Prose(block: .code(language: "swift", text: code), streaming: streaming)
        .bubble(mine: false)
        .frame(width: 510)
        .environment(\.layoutDirection, direction)
    let host = NSHostingView(rootView: content)
    host.safeAreaRegions = []
    let size = host.fittingSize
    let window = NSWindow(
        contentRect: CGRect(origin: .zero, size: size), styleMask: .borderless, backing: .buffered, defer: false,
    )
    window.isReleasedWhenClosed = false
    window.contentView = host
    defer { window.contentView = nil; window.close() }
    host.layoutSubtreeIfNeeded()
    let image = try #require(host.bitmapImageRepForCachingDisplay(in: host.bounds))
    host.cacheDisplay(in: host.bounds, to: image)
    return try (size, #require(image.representation(using: .png, properties: [:])))
}

private let samples: [String: @Sendable (Int) -> String] = [
    "ascii": { "let value\($0) = compute(\($0))" },
    "blank lines": { $0 % 7 == 0 || (48 ... 53).contains($0) ? "" : "let value\($0) = \($0)" },
    "spaces": { $0 % 5 == 0 ? "    " : "    value\($0)" },
    "tabs": { "\tcase\t\($0):\treturn" },
    "scripts": { ["東京 \($0)", "שלום \($0)", "مرحبا \($0)", "🧪 e\u{301} \($0)", "plain \($0)"][$0 % 5] },
]

@MainActor @Test(
    arguments: ["ascii", "blank lines", "spaces", "tabs", "scripts"], [LayoutDirection.leftToRight, .rightToLeft],
)
func `a growing code block looks like the saved one`(sample: String, direction: LayoutDirection) throws {
    let line = try #require(samples[sample])
    // Right to left, the system itself shifts a text that ends in two
    // empty lines, so there is no steady layout to compare with.
    for ending in direction == .leftToRight ? ["", "\n", "\n\n"] : ["", "\n"] {
        let code = (1 ... 120).map(line).joined(separator: "\n") + ending
        try #require(CodeText.parts(of: code).count > 1)
        let growing = try render(code, streaming: true, direction: direction)
        let saved = try render(code, streaming: false, direction: direction)
        #expect(growing.size == saved.size, "ending \(ending.debugDescription)")
        #expect(growing.pixels == saved.pixels, "ending \(ending.debugDescription)")
    }
}

@MainActor @Test func `a code block's finished parts stay the same as it grows`() {
    let code = (1 ... 400).map { $0 % 3 == 0 ? "" : "line \($0)" }.joined(separator: "\n")
    var previous: [Substring] = []
    for end in code.indices {
        let parts = CodeText.parts(of: String(code[..<end]))
        #expect(parts.joined(separator: "\n") == code[..<end])
        #expect(parts.starts(with: previous.dropLast()))
        previous = parts
    }
    #expect(previous.count == 8)
}

@MainActor @Test func `selected code stays selected while the block grows`() throws {
    let reader = try Reader()
    let window = NSWindow(
        contentRect: reader.scroll.frame, styleMask: .borderless, backing: .buffered, defer: false,
    )
    window.isReleasedWhenClosed = false
    window.contentView = reader.scroll
    defer { window.contentView = nil; window.close() }
    let code = "```swift\\n" + (1 ... 60).map { "let value\($0) = 1\\n" }.joined()
    let turn = #"{"seq":2,"type":"turn.start","turn_start":{"id":"a"}}"#
    let delta = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"\#(code)"}}"#
    try reader.append([reader.sample.start, turn, reader.sample.live, delta].joined(separator: "\n"))
    window.displayIfNeeded()
    let cell = try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    let check = try #require(selectableText(cell, containing: "value3 ")).select("value3")
    let offset = code.replacing("\\n", with: "\n").utf8.count
    try reader.append(#"{"type":"text","text":{"turn":"a","offset":\#(offset),"delta":"let last"}}"#)
    window.displayIfNeeded()
    try #require(selectableText(cell, containing: "let last") != nil)
    try check()
}
