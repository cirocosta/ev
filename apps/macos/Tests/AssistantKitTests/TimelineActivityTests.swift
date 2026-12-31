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

    @Test func `outline positions match a flat table after mixed disclosures and replay`() throws {
        let sample = SampleChapter()
        var journal = try sample.journal()
        var events = [sample.start]
        for i in 1 ... 64 {
            events.append(group(2 * i, count: 1 + i % 4))
            events.append(#"{"seq":\#(2 * i + 1),"type":"message","message":{"role":"assistant","text":"Next."}}"#)
        }
        events.append(sample.live)
        let bytes = sample.line(events.joined(separator: "\n"))
        let view = try #require(try journal.receive(lineage: sample.log, bytes: bytes))
        var outline = ActivityOutline()
        var open = Set<Int>()
        var folded = Set<String>()
        let runs = view.rows.indices.filter { view.rows[$0].run != nil }
        try #require(runs.count == 64)
        for i in runs.indices {
            let index = runs[i * 37 % runs.count]
            let row = view.rows[index]
            try #require(outline.toggle(row.id, section: nil, rows: view.rows) != nil)
            open.insert(index)
            if i.isMultiple(of: 3) {
                let section = try #require(row.run?.lines.first?.id)
                try #require(outline.toggle(row.id, section: section, rows: view.rows) != nil)
                folded.insert(section)
            }
        }
        checkPositions(outline, rows: view.rows, open: open, folded: folded)
        for index in runs.dropFirst().dropLast() where index.isMultiple(of: 4) {
            try #require(outline.toggle(view.rows[index].id, section: nil, rows: view.rows) != nil)
            open.remove(index)
        }
        outline.update(view.rows, from: runs[31])
        checkPositions(outline, rows: view.rows, open: open, folded: folded)
        var restored = ActivityOutline()
        restored.restore(outline.disclosure, rows: view.rows)
        checkPositions(restored, rows: view.rows, open: open, folded: folded)
    }

    private func checkPositions(_ outline: ActivityOutline, rows: [ChatRow], open: Set<Int>, folded: Set<String>) {
        var position = 0
        #expect(outline.locate(-1).index == -1)
        for (index, row) in rows.enumerated() {
            let header = position
            let start = outline.locate(header)
            #expect(start.index == index && start.line == nil)
            #expect(start.expanded == open.contains(index))
            #expect(outline.position(index) == header)
            #expect(outline.position(index, line: "absent") == header)
            position += 1
            for line in row.run?.lines ?? [] {
                if !open.contains(index) || line.parent.map(folded.contains) == true {
                    #expect(outline.position(index, line: line.id) == header)
                    continue
                }
                let location = outline.locate(position)
                #expect(location.index == index && location.line?.id == line.id)
                #expect(location.expanded == (line.calls > 0 && !folded.contains(line.id)))
                #expect(outline.position(index, line: line.id) == position)
                position += 1
            }
        }
        #expect(outline.position(rows.count) == position)
        #expect(outline.locate(position + 2).index == rows.count + 2)
    }

    @Test func `reopening a chat restores the same line inside a disclosure before the first real layout`() throws {
        let sample = SampleChapter()
        let data = sample.line([sample.start, group(2, count: 80), sample.live].joined(separator: "\n"))
        var first = try sample.journal()
        let view = try #require(try first.receive(lineage: sample.log, bytes: data))
        let temp = TemporaryOutbox()
        let book = Notebook(daemon: Daemon(socket: temp.directory.appending(path: "ev.sock").path))
        let page = try Page(chapter: sample.chapter(), draft: Draft(target: view.target, outbox: temp.store))
        let places = ReadingPositions()
        let rect = NSRect(x: 0, y: 0, width: 520, height: 400)
        let window = NSWindow(contentRect: rect, styleMask: .borderless, backing: .buffered, defer: false)
        defer { window.contentView = nil }
        func reopen() throws -> (MessageScroll, NSTableView) {
            let scroll = MessageScroll(frame: .zero)
            scroll.configure()
            scroll.apply(Timeline(
                view: view,
                book: book,
                page: page,
                selection: .constant(nil),
                following: .constant(places[view]?.anchor == nil),
                readings: places,
            ))
            window.contentView = scroll
            scroll.layoutSubtreeIfNeeded()
            window.displayIfNeeded()
            return try (scroll, #require(scroll.documentView as? NSTableView))
        }
        let (before, table) = try reopen()
        before.toggle(key(2))
        table.scrollRowToVisible(45)
        before.contentView.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: 40).minY + 6))
        window.displayIfNeeded()
        NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: before)
        let delta = before.contentView.bounds.minY - table.rect(ofRow: 40).minY
        window.contentView = nil
        try #require(places[view]?.anchor?.line != nil)
        let (after, restored) = try reopen()
        #expect(restored.numberOfRows == table.numberOfRows)
        #expect(abs(after.contentView.bounds.minY - restored.rect(ofRow: 40).minY - delta) <= 0.5)
        var replaced = try sample.journal()
        let log = newID()
        let text = try #require(String(data: data, encoding: .utf8))
        let replay = Data(text.replacingOccurrences(of: sample.log, with: log).utf8)
        let other = try #require(try replaced.receive(lineage: log, bytes: replay))
        #expect(places[other] == nil)
    }
}

