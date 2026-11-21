import XCTest

/// Drives the app against a live ev server. Pass the server and a session
/// that waits for an approval through the test runner's environment:
///
///     TEST_RUNNER_EV_URL=http://127.0.0.1:7448 TEST_RUNNER_EV_TOKEN=... \
///     TEST_RUNNER_EV_OPEN=<session id> xcodebuild test ...
///
/// The test skips without them. It spends model tokens: it approves one
/// tool call and sends one short follow-up.
@MainActor
final class FlowTests: XCTestCase {
    func testApproveThenFollowUp() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_OPEN to run against a server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()

        let approve = app.buttons["Approve"]
        XCTAssertTrue(approve.waitForExistence(timeout: 20), "no approval to decide")
        attach(app, "1-approval")
        approve.tap()

        XCTAssertTrue(app.staticTexts["Approved"].waitForExistence(timeout: 20), "the decision did not show")
        let done = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Done'"))
        XCTAssertTrue(done.firstMatch.waitForExistence(timeout: 120), "the turn did not end")
        attach(app, "2-answer")

        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        composer.tap()
        composer.typeText("Thanks. Reply with exactly one word.")
        app.buttons["Send"].tap()
        let count = done.count
        let more = NSPredicate { _, _ in done.count > count }
        wait(for: [expectation(for: more, evaluatedWith: nil)], timeout: 120)
        attach(app, "3-follow-up")
    }

    private func attach(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
