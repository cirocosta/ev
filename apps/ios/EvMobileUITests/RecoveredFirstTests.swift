import XCTest

/// A recovered first message, read in full before it is sent (#1566): the
/// card shows two lines, Review shows all four, the last one included,
/// at Accessibility Large. Gallery fixture; no server.
@MainActor
final class RecoveredFirstTests: XCTestCase {
    func testReviewShowsTheWholeMessage() {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "recovered"]
        app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"]
        app.launch()
        let review = app.buttons["recovered-review"].firstMatch
        XCTAssertTrue(review.waitForExistence(timeout: 10))
        keep("1-card", of: app)
        XCTAssertFalse(app.buttons["recovered-send"].exists, "no Send before the message is read")
        review.tap()
        let text = app.descendants(matching: .any)["recovered-text"].firstMatch
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        XCTAssertTrue(text.label.contains("Do not touch the server: only the iOS client."), "the last line")
        XCTAssertTrue(app.buttons["recovered-send"].exists && app.buttons["recovered-discard"].exists)
        keep("2-review", of: app)
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(review.waitForExistence(timeout: 5), "closed: still offered")
    }
}
