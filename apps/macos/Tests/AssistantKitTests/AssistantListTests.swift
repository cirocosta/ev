import AssistantKit
@testable import EvAssistant
import Foundation
import Testing

@MainActor @Test(arguments: [0, 10, 100, 499, 500, 501, 1000])
func `assistant duplicate badges use exact unfiltered names`(count: Int) throws {
    let first = ["Default", "ev", "default", "EV", "Cafe\u{301}", "Café", "repeat", "repeat", "Unique"]
    var names = (0 ..< count).map { first.indices.contains($0) ? first[$0] : "Name \($0)" }
    if count >= 20 {
        names[count - 3] = "repeat"
        names[count - 2] = "tail"
        names[count - 1] = "tail"
    }
    let rows = names.enumerated().map { index, name in
        ["config": ["id": String(format: "%032x", index + 1), "name": name, "instructions": "", "revision": "1"]]
    }
    let entries = try JSONDecoder().decode([CatalogEntry].self, from: JSONSerialization.data(withJSONObject: rows))
    let indexed = AssistantList.duplicateNames(entries)
    #expect((indexed != nil) == (count >= 500))
    for name in names + ["absent", "Default", "ev", "default", "EV"] {
        let expected = name == "Default" || name == "ev" || names.filter { $0 == name }.count > 1
        #expect(AssistantList.duplicate(name, in: entries, indexed: indexed) == expected)
    }
    if count >= 6 {
        #expect(entries[4].config.name.unicodeScalars.map(\.value) != entries[5].config.name.unicodeScalars
            .map(\.value))
        #expect(AssistantList.duplicate("Cafe\u{301}", in: entries, indexed: indexed))
        #expect(AssistantList.duplicate("Café", in: entries, indexed: indexed))
    }
    #expect(!AssistantList.duplicate("default", in: entries, indexed: indexed))
    #expect(!AssistantList.duplicate("EV", in: entries, indexed: indexed))
    #expect(entries.map { $0.config.name.unicodeScalars.map(\.value) } == names.map { $0.unicodeScalars.map(\.value) })
}
