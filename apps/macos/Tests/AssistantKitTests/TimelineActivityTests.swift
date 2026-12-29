import AppKit
@testable import AssistantKit
@testable import EvAssistant
import EvKit
import Testing

@MainActor struct TimelineActivityTests {
    private func group(_ seq: Int, count: Int = 3) -> String {
        let calls = (1 ... count).map { i in
            #"{"id":"\#(seq)-\#(i)","name":"read_file","arguments":{"path":"src/Test\#(i).swift"}}"#
        }.joined(separator: ",")
        let note = #""role":"assistant","text":"Check the files.","phase":"commentary""#
        return #"{"seq":\#(seq),"type":"message","message":{\#(note),"tool_calls":[\#(calls)]}}"#
    }

    private func key(_ seq: Int) -> ChatRow.Key {
        ChatRow.Key(message: "call-\(seq)-1", part: 0)
    }

    @Test func `opening at the end keeps the disclosure fixed and closing restores following`() throws {
        let reader = try Reader()
        let scroll = reader.scroll
        let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        defer { window.contentView = nil }
        window.contentView = scroll
        let rows = (2 ... 16).map { i in
            #"{"seq":\#(i),"type":"message","message":{"role":"assistant","text":"Line \#(i)."}}"#
        }
        try reader.append(([reader.sample.start] + rows + [group(17, count: 60), reader.sample.live])
            .joined(separator: "\n"))
        window.displayIfNeeded()
        let table = reader.table
        try #require(table.numberOfRows == 16)
        let header = try #require(reader.cell(15, create: true))
        let offset = table.rect(ofRow: 15).minY - scroll.contentView.bounds.minY
        scroll.toggle(key(17))
        window.displayIfNeeded()
        #expect(reader.cell(15) == header)
        #expect(table.numberOfRows == 77)
        #expect(abs(table.rect(ofRow: 15).minY - scroll.contentView.bounds.minY - offset) <= 0.5)
        #expect(!reader.following)
        scroll.toggle(key(17))
        window.displayIfNeeded()
        #expect(table.numberOfRows == 16)
        #expect(reader.following)
        #expect(abs(table.frame.height - scroll.contentView.bounds.maxY) <= 0.5)
    }

    @Test func `two independent runs map nested disclosures and captions through inserts and removals`() throws {
        let reader = try Reader()
        let scroll = reader.scroll
        scroll.setFrameSize(NSSize(width: 620, height: 940))
        let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        defer { window.contentView = nil }
        window.contentView = scroll
        let middle = #"{"seq":3,"type":"message","message":{"role":"assistant","text":"Keep this selection."}}"#
        let room = LiveRoom.Identity(room: "r", generation: 1)
        var caption = VoiceCaption(key: LiveRoom.LineKey(room: room, id: "u1"), text: "Yes.")
        let lines = [reader.sample.start, group(2), middle, group(4), reader.sample.live]
        try reader.append(lines.joined(separator: "\n"), captions: [caption])
        window.displayIfNeeded()
        let table = reader.table
        let selected = try #require(table.view(atColumn: 0, row: 1, makeIfNecessary: true))
        let text = try #require(selectableText(selected))
        let check = try text.select("this")
        let tail = try #require(reader.cell(3, create: true))
        scroll.toggle(key(4))
        scroll.toggle(key(2))
        window.displayIfNeeded()
        #expect(table.numberOfRows == 12)
        let inner = try #require(reader.cell(7, create: true))
        scroll.toggle(key(2), section: "msg-2")
        window.displayIfNeeded()
        #expect(table.numberOfRows == 9)
        #expect(reader.cell(2) == ObjectIdentifier(selected))
        #expect(reader.cell(4) == inner)
        #expect(reader.cell(8) == tail)
        try check()
        let height = table.rect(ofRow: 8).height
        caption = VoiceCaption(key: caption.key, text: String(repeating: "longer caption ", count: 14))
        try reader.speak(caption)
        window.displayIfNeeded()
        #expect(reader.cell(8) == tail)
        #expect(table.rect(ofRow: 8).height > height)
        scroll.toggle(key(4), section: "msg-4")
        scroll.toggle(key(2), section: "msg-2")
        window.displayIfNeeded()
        #expect(table.numberOfRows == 9)
        #expect(reader.cell(7) == inner)
        #expect(reader.cell(8) == tail)
        try check()
    }

    @Test func `a late result and another call keep open cells and the following paragraph`() throws {
        let reader = try Reader()
        let scroll = reader.scroll
        scroll.setFrameSize(NSSize(width: 530, height: 660))
        let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        defer { window.contentView = nil }
        window.contentView = scroll
        let turn = #"{"seq":2,"type":"turn.start","turn_start":{"id":"t"}}"#
        try reader.append([reader.sample.start, turn, group(3), reader.sample.live].joined(separator: "\n"))
        scroll.toggle(key(3))
        window.displayIfNeeded()
        let table = reader.table
        try #require(table.numberOfRows == 6)
        let hosts = try (0 ... 4).map { i in
            try #require(table.view(atColumn: 0, row: i, makeIfNecessary: true))
        }
        try reader.append(group(4, count: 1))
        window.displayIfNeeded()
        try #require(table.numberOfRows == 8)
        for (i, host) in hosts.enumerated() {
            #expect(reader.cell(i) == ObjectIdentifier(host))
        }
        let reply = #"{"seq":5,"type":"message","message":{"role":"assistant","text":"Keep this sentence."}}"#
        try reader.append(reply)
        window.displayIfNeeded()
        let saved = try #require(table.view(atColumn: 0, row: 7, makeIfNecessary: true))
        let text = try #require(selectableText(saved))
        let check = try text.select("this")
        let result = #""role":"tool","tool_call_id":"3-2","text":"failed","failed":true"#
        try reader.append(#"{"seq":6,"type":"message","message":{\#(result)}}"#)
        window.displayIfNeeded()
        for (i, host) in hosts.enumerated() {
            #expect(reader.cell(i) == ObjectIdentifier(host))
            #expect(table.rect(ofRow: i).height == ceil(host.fittingSize.height))
        }
        #expect(reader.cell(7) == ObjectIdentifier(saved))
        try check()
    }
}
