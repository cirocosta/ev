import XCTest

/// Drives the GitHub pages against ev servers whose github.json the tester
/// set up. Each test skips without its server:
///
/// - `EV_GITHUB_FIXTURE`: `url,token` of a server on
///   scripts/github-fixture.py, started with `--slow 4 --lag 8 --drop`.
///   Fixture evidence.
/// - `EV_GITHUB_LIVE`: `url,token` of a server configured for
///   cirocosta/ev. Its tests read, and one comments on the evidence issue
///   `EV_GITHUB_ISSUE`; live evidence.
///
/// Pass them with the `TEST_RUNNER_` prefix. Screenshots are attached.
@MainActor
final class GitHubTests: XCTestCase {
    /// lint failed; the job page shows the latest attempt's log. Attempt 1,
    /// whose log the fixture answers four seconds late, is chosen, then the
    /// rerun again at once: when attempt 1's answer lands, attempt 2 stays.
    func testFailedLintLeadsToTheAttemptsLog() throws {
        let app = try launch("EV_GITHUB_FIXTURE", name: "fixture")
        open(app, repository: "app")
        attach(app, "fixture-1-repository")
        app.buttons["github-pulls"].firstMatch.tap()
        let pull = app.buttons["item-42"].firstMatch
        XCTAssertTrue(pull.waitForExistence(timeout: 15))
        attach(app, "fixture-2-pull-requests")
        pull.tap()
        let checks = app.buttons["checks-row"].firstMatch
        XCTAssertTrue(checks.waitForExistence(timeout: 15))
        attach(app, "fixture-3-pull-request")
        checks.tap()
        let summary = app.staticTexts["checks-summary"].firstMatch
        XCTAssertTrue(summary.waitForExistence(timeout: 15))
        XCTAssertEqual(summary.label, "lint failed")
        attach(app, "fixture-4-checks")
        app.buttons["check-lint"].firstMatch.tap()
        XCTAssertTrue(logLine(app, "attempt 2:").waitForExistence(timeout: 15), "the latest attempt's log")
        attach(app, "fixture-5-job-attempt-2")
        // attempt 1, whose answer is slow, then the rerun again at once.
        let picker = app.segmentedControls["attempt-picker"].firstMatch
        XCTAssertTrue(picker.waitForExistence(timeout: 5))
        picker.buttons["Attempt 1"].tap()
        picker.buttons["Attempt 2"].tap()
        XCTAssertTrue(logLine(app, "attempt 2:").waitForExistence(timeout: 10))
        // attempt 1's answer arrives now; it must not take the screen.
        Thread.sleep(forTimeInterval: 6)
        XCTAssertTrue(logLine(app, "attempt 2:").exists, "the rerun's log stays")
        XCTAssertFalse(logLine(app, "attempt 1:").exists, "the old attempt's late log was shown")
        XCTAssertTrue(app.staticTexts["job-conclusion"].firstMatch.label.hasPrefix("Attempt 2"))
        attach(app, "fixture-6-after-late-attempt-1")
        // choosing attempt 1 on purpose shows it, labeled as attempt 1.
        picker.buttons["Attempt 1"].tap()
        XCTAssertTrue(logLine(app, "attempt 1:").waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["job-conclusion"].firstMatch.label.hasPrefix("Attempt 1"))
        attach(app, "fixture-7-job-attempt-1")
    }

