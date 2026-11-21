import XCTest

/// A longer session against a live server with a real model, as a person
/// would use the app: create a session, ask for work, approve its calls,
/// answer a question, and stop a turn. Runs only with
/// `TEST_RUNNER_EV_REAL_DIR` set to an empty scratch directory on the
/// server's machine, because the model writes and runs code there.
@MainActor
final class RealWorkTests: XCTestCase {
    var app: XCUIApplication!
    var shots = 0

    func testRealWork() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let dir = env["EV_REAL_DIR"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_REAL_DIR")
        }
        app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? ""]
        app.launch()
        createSession(in: dir)
        writeAndRun()
        answerQuestion()
        stopRunningCommand()
    }

    /// A new session from the sheet.
    private func createSession(in dir: String) {
        let new = app.buttons["New session"]
        XCTAssertTrue(new.waitForExistence(timeout: 20))
        new.tap()
        let cwd = app.textFields["/path/on/the/server"]
        XCTAssertTrue(cwd.waitForExistence(timeout: 5))
        if app.buttons["Clear directory"].exists {
            app.buttons["Clear directory"].tap()
        }
        cwd.tap()
        cwd.typeText(dir)
        snap("1-new-session")
        app.buttons["Create"].tap()
    }

    /// Real work, approving each call from the feed.
    private func writeAndRun() {
        send("""
        Create fizzbuzz.py that prints FizzBuzz for 1 to 15, run it with python3, \
        and show me the output in a code block. Keep it short.
        """)
        approveUntilTurnEnds(turns: 1)
        snap("2-fizzbuzz")
    }

    /// A question, answered in the sheet.
    private func answerQuestion() {
        send("""
        Use the ask tool to ask me which language to port fizzbuzz.py to, offering Go, Rust and Swift. \
        Then port it to my choice, compile and run it, and show the output.
        """)
        let answer = app.buttons.containing(NSPredicate(format: "label CONTAINS 'Answer'")).firstMatch
        XCTAssertTrue(answer.waitForExistence(timeout: 180), "no question arrived")
        snap("3-question-banner")
        answer.tap()
        let rust = app.buttons.containing(NSPredicate(format: "label CONTAINS 'Rust'")).firstMatch
        XCTAssertTrue(rust.waitForExistence(timeout: 10))
        rust.tap()
        snap("4-question-sheet")
        app.navigationBars.buttons["Send"].tap()
        approveUntilTurnEnds(turns: 2)
        snap("5-port")
    }

    /// Stop a command while it runs.
    private func stopRunningCommand() {
        send("Run `sleep 120` in the shell and wait for it to finish.")
        XCTAssertTrue(waitState { $0.hasPrefix("approval") }, "the sleep was not put to approval")
        approveVisible()
        XCTAssertTrue(waitState { $0.hasPrefix("running") }, "the approval did not go through")
        // give the command a moment to start before stopping it.
        sleep(4)
        snap("6-running-sleep")
        app.buttons["Stop"].tap()
        XCTAssertTrue(waitState { $0 == "idle 3" }, "the turn did not end; state \(state)")
        XCTAssertTrue(
            app.staticTexts["Interrupted"].waitForExistence(timeout: 10),
            "the turn did not end as interrupted"
        )
        snap("7-interrupted")
    }

    /// `session-state`'s value: `idle`, `running`, `approval`, or
    /// `question`, then the number of ended turns.
    private var state: String {
        app.descendants(matching: .any)["session-state"].firstMatch.value as? String ?? ""
    }

    private func waitState(timeout: TimeInterval = 180, _ ok: (String) -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if ok(state) {
                return true
            }
            sleep(1)
        }
        return false
    }

    private func approveVisible() {
        let approve = app.buttons["Approve"]
        for _ in 0 ..< 5 where !approve.isHittable {
            app.swipeUp()
        }
        approve.tap()
    }

    private func send(_ text: String) {
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 20))
        composer.tap()
        composer.typeText(text)
        app.buttons["Send"].firstMatch.tap()
    }

    /// Approves every call that waits until `turns` turns have ended in
    /// this session.
    private func approveUntilTurnEnds(turns: Int, timeout: TimeInterval = 300) {
        var approvals = 0
        let ok = waitState(timeout: timeout) { st in
            if st.hasPrefix("approval") {
                if approvals == 0 {
                    snap("approval")
                }
                approveVisible()
                approvals += 1
                sleep(2)
            }
            return st == "idle \(turns)"
        }
        XCTAssertTrue(ok, "turn \(turns) did not end within \(Int(timeout))s; state \(state)")
    }

    private func snap(_ name: String) {
        shots += 1
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = String(format: "%02d-%@", shots, name)
        shot.lifetime = .keepAlways
        add(shot)
    }
}
