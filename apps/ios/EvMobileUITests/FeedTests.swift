import XCTest

/// The feed's own controls, against a live server. Needs
/// `TEST_RUNNER_EV_URL`, `TEST_RUNNER_EV_TOKEN`, and `TEST_RUNNER_EV_OPEN`,
/// the id of a session longer than a screen.
@MainActor
final class FeedTests: XCTestCase {
    /// Scrolling away shows the control that returns to the end; tapping it
    /// brings the end back and the control goes. The control can be hit
    /// only while the feed is away from its end, so its going is the feed
    /// arriving: a tap that scrolls nothing leaves it there.
    func testScrollToEndReturnsToTheEnd() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()
        let feed = app.scrollViews.firstMatch
        XCTAssertTrue(feed.waitForExistence(timeout: 60), "the session did not open")
        // the control stays in the hierarchy and fades, so the question is
        // whether it can be hit, not whether it exists.
        let toEnd = app.buttons["Scroll to the end"]
        let hittable = NSPredicate(format: "isHittable == true")
        let unhittable = NSPredicate(format: "isHittable == false")
        XCTAssertFalse(toEnd.isHittable, "the control shows at the end of the feed")

        // a person's swipe, not a programmatic scroll.
        feed.swipeDown()
        wait(for: [expectation(for: hittable, evaluatedWith: toEnd)], timeout: 5)
        toEnd.tap()
        wait(for: [expectation(for: unhittable, evaluatedWith: toEnd)], timeout: 5)

        // and it shows again on the next swipe: the feed really is at its
        // end, and following it still works.
        feed.swipeDown()
        wait(for: [expectation(for: hittable, evaluatedWith: toEnd)], timeout: 5)
    }
}
