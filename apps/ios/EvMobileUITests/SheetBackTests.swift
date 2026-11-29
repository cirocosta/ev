import XCTest

/// One Back leaves a session opened from the list, after a sheet on it
/// closed (#1919 saw one such Back missed). The list held a selection at
/// rest, and the first Back after any sheet on the session it opened was
/// lost: answering a question and going back took two taps. Needs a
/// server with at least one session:
///
///     TEST_RUNNER_EV_URL=http://127.0.0.1:7448 TEST_RUNNER_EV_TOKEN=... xcodebuild test ...
@MainActor
final class SheetBackTests: XCTestCase {
    func testOneBackLeavesASessionAfterASheet() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL to run against a server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? ""]
        app.launch()
        // the app opens on New Session over the list.
        let back = app.navigationBars.buttons["BackButton"].firstMatch
        XCTAssertTrue(back.waitForExistence(timeout: 10))
        back.tap()
        let rows = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'session-'"))
        XCTAssertTrue(rows.firstMatch.waitForExistence(timeout: 20), "no session on the server")
        let list = app.navigationBars.firstMatch.identifier
        for round in 1 ... 3 {
            rows.firstMatch.tap()
            let header = app.descendants(matching: .any)["session-header"].firstMatch
            XCTAssertTrue(header.waitForExistence(timeout: 20))
            header.tap()
            let close = app.buttons["Close"].firstMatch
            XCTAssertTrue(close.waitForExistence(timeout: 5))
            close.tap()
            XCTAssertTrue(close.waitForNonExistence(timeout: 5))
            back.tap()
            XCTAssertTrue(header.waitForNonExistence(timeout: 5), "round \(round): one Back left the session")
            XCTAssertEqual(app.navigationBars.firstMatch.identifier, list)
        }
    }
}
