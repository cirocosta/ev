import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import SwiftUI
import Testing

private struct ListSnapshot {
    let size: CGSize
    let frames: [CGRect?]
    let pixels: Data
}

@MainActor private func itemFrames(in host: NSView) -> [CGRect?] {
    (0 ..< 80).map { i in
        selectableText(host, containing: "Item-\(i)-sentinel").map {
            $0.view.convert($0.view.bounds, to: host)
        }
    }
}

/// Compare the saved-list layout with the original streaming-list layout,
/// which still uses the native VStack/HStack composition.
@MainActor private func listSnapshot(
    block: MarkdownBlock, width: CGFloat, streaming: Bool, direction: LayoutDirection,
) throws -> ListSnapshot {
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

    let frames = itemFrames(in: host)
    let height = min(330, size.height)
    let rect = CGRect(x: 0, y: host.isFlipped ? 0 : size.height - height, width: width, height: height)
    let image = try #require(host.bitmapImageRepForCachingDisplay(in: rect))
    host.cacheDisplay(in: rect, to: image)
    let png = try #require(image.representation(using: .png, properties: [:]))
    return ListSnapshot(size: size, frames: frames, pixels: png)
}

@MainActor @Test(arguments: [180.0, 240.0, 510.0, 901.0], [LayoutDirection.leftToRight, .rightToLeft])
func `saved list matches native stack geometry and pixels at compressed widths`(
    width: CGFloat,
    direction: LayoutDirection,
) throws {
    let source = (0 ..< 80).map { i in
        "\(90_000_000 + i). Item-\(i)-sentinel **café** [notes](https://example.com) " +
            String(repeating: "words to wrap ", count: i % 3)
    }.joined(separator: "\n")
    let blocks = MarkdownBlock.parse(source)
    try #require(blocks.count == 1)
    guard case let .list(items) = blocks[0] else { Issue.record("Expected one list"); return }
    try #require(items.count == 80)
    let stock = try listSnapshot(block: blocks[0], width: width, streaming: true, direction: direction)
    let saved = try listSnapshot(block: blocks[0], width: width, streaming: false, direction: direction)
    #expect(saved.size == stock.size)
    #expect(saved.frames == stock.frames)
    #expect(saved.frames.contains { $0 != nil })
    #expect(saved.pixels == stock.pixels)
}

@MainActor @Test func `saved list selection survives compressed row resize`() throws {
    let reader = try Reader()
    let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 510, height: 330),
        styleMask: .borderless,
        backing: .buffered,
        defer: false,
    )
    window.isReleasedWhenClosed = false
    window.contentView = reader.scroll
    defer { window.contentView = nil; window.close() }
    let text = (0 ..< 80).map { i in
        "\(90_000_000 + i). Item-\(i)-sentinel with [notes](https://example.com)."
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

@MainActor @Test(arguments: [63, 64, 65])
func `saved list threshold preserves reference geometry`(count: Int) throws {
    let source = (0 ..< count).map { "- Item-\($0)-sentinel with plain text." }.joined(separator: "\n")
    let blocks = MarkdownBlock.parse(source)
    try #require(blocks.count == 1)
    let stock = try listSnapshot(block: blocks[0], width: 320, streaming: true, direction: .leftToRight)
    let saved = try listSnapshot(block: blocks[0], width: 320, streaming: false, direction: .leftToRight)
    #expect(saved.size == stock.size)
    #expect(saved.frames == stock.frames)
    #expect(saved.pixels == stock.pixels)
}

@MainActor @Test func `saved list updates cached placement when content changes at the same count`() throws {
    func block(_ long: Bool) throws -> MarkdownBlock {
        let source = (0 ..< 80).map {
            "- Item-\($0)-sentinel " + (long ? String(repeating: "wrapped text ", count: 12) : "short")
        }.joined(separator: "\n")
        let blocks = MarkdownBlock.parse(source)
        try #require(blocks.count == 1)
        return blocks[0]
    }
    func content(_ block: MarkdownBlock) -> some View {
        Prose(block: block).bubble(mine: false)
            .frame(maxWidth: 740).padding(.horizontal, 26).padding(.vertical, 5).frame(width: 320)
    }
    let initial = try block(false)
    let updated = try block(true)
    let host = NSHostingView(rootView: content(initial))
    host.sizingOptions = [.intrinsicContentSize]
    host.safeAreaRegions = []
    let initialSize = host.fittingSize
    let window = NSWindow(
        contentRect: CGRect(x: 0, y: 0, width: 320, height: 330),
        styleMask: .borderless,
        backing: .buffered,
        defer: false,
    )
    window.isReleasedWhenClosed = false
    window.contentView = host
    defer { window.contentView = nil; window.close() }
    host.frame = CGRect(origin: .zero, size: initialSize)
    host.layoutSubtreeIfNeeded()
    host.rootView = content(updated)
    let updatedSize = host.fittingSize
    host.frame = CGRect(origin: .zero, size: updatedSize)
    host.layoutSubtreeIfNeeded()
    let reference = try listSnapshot(block: updated, width: 320, streaming: true, direction: .leftToRight)
    #expect(updatedSize.height > initialSize.height)
    #expect(updatedSize == reference.size)
    let frames = itemFrames(in: host)
    #expect(frames == reference.frames)
}
