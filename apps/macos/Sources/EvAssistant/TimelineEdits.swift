import AppKit
import AssistantKit

extension Timeline {
    private var parts: Int {
        outline.position(view.parts)
    }

    var start: Int {
        page.chapter.previous == nil ? 0 : 1
    }

    var work: Bool {
        view.turn != nil && view.question == nil
    }

    var extra: Bool {
        view.parts == 0 && captions.isEmpty && view.turn == nil || work
    }

    var count: Int {
        start + parts + captions.count + (extra ? 1 : 0)
    }

    func caption(at row: Int) -> VoiceCaption? {
        let offset = row - start - parts
        return captions.indices.contains(offset) ? captions[offset] : nil
    }

    /// One splice for added or removed rows. Revisions name the rows
    /// that keep their hosts, in their positions after the splice.
    struct Edits {
        let removed: Range<Int>
        let added: Range<Int>
        let revised: IndexSet

        @MainActor func replaceRows(in table: NSTableView) {
            if canReload(table) {
                table.reloadData()
                return
            }
            NSAnimationContext.runAnimationGroup { context in
                context.duration = 0
                table.beginUpdates()
                table.removeRows(at: IndexSet(integersIn: removed))
                table.insertRows(at: IndexSet(integersIn: added))
                table.endUpdates()
            }
        }

        /// Rebuilding the viewport costs more than a short splice. On long
        /// suffixes the native remove/insert bookkeeping dominates instead.
        /// A reload discards every host, including offscreen text selections.
        @MainActor private func canReload(_ table: NSTableView) -> Bool {
            guard removed == added, removed.count >= 10000,
                  removed.upperBound == table.numberOfRows, removed.count > table.numberOfRows / 2,
                  table.numberOfSelectedRows == 0, table.window != nil, !table.visibleRect.isEmpty else { return false }
            var replacesAll = true
            table.enumerateAvailableRowViews { _, row in
                if !removed.contains(row) {
                    replacesAll = false
                }
            }
            return replacesAll
        }

        /// A saved reply replaces the live paragraphs in place.
        func position(of row: Int) -> Int {
            if row >= removed.upperBound {
                return row + added.count - removed.count
            }
            if removed.contains(row) {
                return min(row, max(added.lowerBound, added.upperBound - 1))
            }
            return row
        }
    }

    func edits(from old: Timeline, stable: Int) -> Edits {
        guard start == old.start, view.target == old.view.target, view.lineage == old.view.lineage else {
            return Edits(removed: 0 ..< old.count, added: 0 ..< count, revised: [])
        }
        var first = start + outline.position(stable)
        if stable == view.parts, stable == old.view.parts {
            for (new, prior) in zip(captions, old.captions) {
                guard new == prior else { break }
                first += 1
            }
        }
        // A reply can grow above a selected live caption. Update the
        // status at its new position without replacing the spinner.
        var revised = IndexSet()
        var tail = 0
        if extra == old.extra, work == old.work {
            tail = extra ? 1 : 0
            if work, view.activity != old.view.activity {
                revised.insert(count - 1)
            }
            while count - tail > first, old.count - tail > first,
                  let line = caption(at: count - tail - 1),
                  old.caption(at: old.count - tail - 1) == line
            {
                tail += 1
            }
        }
        // A late result replaces a whole run in the journal. Keep its
        // disclosure, open calls and any later paragraphs in the table.
        while first < count - tail, first < old.count - tail,
              reuse(first, from: old, at: first, revised: &revised)
        {
            first += 1
        }
        while first < count - tail, first < old.count - tail,
              reuse(count - tail - 1, from: old, at: old.count - tail - 1, revised: &revised)
        {
            tail += 1
        }
        return Edits(removed: first ..< old.count - tail, added: first ..< count - tail, revised: revised)
    }

    private func reuse(_ number: Int, from old: Timeline, at prior: Int, revised: inout IndexSet) -> Bool {
        let here = outline.locate(number - start)
        let there = old.outline.locate(prior - old.start)
        guard view.rows.indices.contains(here.index), old.view.rows.indices.contains(there.index) else {
            // Only an append to the same stream can keep its text views.
            // Starting or ending a block also changes its bubble corners.
            let part = here.index - view.rows.count
            guard let reply = view.reply, let before = old.view.reply,
                  reply.generation == before.generation,
                  part == there.index - old.view.rows.count,
                  reply.blocks.count == before.blocks.count, reply.blocks.indices.contains(part)
            else { return false }
            if reply.blocks[part] != before.blocks[part] {
                revised.insert(number)
            }
            return true
        }
        let row = view.rows[here.index]
        let before = old.view.rows[there.index]
        guard row.id == before.id, here.line?.id == there.line?.id else { return false }
        if let line = here.line {
            if line != there.line || here.expanded != there.expanded {
                revised.insert(number)
            }
        } else if row.block == nil || row.block != before.block || row.last != before.last ||
            stamp(at: here.index) != old.stamp(at: there.index)
        {
            revised.insert(number)
        }
        return true
    }

    func stamp(at index: Int) -> Date? {
        let row = view.rows[index]
        guard row.first, let date = row.date else { return nil }
        guard index > 0, let last = view.rows[index - 1].date else { return date }
        return date.timeIntervalSince(last) >= 600 || !Calendar.current.isDate(date, inSameDayAs: last) ? date : nil
    }
}
