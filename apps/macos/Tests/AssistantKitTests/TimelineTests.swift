import AppKit
@testable import AssistantKit
@testable import EvAssistant
import SwiftUI
import Testing

@MainActor private final class Reader {
    let sample = SampleChapter()
    let scroll = MessageScroll(frame: NSRect(x: 0, y: 0, width: 510, height: 330))
    let table: NSTableView
    var following = true
    private let temp = TemporaryOutbox()
    private let book: Notebook
    private let page: Page
    private var journal: Journal

    init() throws {
        journal = try sample.journal()
        book = Notebook(daemon: Daemon(socket: temp.directory.appending(path: "ev.sock").path))
        let draft = Draft(target: journal.target, outbox: temp.store)
        page = try Page(chapter: sample.chapter(), draft: draft)
        scroll.configure()
        table = try #require(scroll.documentView as? NSTableView)
    }

    func append(_ line: String) throws {
        let view = try #require(try journal.receive(lineage: sample.log, bytes: sample.line(line)))
        let binding = Binding(
            get: { [weak self] in self?.following ?? true },
            set: { [weak self] in self?.following = $0 },
        )
        scroll.apply(Timeline(view: view, book: book, page: page, selection: .constant(nil), following: binding))
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
    }

    func cell(_ row: Int, create: Bool = false) -> ObjectIdentifier? {
        table.view(atColumn: 0, row: row, makeIfNecessary: create).map(ObjectIdentifier.init)
    }
}

@MainActor @Test func `a live block grows without replacing an earlier cell`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let table = reader.table
    let reply = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"First."}}"#
    let turn = #"{"seq":3,"type":"turn.start","turn_start":{"id":"a"}}"#
    let text = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"Line 1"}}"#
    try reader.append([sample.start, reply, turn, sample.live, text].joined(separator: "\n"))
    #expect(table.numberOfRows == 3)
    let first = try #require(reader.cell(0, create: true))
    let spinner = try #require(reader.cell(2, create: true))
    let before = table.rect(ofRow: 1)
    try reader.append(#"{"type":"text","text":{"turn":"a","offset":6,"delta":"\nLine 2\nLine 3\nLine 4"}}"#)
    #expect(reader.cell(0) == first)
    #expect(table.rect(ofRow: 1).height > before.height)
    #expect(reader.cell(2) == spinner)

    try reader.append(#"{"seq":4,"type":"message","message":{"role":"assistant","text":"Saved.\n\nDone."}}"#)
    #expect(table.numberOfRows == 4)
    #expect(reader.cell(3) == spinner)
    #expect(reader.cell(0) == first)
}

@MainActor @Test func `a gentle scroll stops following the next message`() throws {
    let reader = try Reader()
    let sample = reader.sample
    let scroll = reader.scroll
    let table = reader.table
    let lines = (1 ... 18).map { "Line \($0)" }.joined(separator: #"\n\n"#)
    let message = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"\#(lines)"}}"#
    try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
    for row in 0 ..< table.numberOfRows {
        _ = table.view(atColumn: 0, row: row, makeIfNecessary: true)
    }
    table.layoutSubtreeIfNeeded()
    let clip = scroll.contentView
    let y = table.frame.height - clip.bounds.height - 2
    try #require(y > 0)
    clip.scroll(to: CGPoint(x: 0, y: y))
    scroll.reflectScrolledClipView(clip)
    NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
    #expect(!reader.following)
    let row = table.row(at: CGPoint(x: clip.bounds.midX, y: clip.bounds.midY))
    try #require(row >= 0)
    let position = clip.bounds.minY - table.rect(ofRow: row).minY
    try reader.append(#"{"seq":3,"type":"message","message":{"role":"assistant","text":"New answer."}}"#)
    #expect(clip.bounds.minY - table.rect(ofRow: row).minY == position)
}

@MainActor @Test func `pictures reserve space before the download finishes`() throws {
    func height(_ pixels: Int) throws -> CGFloat {
        let reader = try Reader()
        let sample = reader.sample
        let photo = #"{"ref":"a","width":1200,"height":\#(pixels),"name":"Screenshot 1.png"}"#
        let strip = #"{"ref":"b","width":1200,"height":200,"name":"Screenshot 2.png"}"#
        let message = """
        {"seq":2,"type":"input","input":{"id":"i","mode":"queue","text":"Compare.","attachments":[\(photo),\(strip)]}}
        {"seq":3,"type":"message","message":{"role":"user","input":"i","text":"Compare."}}
        """
        try reader.append([sample.start, message, sample.live].joined(separator: "\n"))
        try #require(reader.table.numberOfRows == 1)
        _ = try #require(reader.cell(0, create: true))
        reader.table.layoutSubtreeIfNeeded()
        return reader.table.rect(ofRow: 0).height
    }

    // The table measures once, before either preview can arrive.
    let wide = try height(200)
    let tall = try height(800)
    #expect(tall > wide + 100)
}
