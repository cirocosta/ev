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
        let before = turns(app)
        approve.tap()

        // the session says what it does and how many turns ended; feed
        // rows are lazy and their wording changes.
        XCTAssertTrue(wait(app) { $0 == "idle \(before + 1)" }, "the turn did not end; state \(state(app))")
        // the turn also ends when an approval is denied or withdrawn, so
        // that the call ran is checked on its own: its row says what ran,
        // where a refused call says it was denied.
        let denied = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'Denied'"))
        XCTAssertEqual(denied.count, 0, "the approval was not accepted")
        let ran = app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Ran '"))
        XCTAssertTrue(ran.firstMatch.waitForExistence(timeout: 10), "no call ran after the approval")
        attach(app, "2-answer")

        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        composer.tap()
        composer.typeText("Thanks. Reply with exactly one word.")
        app.buttons["Send"].firstMatch.tap()
        XCTAssertTrue(wait(app) { $0 == "idle \(before + 2)" }, "the follow-up did not end; state \(state(app))")
        attach(app, "3-follow-up")
    }

    /// `session-state`'s value: `idle`, `running`, `approval`, or
    /// `question`, then the number of ended turns.
    private func state(_ app: XCUIApplication) -> String {
        app.descendants(matching: .any)["session-state"].firstMatch.value as? String ?? ""
    }

    private func turns(_ app: XCUIApplication) -> Int {
        Int(state(app).split(separator: " ").last ?? "") ?? 0
    }

    private func wait(_ app: XCUIApplication, timeout: TimeInterval = 180, _ done: (String) -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if done(state(app)) {
                return true
            }
            sleep(1)
        }
        return false
    }

    private func attach(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