extension TimelineActivityTests {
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

    @Test func `status changes keep the row when the text wraps or moves`() throws {
        let reader = try Reader()
        let scroll = reader.scroll
        let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        defer { window.contentView = nil }
        window.contentView = scroll
        let turn = #"{"seq":2,"type":"turn.start","turn_start":{"id":"a"}}"#
        let lines = String(repeating: #"One short paragraph.\n\n"#, count: 30)
        let text = #"{"type":"text","text":{"turn":"a","offset":0,"delta":"\#(lines)"}}"#
        let status = #"{"type":"status","status":{"activity":"Waiting"}}"#
        try reader.append([reader.sample.start, turn, reader.sample.live, text, status].joined(separator: "\n"))
        window.displayIfNeeded()
        let table = reader.table
        let row = table.numberOfRows - 1
        let first = try #require(table.view(atColumn: 0, row: row, makeIfNecessary: false))
        let height = table.rect(ofRow: row).height
        let long = String(repeating: "Reading the latest updates. ", count: 6)
        try reader.append(#"{"type":"status","status":{"activity":"\#(long)"}}"#)
        window.displayIfNeeded()
        #expect(table.rect(ofRow: row).height > height)
        #expect(reader.cell(row) == ObjectIdentifier(first))
        #expect(abs(table.frame.height - scroll.contentView.bounds.maxY) <= 0.5)

        let offset = "One short paragraph.\n\n".utf8.count * 30
        let more = #"{"type":"text","text":{"turn":"a","offset":\#(offset),"delta":"Next."}}"#
        try reader.append([more, status].joined(separator: "\n"))
        window.displayIfNeeded()
        try #require(table.numberOfRows == row + 2)
        #expect(reader.cell(row + 1) == ObjectIdentifier(first))
        #expect(table.rect(ofRow: row + 1).height == height)
        #expect(abs(table.frame.height - scroll.contentView.bounds.maxY) <= 0.5)
        #expect(reader.following)
    }

    @Test func `streaming below open calls keeps the reader on the same line`() throws {
        let reader = try Reader()
        let scroll = reader.scroll
        scroll.setFrameSize(NSSize(width: 510, height: 225))
        let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        defer { window.contentView = nil }
        window.contentView = scroll
        let turn = #"{"seq":2,"type":"turn.start","turn_start":{"id":"a"}}"#
        let text = ###"{"type":"text","text":{"turn":"a","offset":0,"delta":"## Title\nFirst"}}"###
        try reader.append([reader.sample.start, turn, group(3), reader.sample.live, text].joined(separator: "\n"))
        scroll.toggle(key(3))
        window.displayIfNeeded()
        let table = reader.table
        try #require(table.numberOfRows == 8)
        try #require(!reader.following)
        let offset = table.rect(ofRow: 5).minY - scroll.contentView.bounds.minY
        let title = try #require(table.view(atColumn: 0, row: 5, makeIfNecessary: true))
        let field = try #require(selectableText(title))
        let selected = try field.select("Title")
        let body = try #require(table.view(atColumn: 0, row: 6, makeIfNecessary: true))
        let words = String(repeating: " second", count: 80)
        try reader.append(#"{"type":"text","text":{"turn":"a","offset":14,"delta":"\#(words)"}}"#)
        window.displayIfNeeded()
        #expect(reader.cell(5) == ObjectIdentifier(title))
        #expect(reader.cell(6) == ObjectIdentifier(body))
        #expect(selectableText(body)?.stringValue == "First" + words)
        #expect(table.rect(ofRow: 6).height == ceil(body.fittingSize.height))
        #expect(abs(table.rect(ofRow: 5).minY - scroll.contentView.bounds.minY - offset) <= 0.5)
        #expect(!reader.following)
        try selected()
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

    @Test(arguments: [false, true])
    func `changing the target or lineage drops open groups and selections with matching IDs`(
        changeTarget: Bool,
    ) throws {
        let reader = try Reader()
        let window = NSWindow(
            contentRect: reader.scroll.frame,
            styleMask: .borderless,
            backing: .buffered,
            defer: false,
        )
        defer { window.contentView = nil }
        window.contentView = reader.scroll
        let first = reader.sample
        let message = #"{"seq":3,"type":"message","message":{"role":"assistant","text":"Select this word."}}"#
        let body = [group(2, count: 1), message]
        try reader.append(([first.start] + body + [first.live]).joined(separator: "\n"))
        reader.scroll.toggle(key(2))
        window.displayIfNeeded()
        let table = reader.table
        try #require(table.numberOfRows == 4)
        let old = try (0 ..< 4).map { i in try #require(table.view(atColumn: 0, row: i, makeIfNecessary: true)) }
        let selected = try #require(selectableText(old[3]))
        let check = try selected.select("this")
        try check()

        let next = changeTarget ? SampleChapter() : first
        let log = changeTarget ? first.log : newID()
        var journal = try next.journal()
        let live = next.live.replacingOccurrences(of: next.log, with: log)
        let data = next.line(([next.start] + body + [live]).joined(separator: "\n"))
        let view = try #require(try journal.receive(lineage: log, bytes: data))
        reader.show(view, [])
        window.displayIfNeeded()
        try #require(table.numberOfRows == 2)
        for i in 0 ..< 2 {
            let cell = try #require(table.view(atColumn: 0, row: i, makeIfNecessary: true))
            #expect(!old.contains { $0 === cell })
        }
        let new = try #require(table.view(atColumn: 0, row: 1, makeIfNecessary: true))
        let text = try #require(selectableText(new))
        #expect((text.view as? NSTextField)?.currentEditor() == nil)
        #expect(text.view.accessibilitySelectedText()?.isEmpty ?? true)
        #expect(selected.view.window == nil)
    }

    @Test func `an open summary survives a preamble merging it into an earlier run`() throws {
        let reader = try Reader()
        let note = #"{"seq":3,"type":"message","message":{"role":"assistant","phase":"commentary","text":"Next"}}"#
        let thought = #"{"seq":4,"type":"reasoning","reasoning":{"text":"Public summary"}}"#
        let lines = [reader.sample.start, group(2, count: 1), note, thought, reader.sample.live]
        try reader.append(lines.joined(separator: "\n"))
        reader.scroll.toggle(ChatRow.Key(message: "reasoning-4", part: 0))
        #expect(reader.table.numberOfRows == 4)
        let tool = #""role":"assistant","tool_calls":[{"id":"last","name":"read_file"}]"#
        try reader.append(#"{"seq":5,"type":"message","message":{\#(tool)}}"#)
        #expect(reader.table.numberOfRows == 6)
    }

    @Test func `a disclosure above offscreen text keeps the right paragraph on return`() async throws {
        let reader = try Reader()
        let scroll = reader.scroll
        let window = NSWindow(contentRect: scroll.frame, styleMask: .borderless, backing: .buffered, defer: false)
        defer { window.contentView = nil }
        window.contentView = scroll
        let rows = (3 ... 40).map { n in
            #"{"seq":\#(n),"type":"message","message":{"role":"assistant","text":"Line \#(n)."}}"#
        }
        try reader.append(([reader.sample.start, group(2)] + rows + [reader.sample.live]).joined(separator: "\n"))
        let table = reader.table
        let clip = scroll.contentView
        func show(_ row: Int) {
            clip.scroll(to: CGPoint(x: 0, y: table.rect(ofRow: row).minY))
            scroll.reflectScrolledClipView(clip)
            NotificationCenter.default.post(name: NSScrollView.didLiveScrollNotification, object: scroll)
            window.displayIfNeeded()
        }
        show(10)
        let cell = try #require(table.view(atColumn: 0, row: 10, makeIfNecessary: false))
        try #require(selectableText(cell)?.stringValue == "Line 12.")
        show(13)
        try await waitForEviction(of: cell)
        let y = clip.bounds.minY - table.rect(ofRow: 13).minY
        let initial = table.numberOfRows
        scroll.toggle(key(2))
        window.displayIfNeeded()
        let delta = table.numberOfRows - initial
        try #require(delta > 0)
        #expect(abs(clip.bounds.minY - table.rect(ofRow: 13 + delta).minY - y) <= 0.5)
        show(10)
        let prior = try #require(table.view(atColumn: 0, row: 10, makeIfNecessary: true))
        #expect(selectableText(prior)?.stringValue == "Line \(12 - delta).")
        let moved = try #require(table.view(atColumn: 0, row: 10 + delta, makeIfNecessary: true))
        #expect(selectableText(moved)?.stringValue == "Line 12.")
    }
}
