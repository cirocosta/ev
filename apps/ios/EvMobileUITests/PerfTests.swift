import XCTest

/// Measures how smoothly the app draws, two ways.
///
/// The app's own frame meter (`EV_FRAMES=1`) counts frames the main
/// thread delivered late; it works in the simulator. XCTest's scrolling
/// metric reports hitches as Instruments does, on a device only.
///
/// Needs `TEST_RUNNER_EV_URL`, `TEST_RUNNER_EV_TOKEN`, and
/// `TEST_RUNNER_EV_OPEN`, the id of a session: a long one for scrolling,
/// one that may run a turn for streaming.
final class PerfTests: XCTestCase {
    /// Apple calls a hitch time ratio under 5 ms per second good and over
    /// 10 ms per second a problem people notice.
    private let good = 5.0

    /// A long answer; the model may think a while before it starts.
    private static let longAnswer =
        "Without tools, write a 900-word essay on tides in ten paragraphs, with a list in the middle."

    @MainActor
    private func open(frames: String = "1") throws -> XCUIApplication {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        let app = XCUIApplication()
        app.launchEnvironment = [
            "EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session, "EV_FRAMES": frames,
        ]
        app.launch()
        // the feed appears once the replay is in.
        XCTAssertTrue(app.scrollViews.firstMatch.waitForExistence(timeout: 60), "the session did not open")
        return app
    }

    /// The meter's totals: frames, late frames, late ms, total ms, worst ms.
    @MainActor
    private func frames(_ app: XCUIApplication) -> [Double] {
        let value = app.descendants(matching: .any)["frame-meter"].value as? String ?? ""
        let numbers = value.split(separator: " ").compactMap { Double($0) }
        return numbers.count == 5 ? numbers : [0, 0, 0, 0, 0]
    }

    /// Runs `work` and reports what the meter counted meanwhile.
    @MainActor
    private func measured(_ app: XCUIApplication, _ name: String, _ work: () -> Void) -> Double {
        // let the launch and the push settle, and the meter publish.
        sleep(2)
        let before = frames(app)
        work()
        sleep(1)
        let after = frames(app)
        let count = after[0] - before[0]
        let late = after[1] - before[1]
        let lateTime = after[2] - before[2]
        let seconds = (after[3] - before[3]) / 1000
        let ratio = seconds > 0 ? lateTime / seconds : 0
        let rate = seconds > 0 ? count / seconds : 0
        print(String(
            format: "FRAMES %@: %.0f frames in %.1f s (%.1f fps), %.0f late, "
                + "hitch time ratio %.2f ms/s, worst gap %.0f ms",
            name, count, seconds, rate, late, ratio, after[4]
        ))
        XCTAssertGreaterThan(count, 100, "the meter did not run")
        return ratio
    }

