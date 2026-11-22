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

    /// A long session opens at its end: the line that closes its last turn
    /// can be hit before any gesture. A feed that merely exists proves
    /// nothing; one that opened past its last row is a blank page with
    /// nothing in it to hit. `EV_OPEN` names a session of several long
    /// turns whose last turn ended with an answer.
    func testALongSessionOpensAtItsEnd() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()
        let feed = app.scrollViews.firstMatch
        XCTAssertTrue(feed.waitForExistence(timeout: 60), "the session did not open")
        XCTAssertTrue(endOfTurnShows(in: app, within: 15), "the feed opened without its last turn on screen")

        // away and back: the end is still where the feed returns to.
        feed.swipeDown()
        feed.swipeDown()
        let toEnd = app.buttons["Scroll to the end"]
        wait(for: [expectation(for: NSPredicate(format: "isHittable == true"), evaluatedWith: toEnd)], timeout: 5)
        toEnd.tap()
        XCTAssertTrue(endOfTurnShows(in: app, within: 5), "the feed did not return to its last turn")
    }

    /// Whether a line that closes a turn can be hit, without touching the
    /// screen to find out.
    private func endOfTurnShows(in app: XCUIApplication, within seconds: TimeInterval) -> Bool {
        let ends = app.descendants(matching: .any).matching(identifier: "turn-end")
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            if ends.allElementsBoundByIndex.contains(where: \.isHittable) {
                return true
            }
            usleep(200_000)
        }
        return false
    }
}
