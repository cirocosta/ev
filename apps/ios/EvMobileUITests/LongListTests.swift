import XCTest

/// Selecting on a long Sessions list, on a physical iPhone (#1484): scroll
/// hitches while browsing and while selecting, and how long a tap and
/// Select All take to show. Point it at a throwaway server holding many
/// idle sessions, as these tests select rows there but archive nothing:
///
///     TEST_RUNNER_EV_LONG_LIST=url,token xcodebuild test ...
///
/// The times are measured through XCUITest, whose own round trips are in
/// them: an upper bound, compared between runs of the same build.
@MainActor
final class LongListTests: XCTestCase {
    private func open(frames: Bool = false) throws -> XCUIApplication {
        guard let spec = ProcessInfo.processInfo.environment["EV_LONG_LIST"] else {
            throw XCTSkip("set TEST_RUNNER_EV_LONG_LIST=url,token of a throwaway server")
        }
        let parts = spec.split(separator: ",", maxSplits: 1).map(String.init)
        let app = XCUIApplication()
        app.launchEnvironment = [
            "EV_URL": "\(parts[0])#throwaway", "EV_TOKEN": parts.count > 1 ? parts[1] : "", "EV_PHRASES": "off",
        ]
        if frames {
            app.launchEnvironment["EV_FRAMES"] = "1"
        }
        app.launch()
        // from the new session page, back to all sessions.
        let back = app.navigationBars.buttons.element(boundBy: 0)
        XCTAssertTrue(back.waitForExistence(timeout: 30))
        back.tap()
        XCTAssertTrue(app.buttons["bulk-select"].firstMatch.waitForExistence(timeout: 30), "no Select on the list")
        return app
    }

    private func list(_ app: XCUIApplication) -> XCUIElement {
        app.collectionViews.firstMatch
    }

    private func scroll(_ list: XCUIElement) {
        list.swipeUp(velocity: .fast)
        list.swipeUp(velocity: .fast)
        list.swipeDown(velocity: .fast)
        list.swipeDown(velocity: .fast)
    }

    func testScrollingWhileBrowsing() throws {
        #if targetEnvironment(simulator)
            throw XCTSkip("the simulator reports no hitch metrics")
        #else
            let app = try open()
            let options = XCTMeasureOptions()
            options.iterationCount = 5
            measure(metrics: [XCTOSSignpostMetric.scrollingAndDecelerationMetric], options: options) {
                scroll(list(app))
            }
        #endif
    }

    func testScrollingWhileSelecting() throws {
        #if targetEnvironment(simulator)
            throw XCTSkip("the simulator reports no hitch metrics")
        #else
            let app = try open()
            app.buttons["bulk-select"].firstMatch.tap()
            app.buttons["Select All"].firstMatch.tap()
            XCTAssertTrue(app.buttons["Deselect All"].firstMatch.waitForExistence(timeout: 10))
            let options = XCTMeasureOptions()
            options.iterationCount = 5
            measure(metrics: [XCTOSSignpostMetric.scrollingAndDecelerationMetric], options: options) {
                scroll(list(app))
            }
        #endif
    }

    /// The app's frame meter (`EV_FRAMES`): frames, late frames, their
    /// milliseconds, the milliseconds counted, and the longest gap so far.
    private func meter(_ app: XCUIApplication) -> [Int] {
        sleep(1) // published every 20 frames.
        let value = app.descendants(matching: .any)["frame-meter"].value as? String ?? ""
        return value.split(separator: " ").compactMap { Int($0) }
    }

    /// What the main thread lost while `work` ran, printed as LONGLIST.
    private func measureMain(_ name: String, _ app: XCUIApplication, _ work: () -> Void) {
        let before = meter(app)
        let started = Date()
        work()
        let seconds = Date().timeIntervalSince(started)
        let after = meter(app)
        guard before.count >= 5, after.count >= 5 else { return XCTFail("no frame meter: \(after)") }
        let late = after[1] - before[1], lateMs = after[2] - before[2]
        let worst = after[4] > before[4] ? "\(after[4]) ms" : "under \(before[4]) ms (launch)"
        print(String(
            format: "LONGLIST %@: %.1f s, %d frames, %d late, %d ms late (%.1f ms/s), longest gap %@",
            name, seconds, after[0] - before[0], late, lateMs, Double(lateMs) / seconds, worst
        ))
    }

    /// Select All, then Deselect All, ten times, each until it shows.
    func testSelectAllShowsTheCount() throws {
        let app = try open(frames: true)
        app.buttons["bulk-select"].firstMatch.tap()
        let count = app.staticTexts["bulk-count"].firstMatch
        measureMain("select-all", app) {
            for _ in 0 ..< 10 {
                app.buttons["Select All"].firstMatch.tap()
                XCTAssertTrue(app.buttons["Deselect All"].firstMatch.waitForExistence(timeout: 10))
                XCTAssertTrue(count.label.hasSuffix(" Selected"), count.label)
                app.buttons["Deselect All"].firstMatch.tap()
                XCTAssertTrue(app.buttons["Select All"].firstMatch.waitForExistence(timeout: 10))
            }
        }
        // the control: the same probes, with nothing tapped.
        measureMain("probes-only", app) {
            for _ in 0 ..< 20 {
                XCTAssertTrue(app.buttons["Select All"].firstMatch.waitForExistence(timeout: 10))
            }
        }
        app.buttons["Select All"].firstMatch.tap()
        keep("long-list-selecting", of: app)
    }

    /// A tap on a row until its mark shows, and a tap that clears it.
    func testATapSelectsARow() throws {
        let app = try open(frames: true)
        app.buttons["bulk-select"].firstMatch.tap()
        let row = list(app).cells.element(boundBy: 2)
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        measureMain("tap-row", app) {
            for _ in 0 ..< 10 {
                row.tap()
                XCTAssertTrue(app.staticTexts["1 Selected"].waitForExistence(timeout: 5))
                row.tap()
                XCTAssertTrue(app.staticTexts["Select Sessions"].waitForExistence(timeout: 5))
            }
        }
    }
}
