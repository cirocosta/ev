import XCTest

/// The sessions list says what its own scope holds (#1544): a machine
/// with no session while another has some, a machine that does not
/// answer, and a search that finds nothing. Search is offered only where
/// there is something to search. Gallery fixtures; no server.
@MainActor
final class SessionsScopeTests: XCTestCase {
    private func open(_ part: String, size: String? = nil) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": part]
        if let size {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", size]
        }
        app.launch()
        XCTAssertTrue(app.otherElements["gallery-\(part)"].waitForExistence(timeout: 10))
        return app
    }

    func testAnEmptyMachineIsNotTheFleet() {
        let app = open("sessions-empty")
        XCTAssertTrue(app.staticTexts["No sessions here"].waitForExistence(timeout: 5))
        XCTAssertTrue(
            app.staticTexts["lisbon-ev has no sessions. Start one on it here or from the ev CLI."].exists,
            "the scope is named"
        )
        XCTAssertTrue(app.buttons["New Session"].exists, "and a session can start in it")
        XCTAssertFalse(app.searchFields.firstMatch.exists, "nothing to search")
        XCTAssertFalse(app.buttons["bulk-select"].exists, "nothing to select")
        XCTAssertFalse(app.staticTexts["Fix the flaky archive test"].exists, "no other machine's session")
        keep("sessions-empty", of: app)
    }

    func testAnUnreachableMachineOffersOnlyToTryAgain() {
        let app = open("sessions-unreachable")
        XCTAssertTrue(app.staticTexts["Can’t reach this machine"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Try Again"].exists)
        XCTAssertFalse(app.buttons["New Session"].exists, "not on another machine instead")
        XCTAssertFalse(app.searchFields.firstMatch.exists)
        keep("sessions-unreachable", of: app)
    }

    func testAMachineThatStoppedAnsweringShowsItsLastSessionsAsThat() {
        let app = open("sessions-stale")
        XCTAssertTrue(app.staticTexts["Profile the list poll"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Can’t reach this machine"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Try Again"].exists)
        XCTAssertFalse(app.staticTexts["All quiet"].exists, "old rows claim nothing of now")
        keep("sessions-stale", of: app)
    }

    func testASearchWithoutMatchesSaysSoAndClears() {
        let app = open("sessions")
        XCTAssertTrue(app.staticTexts["Fix the flaky archive test"].waitForExistence(timeout: 5))
        keep("sessions-rows", of: app)
        let field = app.searchFields.firstMatch
        XCTAssertFalse(field.isHittable, "idle search is a button")
        let search = app.buttons["Search"].firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 5))
        search.tap()
        XCTAssertTrue(field.waitForExistence(timeout: 5), "a list with sessions is searchable")
        field.tap()
        field.typeText("zzz")
        XCTAssertTrue(app.staticTexts["No matching sessions"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["No sessions here"].exists, "not an empty scope")
        keep("sessions-no-match", of: app)
        field.typeText(XCUIKeyboardKey.delete.rawValue + XCUIKeyboardKey.delete.rawValue
            + XCUIKeyboardKey.delete.rawValue)
        XCTAssertTrue(app.staticTexts["Fix the flaky archive test"].waitForExistence(timeout: 5), "rows return")
        XCTAssertFalse(app.staticTexts["No matching sessions"].exists)
    }

    /// At the largest size the unreachable state scrolls: its title
    /// starts under the bar, not beneath it, and Try Again can be reached.
    func testTheUnreachableStateScrollsAtTheLargestSize() {
        let app = open("sessions-unreachable", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let title = app.staticTexts["Can’t reach this machine"]
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        XCTAssertGreaterThanOrEqual(
            title.frame.minY, app.navigationBars.firstMatch.frame.maxY, "the state starts under the bar"
        )
        let retry = app.buttons["Try Again"]
        for _ in 0 ..< 3 where !retry.isHittable {
            app.scrollViews.firstMatch.swipeUp()
        }
        XCTAssertTrue(retry.isHittable, "Try Again can be reached")
        keep("sessions-unreachable-ax-scrolls", of: app)
    }

    /// At the largest size a session's title wraps whole, not to two
    /// lines (#1677): the oldest session has a long title in the real list.
    func testTitlesWrapWholeAtTheLargestSize() {
        XCUIDevice.shared.orientation = .portrait
        for look in [XCUIDevice.Appearance.light, .dark] {
            XCUIDevice.shared.appearance = look
            let app = open("sessions", size: "UICTContentSizeCategoryAccessibilityXXXL")
            let title = app.staticTexts["Reflow the composer at large text"]
            for _ in 0 ..< 5 where !title.isHittable {
                app.swipeUp()
            }
            XCTAssertTrue(title.isHittable)
            XCTAssertGreaterThan(title.frame.height, 150, "the title is cut short: \(title.frame)")
            keep("titles-xxxl-\(look == .dark ? "dark" : "light")", of: app)
            app.terminate()
        }
        XCUIDevice.shared.appearance = .light
    }

    /// The states at the largest accessibility size, for their screenshots.
    func testTheStatesAtAccessibilitySizes() {
        for part in ["sessions-empty", "sessions-unreachable", "sessions"] {
            let app = open(part, size: "UICTContentSizeCategoryAccessibilityXXXL")
            keep("\(part)-ax", of: app)
            app.terminate()
        }
    }
}
