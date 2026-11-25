import XCTest

/// A ticket's tree, walked: from a story up to its epic, down to a sibling
/// story, and back, each page the ticket asked for (#1450). Synthetic
/// tickets from the gallery; no server.
@MainActor
final class JiraTreeTests: XCTestCase {
    func testAStoryLeadsToItsEpicAndASibling() {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "jira-tree"]
        app.launch()
        XCTAssertTrue(app.staticTexts["Retry a payment when the card network times out"].waitForExistence(timeout: 10))
        keep("1-story")

        app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "CHK-9")).firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Checkout reliability"].waitForExistence(timeout: 10), "not the epic")
        XCTAssertTrue(app.staticTexts["Fall back to a second processor"].waitForExistence(timeout: 5), "no sibling row")
        keep("2-epic")

        app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "CHK-15")).firstMatch.tap()
        XCTAssertTrue(
            app.navigationBars.staticTexts["CHK-15"].waitForExistence(timeout: 10)
                || app.staticTexts["CHK-15"].waitForExistence(timeout: 5),
            "not the sibling"
        )
        XCTAssertFalse(app.staticTexts["Retry a payment when the card network times out"].isHittable)
        keep("3-sibling")

        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(
            app.staticTexts["Fall back to a second processor"].waitForExistence(timeout: 5),
            "back to the epic"
        )
    }

    private func keep(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
