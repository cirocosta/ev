import XCTest

/// Drives the app against a live ev server. Pass the server and a session
/// at rest through the test runner's environment:
///
///     TEST_RUNNER_EV_URL=http://127.0.0.1:7448 TEST_RUNNER_EV_TOKEN=... \
///     TEST_RUNNER_EV_OPEN=<session id> xcodebuild test ...
///
/// The test skips without them. It spends model tokens: it asks for one
/// command and sends one short follow-up.
@MainActor
final class FlowTests: XCTestCase {
    func testRunACommandThenFollowUp() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_OPEN to run against a server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()

        XCTAssertTrue(
            wait(app, timeout: 20) { $0.hasPrefix("idle") }, "the session is not at rest; state \(state(app))"
        )
        let before = turns(app)
        send("Run the shell command date and tell me what it printed.", in: app)

        // the session says what it does and how many turns ended; feed
        // rows are lazy and their wording changes.
        XCTAssertTrue(wait(app) { $0 == "idle \(before + 1)" }, "the turn did not end; state \(state(app))")
        // the turn also ends when nothing ran: the call's row says it did.
        let ran = app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH 'Ran '"))
        XCTAssertTrue(ran.firstMatch.waitForExistence(timeout: 10), "no call ran")
        keep("1-answer", of: app)

        send("Thanks. Reply with exactly one word.", in: app)
        XCTAssertTrue(wait(app) { $0 == "idle \(before + 2)" }, "the follow-up did not end; state \(state(app))")
        keep("2-follow-up", of: app)
    }

    private func send(_ text: String, in app: XCUIApplication) {
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        composer.tap()
        composer.typeText(text)
        app.buttons["Send"].firstMatch.tap()
    }

    /// `session-state`'s value: `idle`, `running`, or `question`, then
    /// the number of ended turns.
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
}
