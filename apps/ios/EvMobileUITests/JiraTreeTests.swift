import XCTest

/// A ticket's tree, walked: from a story up to its epic, down to a sibling
/// story, and back, each page the ticket asked for (#1450). Synthetic
/// tickets from the gallery; no server.
@MainActor
final class JiraTreeTests: XCTestCase {
    func testAStoryLeadsToItsEpicAndASibling() {
        XCUIDevice.shared.orientation = .portrait
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "jira-tree"]
        app.launch()
        let heading = app.staticTexts["jira-ticket-title"]
        XCTAssertTrue(heading.waitForExistence(timeout: 10))
        XCTAssertEqual(heading.label, "Retry a payment when the card network times out")
        keep("1-story")

        app.buttons["jira-related-CHK-9"].tap()
        XCTAssertTrue(app.buttons["jira-related-CHK-15"].waitForExistence(timeout: 10), "no sibling row")
        XCTAssertEqual(heading.label, "Checkout reliability")
        keep("2-epic")

        app.buttons["jira-related-CHK-15"].tap()
        XCTAssertTrue(heading.waitForExistence(timeout: 10), "the sibling did not load")
        XCTAssertEqual(heading.label, "Fall back to a second processor")
        keep("3-sibling")

        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(app.buttons["jira-related-CHK-15"].waitForExistence(timeout: 5), "back to the epic")
        XCTAssertEqual(heading.label, "Checkout reliability")
    }

    func testTheInboxOpensATicketAtAccessibilitySize() {
        XCUIDevice.shared.orientation = .portrait
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "jira"]
        app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        app.launch()
        let ticket = app.buttons["jira-ticket-CHK-12"]
        XCTAssertTrue(ticket.waitForExistence(timeout: 10))
        XCTAssertTrue(ticket.label.contains("Retry a payment when the card network times out"))
        XCTAssertTrue(ticket.label.contains("CHK-12"))
        XCTAssertTrue(ticket.label.contains("In Review"))
        keep("jira-inbox-ax-xxxl")

        ticket.tap()
        let heading = app.staticTexts["jira-ticket-title"]
        XCTAssertTrue(heading.waitForExistence(timeout: 10))
        XCTAssertEqual(heading.label, "Retry a payment when the card network times out")
        keep("jira-ticket-ax-xxxl")

        app.buttons["jira-ticket-actions"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["Open in Jira"].firstMatch.waitForExistence(timeout: 5))
    }
}