    /// Drags by screen coordinates: a swipe on an element first snapshots
    /// the app's accessibility tree on the app's main thread.
    @MainActor
    private func drag(_ app: XCUIApplication, from: Double, to: Double) {
        let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: from))
        let end = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: to))
        start.press(forDuration: 0.02, thenDragTo: end, withVelocity: .fast, thenHoldForDuration: 0)
    }

    /// The feed scrolls itself back through history and forth, 20 passes
    /// at the pace of a fast flick, while the app counts its own frames.
    /// The test only waits and reads the result: any probe of the app
    /// while it scrolls would be counted as a hitch.
    @MainActor
    func testScrollingALongFeed() throws {
        let app = try open(frames: "scroll")
        sleep(34)
        let ratio = try result(app, "scroll")
        XCTAssertLessThan(ratio, good, "scrolling hitched")
    }

    /// The list of sessions scrolls itself to its last row and back, 20
    /// passes, while its machines answer their polls. Reported, not
    /// asserted: a system list moved by code loses frames in the simulator
    /// whatever its rows are. Rows of plain text lost 36 of 1,386 frames
    /// with gaps over 100 ms, these rows between 25 and 89 across runs,
    /// so the number says little about the rows and is no finger's scroll.
    @MainActor
    func testTheListScrollsItself() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_TOKEN")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_FRAMES": "list"]
        app.launch()
        sleep(34)
        _ = try result(app, "list")
    }

    /// The control: the same drags over the session list, a plain system
    /// list. What it counts is the floor of this way of measuring.
    @MainActor
    func testScrollingTheList() throws {
        let app = try open()
        app.navigationBars.buttons.firstMatch.tap()
        app.navigationBars.buttons.firstMatch.tap()
        _ = measured(app, "list") {
            for _ in 0 ..< 5 {
                drag(app, from: 0.8, to: 0.3)
                drag(app, from: 0.8, to: 0.3)
                drag(app, from: 0.3, to: 0.8)
                drag(app, from: 0.3, to: 0.8)
            }
        }
    }

    /// Reads the result the app published for the measurement `name`.
    @MainActor
    private func result(_ app: XCUIApplication, _ name: String) throws -> Double {
        let value = app.descendants(matching: .any)["frame-meter"].value as? String ?? ""
        let parts = value.split(separator: " ")
        guard parts.count >= 8, parts[0] == name, let count = Double(parts[1]), let late = Double(parts[2]),
              let lateTime = Double(parts[3]), let total = Double(parts[4]), let worst = Double(parts[5]),
              let worstAt = Double(parts[6]), total > 0
        else {
            XCTFail("no \(name) result from the app: \(value)")
            throw XCTSkip("no result")
        }
        let ratio = lateTime / (total / 1000)
        print(String(
            format: "FRAMES %@: %.0f frames in %.1f s (%.1f fps), %.0f late, "
                + "hitch time ratio %.2f ms/s, worst gap %.0f ms at %.1f s, display %@ Hz",
            name, count, total / 1000, count / (total / 1000), late, ratio, worst, worstAt / 1000, String(parts[7])
        ))
        if parts.count > 8 {
            // each late frame: its gap, when it fell, and what the app did just before.
            print("FRAMES \(name) late frames: " + parts[8...].joined(separator: " "))
        }
        return ratio
    }

    /// The control: an open session with nothing happening. What it counts
    /// is the floor of the machine the test runs on.
    @MainActor
    func testIdleFloor() throws {
        let app = try open(frames: "idle")
        sleep(16)
        _ = try result(app, "idle")
    }

    /// Sends a prompt, then leaves the app alone: it counts its own frames
    /// for ten seconds from the first streamed token.
    @MainActor
    func testStreamingAnAnswer() throws {
        let app = try open(frames: "stream")
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText(Self.longAnswer)
        app.buttons["Send"].firstMatch.tap()
        // the answer may take a while to start; the window is ten seconds
        // from its first token. nothing touches the app meanwhile.
        sleep(70)
        let ratio = try result(app, "stream")
        XCTAssertLessThan(ratio, good, "streaming hitched")
    }

    /// The second answer of one app run: without what the app pays once
    /// after launch for its first streamed text.
    @MainActor
    func testStreamingASecondAnswer() throws {
        let app = try open(frames: "stream2")
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText("Without tools, reply with one short sentence about the sea.")
        app.buttons["Send"].firstMatch.tap()
        sleep(20)
        composer.tap()
        composer.typeText(Self.longAnswer)
        app.buttons["Send"].firstMatch.tap()
        sleep(70)
        let ratio = try result(app, "stream")
        XCTAssertLessThan(ratio, good, "streaming hitched")
    }

    /// On a device: the hitch metrics Instruments reports.
    @MainActor
    func testDeviceScrollMetric() throws {
        #if targetEnvironment(simulator)
            throw XCTSkip("the simulator reports no hitch metrics")
        #else
            let app = try open()
            let feed = app.scrollViews.firstMatch
            let options = XCTMeasureOptions()
            options.iterationCount = 5
            measure(metrics: [XCTOSSignpostMetric.scrollingAndDecelerationMetric], options: options) {
                feed.swipeDown(velocity: .fast)
                feed.swipeDown(velocity: .fast)
                feed.swipeUp(velocity: .fast)
                feed.swipeUp(velocity: .fast)
            }
        #endif
    }
}
