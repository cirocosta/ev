import XCTest

/// Measures how smoothly a long session's feed scrolls, with the hitch
/// metrics Instruments reports: the hitch time ratio is the time frames
/// were late per second of scrolling; Apple's guidance is under 5 ms/s.
///
/// Needs `TEST_RUNNER_EV_URL`, `TEST_RUNNER_EV_TOKEN`, and
/// `TEST_RUNNER_EV_OPEN`, the id of a long session. Frame timing means
/// little in the simulator; run it on a device.
final class PerfTests: XCTestCase {
    @MainActor
    func testFeedScrollsWithoutHitches() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let open = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": open]
        app.launch()
        // the feed appears once the replay is in.
        let feed = app.scrollViews.firstMatch
        XCTAssertTrue(feed.waitForExistence(timeout: 60), "the session did not open")

        let options = XCTMeasureOptions()
        options.iterationCount = 5
        measure(metrics: [XCTOSSignpostMetric.scrollingAndDecelerationMetric], options: options) {
            // back through history, where lazy rows are built, and forth.
            feed.swipeDown(velocity: .fast)
            feed.swipeDown(velocity: .fast)
            feed.swipeUp(velocity: .fast)
            feed.swipeUp(velocity: .fast)
        }
    }
}
