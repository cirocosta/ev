import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

/// Compare the saved-list layout with the original streaming-list layout,
/// which still uses the native VStack/HStack composition.
@MainActor private func listSnapshot(
    block: MarkdownBlock, width: CGFloat, streaming: Bool, direction: LayoutDirection,
) throws -> (CGSize, [CGRect?], Data) {
    let content = Prose(block: block, streaming: streaming)
        .bubble(mine: false)
        .frame(maxWidth: 740)
        .padding(.horizontal, 26)
        .padding(.vertical, 5)
        .frame(width: width)
        .environment(\.layoutDirection, direction)
    let host = NSHostingView(rootView: content)
    host.sizingOptions = [.intrinsicContentSize]
    host.safeAreaRegions = []
    let size = host.fittingSize
    let window = NSWindow(
        contentRect: CGRect(x: 0, y: 0, width: width, height: 330),
        styleMask: .borderless, backing: .buffered, defer: false,
    )
    window.isReleasedWhenClosed = false
    window.contentView = host
    defer { window.contentView = nil; window.close() }
    host.frame = CGRect(origin: .zero, size: size)
    host.layoutSubtreeIfNeeded()

    let frames = (0 ..< 80).map { i in
        selectableText(host, containing: "Item-\(i)-sentinel").map {
            $0.view.convert($0.view.bounds, to: host)
        }
    }
    let height = min(330, size.height)
    let rect = CGRect(x: 0, y: host.isFlipped ? 0 : size.height - height, width: width, height: height)
    let image = try #require(host.bitmapImageRepForCachingDisplay(in: rect))
    host.cacheDisplay(in: rect, to: image)
    let png = try #require(image.representation(using: .png, properties: [:]))
    return (size, frames, png)
}

@MainActor @Test(arguments: [180.0, 240.0, 510.0, 901.0], [LayoutDirection.leftToRight, .rightToLeft])
func `saved list matches native stack geometry and pixels at compressed widths`(width: CGFloat, direction: LayoutDirection) throws {
    let source = (0 ..< 80).map { i in
        "\(90000000 + i). Item-\(i)-sentinel **café** [notes](https://example.com) " +
            String(repeating: "words to wrap ", count: i % 3)
    }.joined(separator: "\n")
    let blocks = MarkdownBlock.parse(source)
    try #require(blocks.count == 1)
    guard case let .list(items) = blocks[0] else { Issue.record("Expected one list"); return }
    try #require(items.count == 80)
    let stock = try listSnapshot(block: blocks[0], width: width, streaming: true, direction: direction)
    let saved = try listSnapshot(block: blocks[0], width: width, streaming: false, direction: direction)
    #expect(saved.0 == stock.0)
    #expect(saved.1 == stock.1)
    #expect(saved.1.contains { $0 != nil })
    #expect(saved.2 == stock.2)
}

@MainActor @Test func `saved list selection survives compressed row resize`() throws {
    let reader = try Reader()
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 510, height: 330),
                          styleMask: .borderless, backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    window.contentView = reader.scroll
    defer { window.contentView = nil; window.close() }
    let text = (0 ..< 80).map { i in
        "\(90000000 + i). Item-\(i)-sentinel with [notes](https://example.com)."
    }.joined(separator: #"\n"#)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(text)"}}"#
    try reader.append([reader.sample.start, message, reader.sample.live].joined(separator: "\n"))
    let clip = reader.scroll.contentView
    clip.scroll(to: .zero)
    reader.scroll.reflectScrolledClipView(clip)
    reader.scroll.layoutSubtreeIfNeeded()
    reader.table.layoutSubtreeIfNeeded()
    window.displayIfNeeded()
    let cell = try #require(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true))
    let field = try #require(selectableText(cell, containing: "Item-0-sentinel"))
    let check = try field.select("Item-0-sentinel")
    for width: CGFloat in [240, 901, 180, 510] {
        window.setContentSize(NSSize(width: width, height: 330))
        reader.scroll.layoutSubtreeIfNeeded()
        reader.table.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        #expect(reader.table.view(atColumn: 0, row: 0, makeIfNecessary: true) === cell)
        try check()
    }
}
