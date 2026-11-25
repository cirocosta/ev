import XCTest

/// Selecting on a long Sessions list, on a physical iPhone (#1484): scroll
/// hitches while browsing and while every row is selected, as XCTest's
/// presentation metric counts them, and that Select All and a tap pick
/// exactly the rows they should. Point it at a throwaway server holding
/// `count` idle sessions, as these tests select rows there but archive
/// nothing:
///
///     TEST_RUNNER_EV_LONG_LIST=url,token,count xcodebuild test ...
///
/// How long a selection takes to show is not measured here: XCUITest's
/// probes of a long list cost more than the selection does. That needs a
/// window the app scopes itself.
@MainActor
final class LongListTests: XCTestCase {
    private var count = 0

    private func open() throws -> XCUIApplication {
        guard let spec = ProcessInfo.processInfo.environment["EV_LONG_LIST"] else {
            throw XCTSkip("set TEST_RUNNER_EV_LONG_LIST=url,token,count of a throwaway server")
        }
        let parts = spec.split(separator: ",").map(String.init)
        guard parts.count == 3, let count = Int(parts[2]) else { throw XCTSkip("EV_LONG_LIST is url,token,count") }
        self.count = count
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": "\(parts[0])#throwaway", "EV_TOKEN": parts[1], "EV_PHRASES": "off"]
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

    /// Select All, until the count says every row of the fixture.
    private func selectAll(_ app: XCUIApplication) {
        app.buttons["Select All"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Deselect All"].firstMatch.waitForExistence(timeout: 10))
        assertCount(app)
    }

    /// The count shown is exactly the fixture's, however the locale groups
    /// its digits: "1,000", "1.000" or "1000 Selected".
    private func assertCount(_ app: XCUIApplication) {
        let label = app.staticTexts["bulk-count"].firstMatch.label
        XCTAssertTrue(label.hasSuffix(" Selected"), label)
        XCTAssertEqual(Int(label.filter(\.isNumber)), count, label)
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
            selectAll(app)
            let options = XCTMeasureOptions()
            options.iterationCount = 5
            measure(metrics: [XCTOSSignpostMetric.scrollingAndDecelerationMetric], options: options) {
                scroll(list(app))
            }
            assertCount(app)
        #endif
    }

    /// Select All picks every row of the fixture, Deselect All none, again
    /// and again.
    func testSelectAllPicksEveryRow() throws {
        let app = try open()
        app.buttons["bulk-select"].firstMatch.tap()
        for _ in 0 ..< 5 {
            selectAll(app)
            app.buttons["Deselect All"].firstMatch.tap()
            XCTAssertTrue(app.staticTexts["Select Sessions"].waitForExistence(timeout: 10))
        }
        selectAll(app)
        keep("long-list-selecting", of: app)
    }

    /// A tap picks one row, and a tap on it again lets it go.
    func testATapPicksOneRow() throws {
        let app = try open()
        app.buttons["bulk-select"].firstMatch.tap()
        let row = list(app).cells.element(boundBy: 2)
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        for _ in 0 ..< 5 {
            row.tap()
            XCTAssertTrue(app.staticTexts["1 Selected"].waitForExistence(timeout: 5))
            row.tap()
            XCTAssertTrue(app.staticTexts["Select Sessions"].waitForExistence(timeout: 5))
        }
    }
}
