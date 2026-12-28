import AppKit
@testable import AssistantKit
@testable import EvAssistant
import SwiftUI
import Testing

@MainActor @Test func `a live block grows without replacing an earlier cell`() throws {
    let sample = SampleChapter()
    var journal = try sample.journal()
    let temp = TemporaryOutbox()
    let book = Notebook(daemon: Daemon(socket: temp.directory.appending(path: "ev.sock").path))
    let draft = Draft(target: journal.target, outbox: temp.store)
    let page = try Page(chapter: sample.chapter(), draft: draft)
    let scroll = MessageScroll(frame: NSRect(x: 0, y: 0, width: 540, height: 460))
    scroll.configure()
    let table = try #require(scroll.documentView as? NSTableView)
    func append(_ line: String) throws {
        let next = try #require(try journal.receive(lineage: sample.log, bytes: sample.line(line)))
        scroll.apply(Timeline(
            view: next,
            book: book,
            page: page,
            selection: .constant(nil),
            following: .constant(true),
        ))
        scroll.layoutSubtreeIfNeeded()
        table.layoutSubtreeIfNeeded()
    }

    func cell(_ row: Int, create: Bool = false) -> ObjectIdentifier? {
        table.view(atColumn: 0, row: row, makeIfNecessary: create).map(ObjectIdentifier.init)
    }

    let reply = #"{"seq":2,"type":"message","message":{"role":"assistant","text":"First."}}"#
    let turn = #"{"seq":3,"type":"turn.start","turn_start":{"id":"a"}}"#
    let text = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"Line 1"}}"#
    try append([sample.start, reply, turn, sample.live, text].joined(separator: "\n"))
    #expect(table.numberOfRows == 3)
    let first = try #require(cell(0, create: true))
    let spinner = try #require(cell(2, create: true))
    let before = table.rect(ofRow: 1)
    try append(#"{"type":"text","text":{"turn":"a","offset":6,"delta":"\nLine 2\nLine 3\nLine 4"}}"#)
    #expect(cell(0) == first)
    #expect(table.rect(ofRow: 1).height > before.height)
    #expect(cell(2) == spinner)

    try append(#"{"seq":4,"type":"message","message":{"role":"assistant","text":"Saved.\n\nDone."}}"#)
    #expect(table.numberOfRows == 4)
    #expect(cell(3) == spinner)
    #expect(cell(0) == first)
}