    /// GitHub applies a comment and the reply is lost; its index lags, so
    /// the outcome is unknown and nothing is sent again. Checking again
    /// once it is listed finds it.
    func testALostCommentReplyIsUnknownThenFound() throws {
        let app = try launch("EV_GITHUB_FIXTURE", name: "fixture")
        open(app, repository: "app")
        app.buttons["github-issues"].firstMatch.tap()
        let issue = app.buttons["item-7"].firstMatch
        XCTAssertTrue(issue.waitForExistence(timeout: 15))
        attach(app, "fixture-8-issues")
        issue.tap()
        let comment = app.buttons["comment-button"].firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 15))
        comment.tap()
        let text = app.textViews["composer-text"].firstMatch
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        text.tap()
        text.typeText("Removing the import fixes it.")
        app.buttons["composer-send"].firstMatch.tap()
        let unknown = app.staticTexts["outcome-unknown"].firstMatch
        XCTAssertTrue(unknown.waitForExistence(timeout: 30), "the lost reply leaves the outcome unknown")
        attach(app, "fixture-9-outcome-unknown")
        Thread.sleep(forTimeInterval: 9)
        app.buttons["check-again"].firstMatch.tap()
        let posted = app.staticTexts["Removing the import fixes it."].firstMatch
        XCTAssertTrue(posted.waitForExistence(timeout: 20), "found once listed, and shown once")
        attach(app, "fixture-10-found")
    }

    /// Reads the real repository: issues, the evidence issue, pull requests
    /// and one pull request's detail, then starts the new session page with
    /// it chosen, without starting a session.
    func testLiveBrowsingAndStartFromAPullRequest() throws {
        let app = try launch("EV_GITHUB_LIVE", name: "live")
        let env = ProcessInfo.processInfo.environment
        open(app, repository: "ev")
        app.buttons["github-issues"].firstMatch.tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'item-'")).firstMatch
            .waitForExistence(timeout: 20))
        attach(app, "live-1-issues")
        if let number = env["EV_GITHUB_ISSUE"] {
            let row = app.buttons["item-\(number)"].firstMatch
            XCTAssertTrue(row.waitForExistence(timeout: 10))
            row.tap()
            XCTAssertTrue(app.buttons["comment-button"].firstMatch.waitForExistence(timeout: 20))
            attach(app, "live-2-evidence-issue")
            // the comments below the description.
            app.swipeUp()
            app.swipeUp()
            attach(app, "live-2b-evidence-comments")
            app.navigationBars.buttons.element(boundBy: 0).tap()
        }
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.buttons["github-pulls"].firstMatch.tap()
        let pull = app.buttons["item-\(env["EV_GITHUB_PULL"] ?? "1422")"].firstMatch
        XCTAssertTrue(pull.waitForExistence(timeout: 20))
        attach(app, "live-3-pull-requests")
        pull.tap()
        let start = app.buttons["start-session"].firstMatch
        XCTAssertTrue(start.waitForExistence(timeout: 30))
        attach(app, "live-4-pull-request")
        start.tap()
        XCTAssertTrue(
            app.buttons.matching(NSPredicate(format: "label CONTAINS 'cirocosta/ev#'")).firstMatch
                .waitForExistence(timeout: 10),
            "the pull request is the new session's input"
        )
        attach(app, "live-5-new-session-from-pull")
    }

    /// Comments on the evidence issue from the app, through the server's
    /// credential. Live, and a write: it runs only with EV_GITHUB_WRITE=1.
    func testLiveCommentOnTheEvidenceIssue() throws {
        let env = ProcessInfo.processInfo.environment
        guard env["EV_GITHUB_WRITE"] == "1", let number = env["EV_GITHUB_ISSUE"] else {
            throw XCTSkip("set TEST_RUNNER_EV_GITHUB_WRITE=1 and TEST_RUNNER_EV_GITHUB_ISSUE to write")
        }
        let app = try launch("EV_GITHUB_LIVE", name: "live")
        open(app, repository: "ev")
        app.buttons["github-issues"].firstMatch.tap()
        let row = app.buttons["item-\(number)"].firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 20))
        row.tap()
        let comment = app.buttons["comment-button"].firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 20))
        comment.tap()
        let text = app.textViews["composer-text"].firstMatch
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        text.tap()
        let words = "Live evidence from the iOS app in the simulator, sent with the server's credential."
        text.typeText(words)
        attach(app, "live-6-composer")
        app.buttons["composer-send"].firstMatch.tap()
        // the list is lazy: the new comment is below the fold.
        let posted = app.staticTexts[words].firstMatch
        for _ in 0 ..< 6 where !posted.exists {
            app.swipeUp()
        }
        XCTAssertTrue(posted.waitForExistence(timeout: 30), "the comment is shown")
        attach(app, "live-7-commented")
    }

    private func launch(_ key: String, name: String) throws -> XCUIApplication {
        guard let spec = ProcessInfo.processInfo.environment[key] else {
            throw XCTSkip("set TEST_RUNNER_\(key) to url,token")
        }
        let parts = spec.split(separator: ",", maxSplits: 1).map(String.init)
        let app = XCUIApplication()
        // the fragment names the machine on screen.
        app.launchEnvironment = ["EV_URL": "\(parts[0])#\(name)", "EV_TOKEN": parts.count > 1 ? parts[1] : ""]
        app.launch()
        return app
    }

    /// From the new session page the app opens on, back to the library and
    /// into a repository's page.
    private func open(_ app: XCUIApplication, repository: String) {
        let row = app.buttons["github-repo-\(repository)"].firstMatch
        for _ in 0 ..< 3 where !row.exists {
            let back = app.navigationBars.buttons.element(boundBy: 0)
            if back.waitForExistence(timeout: 5) {
                back.tap()
            }
        }
        XCTAssertTrue(row.waitForExistence(timeout: 20), "the library lists the repository")
        attach(app, "\(repository)-library")
        row.tap()
        XCTAssertTrue(app.buttons["github-pulls"].firstMatch.waitForExistence(timeout: 10))
    }

    private func logLine(_ app: XCUIApplication, _ text: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func attach(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
