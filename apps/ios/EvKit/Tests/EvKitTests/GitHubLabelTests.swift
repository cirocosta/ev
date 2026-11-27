@testable import EvKit
import Testing

struct GitHubLabelTests {
    @Test func laterPagesKeepSelectionsAndUseTheCurrentCatalog() async throws {
        let catalog = GitHub.LabelCatalog(selected: ["review later"])
        let early = try await catalog.matches("later", limit: 100)
        #expect(early.labels == [.init(name: "review later")])

        await catalog.append((0 ..< 200).map { .init(name: "area:item \($0)") })
        let firstPage = try await catalog.matches("item", limit: 100)
        #expect(firstPage.more)
        #expect(firstPage.labels.count == 100)
        #expect(firstPage.labels.first?.name == "area:item 0")

        let updated = GitHub.Label(name: "review later", color: "7722cc", description: "Later page")
        await catalog.append([updated, .init(name: "Test on Device")])
        let late = try await catalog.matches("LATER", limit: 100)
        #expect(late.labels == [updated])
        #expect(!late.more)
        let devices = try await catalog.matches("device", limit: 100)
        #expect(devices.labels.map(\.name) == ["Test on Device"])
        let allItems = try await catalog.matches("item", limit: 200)
        #expect(allItems.labels.count == 200)
        #expect(!allItems.more)
    }
}
