import AssistantKit

/// Only open runs contribute extra table rows. The common case (a long
/// conversation with everything closed) has no per-message index.
struct ActivityOutline {
    struct Location {
        let index: Int
        var line: ActivityRun.Line?
        var expanded = false
    }

    private struct Group {
        let key: ChatRow.Key
        let index: Int
        var header: Int
        let lines: [ActivityRun.Line]

        var shift: Int {
            header + lines.count - index
        }
    }

    private var groups: [Group] = []
    private var folded = Set<String>()

    /// Save identifiers only. Retaining the lines would retain their text.
    struct Disclosure {
        fileprivate let runs: [(Int, ChatRow.Key)]
        fileprivate let folded: Set<String>
        var empty: Bool {
            runs.isEmpty
        }
    }

    var disclosure: Disclosure {
        Disclosure(runs: groups.map { ($0.index, $0.key) }, folded: folded)
    }

    mutating func restore(_ state: Disclosure, rows: [ChatRow]) {
        groups.removeAll()
        folded = state.folded
        for (index, id) in state.runs {
            guard rows.indices.contains(index), rows[index].id == id, let run = rows[index].run else { continue }
            groups.append(group(id, index: index, run: run))
        }
    }

    /// Groups are ordered by both message index and table header.
    /// Most lookups are at the streaming tail. Check it before searching.
    private func prefixCount(while matches: (Group) -> Bool) -> Int {
        guard let last = groups.last, !matches(last) else { return groups.count }
        var low = 0, high = groups.count - 1
        while low < high {
            let middle = low + (high - low) / 2
            if matches(groups[middle]) {
                low = middle + 1
            } else {
                high = middle
            }
        }
        return low
    }

    func position(_ index: Int, line: String? = nil) -> Int {
        let end = prefixCount { $0.index <= index }
        guard end > 0 else { return index }
        let group = groups[end - 1]
        guard group.index == index else { return index + group.shift }
        guard let line, let child = group.lines.firstIndex(where: { $0.id == line }) else { return group.header }
        return group.header + 1 + child
    }

    func locate(_ position: Int) -> Location {
        let end = prefixCount { $0.header <= position }
        guard end > 0 else { return Location(index: position) }
        let group = groups[end - 1]
        if position == group.header {
            return Location(index: group.index, expanded: true)
        }
        let offset = position - group.header - 1
        guard offset < group.lines.count else { return Location(index: position - group.shift) }
        let line = group.lines[offset]
        return Location(index: group.index, line: line, expanded: line.calls > 0 && !folded.contains(line.id))
    }

    /// A preamble can replace several paragraphs and move the run.
    /// Follow its stable key through the journal's changed suffix.
    mutating func update(_ rows: [ChatRow], from first: Int) {
        let start = prefixCount { $0.index < first }
        guard start < groups.count else { return }
        var open = Set(groups[start...].map(\.key.message))
        groups.removeSubrange(start...)
        for index in first ..< rows.count {
            let row = rows[index]
            guard let run = row.run else { continue }
            // A newly attached preamble can join a later summary
            // to a preceding run. Its old key is now a child.
            if open.remove(row.id.message) == nil,
               !run.lines.contains(where: { open.contains($0.id) })
            {
                continue
            }
            groups.append(group(row.id, index: index, run: run))
            if !open.isEmpty {
                open.subtract(run.lines.lazy.map(\.id))
            }
            if open.isEmpty {
                break
            }
        }
    }

    private func group(_ key: ChatRow.Key, index: Int, run: ActivityRun) -> Group {
        let visible = folded.isEmpty ? run.lines : run.lines.filter { line in
            guard let parent = line.parent else { return true }
            return !folded.contains(parent)
        }
        return Group(key: key, index: index, header: position(index), lines: visible)
    }

    /// Return the disclosure's position before inserting or removing
    /// its descendants. A recycled button may refer to a vanished run.
    mutating func toggle(_ key: ChatRow.Key, section: String?, rows: [ChatRow]) -> Int? {
        if let i = groups.firstIndex(where: { $0.key == key }) {
            let current = groups[i]
            var header = current.header
            if let section {
                guard let line = current.lines.firstIndex(where: { $0.id == section && $0.calls > 0 }),
                      let run = rows[current.index].run else { return nil }
                header += line + 1
                if !folded.insert(section).inserted {
                    folded.remove(section)
                }
                groups[i] = group(key, index: current.index, run: run)
            } else {
                groups.remove(at: i)
            }
            reindex(from: i)
            return header
        }
        guard section == nil, let index = rows.lastIndex(where: { $0.id == key }), let run = rows[index].run else {
            return nil
        }
        let next = group(key, index: index, run: run)
        let i = prefixCount { $0.index <= index }
        groups.insert(next, at: i)
        reindex(from: i + 1)
        return next.header
    }

    private mutating func reindex(from first: Int) {
        for i in first ..< groups.count {
            let shift = i == 0 ? 0 : groups[i - 1].shift
            groups[i].header = groups[i].index + shift
        }
    }
}
