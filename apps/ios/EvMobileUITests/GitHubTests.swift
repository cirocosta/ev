import XCTest

/// Drives the GitHub pages against ev servers whose github.json the tester
/// set up. Each test skips without its server:
///
/// - `EV_GITHUB_FIXTURE`: `url,token` of a server on
///   scripts/github-fixture.py, started with `--slow 4 --lag 8 --drop`.
///   Fixture evidence.
/// - `EV_GITHUB_LABEL_FIXTURE`: `url,token` of a label-capable server on
///   scripts/github-fixture.py with `--reject-pull-labels-once`.
/// - `EV_GITHUB_COUNTS_GATE`: path passed to the fixture's `--hold-counts`.
/// - `EV_GITHUB_LEGACY`: `url,token` of a disposable older API 9 server
///   with its own GitHub fixture and with repository views and uploads absent.
/// - `EV_GITHUB_LIVE`: `url,token` of a server configured for
///   cirocosta/ev. Its tests read, and one comments on the evidence issue
///   `EV_GITHUB_ISSUE`; live evidence.
///
/// Pass them with the `TEST_RUNNER_` prefix. Screenshots are attached.
@MainActor
final class GitHubTests: XCTestCase {
    func testCreatingADraftPullRequestRestoresBranchEditsAndOpensTheReceipt() throws {
        XCUIDevice.shared.orientation = .portrait
        let app = try launch("EV_GITHUB_FIXTURE", name: "fixture")
        open(app, repository: "app")
        let new = app.buttons["github-new-pull"]
        new.tap()
        let head = app.textFields["composer-head"]
        let base = app.textFields["composer-base"]
        let title = app.textFields["composer-title"]
        XCTAssertTrue(head.waitForExistence(timeout: 5))
        head.tap()
        head.typeText("ios/simulator")
        let oldBase = base.value as? String ?? ""
        base.tap()
        if oldBase == "main" {
            base.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: oldBase.count))
        }
        base.typeText("release")
        title.tap()
        title.typeText("Verify native PR creation")
        app.buttons["Close"].firstMatch.tap()

        new.tap()
        XCTAssertEqual(head.value as? String, "ios/simulator")
        XCTAssertEqual(base.value as? String, "release")
        XCTAssertEqual(title.value as? String, "Verify native PR creation")
        let create = app.buttons["composer-send"]
        XCTAssertEqual(create.label, "Create Draft")
        keep("native-pull-draft", of: app)
        title.tap()
        create.tap()
        XCTAssertTrue(app.buttons["start-session"].firstMatch.waitForExistence(timeout: 20))
        XCTAssertEqual(app.staticTexts["github-item-title"].label, "Verify native PR creation")
        XCTAssertTrue(app.staticTexts["fixture:ios/simulator into release"].exists)
        keep("native-pull-receipt", of: app)
    }

    func testIssueTitleAndDescriptionShareAReadingColumn() throws {
        XCUIDevice.shared.orientation = .portrait
        let app = try launch("EV_GITHUB_FIXTURE", name: "fixture")
        open(app, repository: "app")
        app.buttons["github-issues"].firstMatch.tap()
        let issue = app.buttons["item-7"].firstMatch
        XCTAssertTrue(issue.waitForExistence(timeout: 15))
        issue.tap()
        let title = app.staticTexts["github-item-title"]
        let description = app.otherElements["github-description-block-0"]
        XCTAssertTrue(description.waitForExistence(timeout: 15))
        keep("issue-reading-column", of: app)
        XCTAssertFalse(description.frame.isEmpty)
        XCTAssertEqual(title.frame.minX, description.frame.minX, accuracy: 2)
        let metadata = app.staticTexts["by maria"]
        XCTAssertTrue(metadata.exists)
        XCTAssertLessThanOrEqual(description.frame.minY - metadata.frame.maxY, 36)

        assertLastCommentClearsToolbar(in: app)
    }

    /// lint failed; the job page shows the latest attempt's log. Attempt 1,
    /// whose log the fixture answers four seconds late, is chosen, then the
    /// rerun again at once: when attempt 1's answer lands, attempt 2 stays.
    func testFailedLintLeadsToTheAttemptsLog() throws {
        let app = try launch("EV_GITHUB_FIXTURE", name: "fixture")
        open(app, repository: "app")
        keep("fixture-1-repository", of: app)
        app.buttons["github-pulls"].firstMatch.tap()
        let pull = app.buttons["item-42"].firstMatch
        XCTAssertTrue(pull.waitForExistence(timeout: 15))
        keep("fixture-2-pull-requests", of: app)
        pull.tap()
        let checks = app.buttons["checks-row"].firstMatch
        XCTAssertTrue(checks.waitForExistence(timeout: 15))
        XCTAssertGreaterThanOrEqual(checks.frame.height, 44)
        keep("fixture-3-pull-request", of: app)
        checks.tap()
        let summary = app.staticTexts["checks-summary"].firstMatch
        XCTAssertTrue(summary.waitForExistence(timeout: 15))
        XCTAssertEqual(summary.label, "lint failed")
        keep("fixture-4-checks", of: app)
        app.buttons["check-lint"].firstMatch.tap()
        XCTAssertTrue(logLine(app, "attempt 2:").waitForExistence(timeout: 15), "the latest attempt's log")
        keep("fixture-5-job-attempt-2", of: app)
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
        keep("fixture-6-after-late-attempt-1", of: app)
        // choosing attempt 1 on purpose shows it, labeled as attempt 1.
        picker.buttons["Attempt 1"].tap()
        XCTAssertTrue(logLine(app, "attempt 1:").waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["job-conclusion"].firstMatch.label.hasPrefix("Attempt 1"))
        keep("fixture-7-job-attempt-1", of: app)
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
        keep("fixture-8-issues", of: app)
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
        keep("fixture-9-outcome-unknown", of: app)
        Thread.sleep(forTimeInterval: 9)
        app.buttons["check-again"].firstMatch.tap()
        let posted = app.staticTexts["Removing the import fixes it."].firstMatch
        XCTAssertTrue(posted.waitForExistence(timeout: 20), "found once listed, and shown once")
        keep("fixture-10-found", of: app)
    }

    func testIssueOpensAnEditablePlanDraft() throws {
        let app = try launch("EV_GITHUB_FIXTURE", name: "fixture")
        let computer = app.descendants(matching: .any)["computer-assigned"].firstMatch
        XCTAssertTrue(computer.waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["computer-assigned"].exists)
        XCTAssertFalse(app.buttons["Least busy"].exists)
        open(app, repository: "app")
        app.buttons["github-issues"].firstMatch.tap()
        let issue = app.buttons["item-7"].firstMatch
        XCTAssertTrue(issue.waitForExistence(timeout: 15))
        issue.tap()
        let actions = app.buttons["item-actions"].firstMatch
        XCTAssertTrue(actions.waitForExistence(timeout: 15))
        actions.tap()
        let plan = app.buttons["plan-issue-fix"].firstMatch
        XCTAssertTrue(plan.waitForExistence(timeout: 5))
        plan.tap()
        let draft = app.descendants(matching: .any)["composer"].firstMatch
        XCTAssertTrue(draft.waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["app · main"].firstMatch.exists)
        XCTAssertEqual(draft.value as? String, "Plan how to address https://github.com/fixture/app/issues/7.")
        XCTAssertTrue(app.staticTexts["What are we planning for?"].exists)
        XCTAssertTrue(app.descendants(matching: .any)["issue-inputs"].firstMatch.exists)
        XCTAssertTrue(app.buttons["Start"].firstMatch.isEnabled)
        draft.tap()
        draft.typeText(" Include a test.")
        XCTAssertTrue((draft.value as? String)?.contains("Include a test.") == true)
        keep("fixture-issue-plan-draft", of: app)
    }

    func testRepositoryCountsAndPlanningTwoIssues() throws {
        let app = try launch("EV_GITHUB_FIXTURE", name: "fixture")
        open(app, repository: "app")
        let issues = app.buttons["github-issues"].firstMatch
        let pulls = app.buttons["github-pulls"].firstMatch
        let number = NSPredicate { _, _ in
            issues.label.contains("1 open") && pulls.label.contains("2 open")
        }
        XCTAssertEqual(XCTWaiter.wait(for: [expectation(for: number, evaluatedWith: nil)], timeout: 10), .completed)
        keep("repository-open-counts", of: app)
        try planTwoIssues(in: app)
    }

    func testSlashCommandsKeepTheKeyboardAndComposerInPlace() throws {
        let app = try launch("EV_GITHUB_FIXTURE", name: "fixture")
        let field = app.descendants(matching: .any)["composer"].firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 10))
        field.tap()
        let keyboard = app.keyboards.firstMatch
        XCTAssertTrue(keyboard.waitForExistence(timeout: 5))
        let composerFrame = field.frame
        let keyboardFrame = keyboard.frame
        for (command, heading) in [("/plan", "What are we planning for?"), ("/goal", "What are we achieving?")] {
            field.typeText(command)
            XCTAssertTrue(app.staticTexts[heading].waitForExistence(timeout: 5))
            XCTAssertFalse((field.value as? String ?? "").contains(command))
            XCTAssertTrue(keyboard.exists)
            XCTAssertEqual(field.frame.minY, composerFrame.minY, accuracy: 1)
            XCTAssertEqual(field.frame.height, composerFrame.height, accuracy: 1)
            XCTAssertEqual(keyboard.frame.minY, keyboardFrame.minY, accuracy: 1)
            keep("composer-\(command.dropFirst())")
        }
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
        keep("live-1-issues", of: app)
        if let number = env["EV_GITHUB_ISSUE"] {
            let row = app.buttons["item-\(number)"].firstMatch
            XCTAssertTrue(row.waitForExistence(timeout: 10))
            row.tap()
            XCTAssertTrue(app.buttons["comment-button"].firstMatch.waitForExistence(timeout: 20))
            keep("live-2-evidence-issue", of: app)
            // the comments below the description.
            app.swipeUp()
            app.swipeUp()
            keep("live-2b-evidence-comments", of: app)
            app.navigationBars.buttons.element(boundBy: 0).tap()
        }
        app.navigationBars.buttons.element(boundBy: 0).tap()
        app.buttons["github-pulls"].firstMatch.tap()
        let pull = app.buttons["item-\(env["EV_GITHUB_PULL"] ?? "1422")"].firstMatch
        XCTAssertTrue(pull.waitForExistence(timeout: 20))
        keep("live-3-pull-requests", of: app)
        pull.tap()
        let start = app.buttons["start-session"].firstMatch
        XCTAssertTrue(start.waitForExistence(timeout: 30))
        keep("live-4-pull-request", of: app)
        start.tap()
        XCTAssertTrue(
            app.buttons.matching(NSPredicate(format: "label CONTAINS 'cirocosta/ev#'")).firstMatch
                .waitForExistence(timeout: 10),
            "the pull request is the new session's input"
        )
        keep("live-5-new-session-from-pull", of: app)
    }

    /// The open pull requests of the real repository (#1514). With
    /// `EV_GITHUB_WARM=1` the server enables the warm list and the
    /// page says when GitHub was last checked; with `0`, the server
    /// disables warming and the plain list loads without that line. Read only.
    func testLiveWarmPullRequests() throws {
        guard let warm = ProcessInfo.processInfo.environment["EV_GITHUB_WARM"].map({ $0 == "1" }) else {
            throw XCTSkip("set TEST_RUNNER_EV_GITHUB_WARM to 1 or 0")
        }
        XCUIDevice.shared.orientation = .portrait
        let app = try launch("EV_GITHUB_LIVE", name: warm ? "warm" : "plain")
        open(app, repository: "ev")
        app.buttons["github-pulls"].firstMatch.tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'item-'")).firstMatch
            .waitForExistence(timeout: 20))
        let badge = app.descendants(matching: .any)["warm-freshness"]
        XCTAssertEqual(badge.waitForExistence(timeout: 5), warm)
        keep("live-warm-pulls-\(warm ? "warm" : "plain")", of: app)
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
        keep("live-6-composer", of: app)
        app.buttons["composer-send"].firstMatch.tap()
        // the list is lazy: the new comment is below the fold.
        let posted = app.staticTexts[words].firstMatch
        for _ in 0 ..< 6 where !posted.exists {
            app.swipeUp()
        }
        XCTAssertTrue(posted.waitForExistence(timeout: 30), "the comment is shown")
        keep("live-7-commented", of: app)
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
    private func open(_ app: XCUIApplication, repository: String, machine: String? = nil) {
        let rows = app.buttons.matching(identifier: "github-repo-\(repository)")
        let row = if let machine {
            rows.matching(NSPredicate(format: "label CONTAINS %@", machine)).firstMatch
        } else {
            rows.firstMatch
        }
        for _ in 0 ..< 3 where !row.exists {
            let back = app.navigationBars.buttons.element(boundBy: 0)
            if back.waitForExistence(timeout: 5) {
                back.tap()
            }
        }
        XCTAssertTrue(row.waitForExistence(timeout: 20), "the library lists the repository")
        keep("\(repository)-library", of: app)
        row.tap()
        XCTAssertTrue(app.buttons["github-pulls"].firstMatch.waitForExistence(timeout: 10))
    }

    private func logLine(_ app: XCUIApplication, _ text: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }
}

extension GitHubTests {
    func testRepositoryCapabilitiesFollowTheirPairedOwner() throws {
        let env = ProcessInfo.processInfo.environment
        guard let legacy = env["EV_GITHUB_LEGACY"], let current = env["EV_GITHUB_FIXTURE"],
              let gate = env["EV_GITHUB_COUNTS_GATE"]
        else {
            throw XCTSkip("set TEST_RUNNER_EV_GITHUB_LEGACY, TEST_RUNNER_EV_GITHUB_FIXTURE and the counts gate")
        }
        let old = legacy.split(separator: ",", maxSplits: 1)
        let new = current.split(separator: ",", maxSplits: 1)
        guard old.count == 2, new.count == 2 else {
            throw XCTSkip("use url,token for each disposable fixture")
        }
        let files = FileManager.default
        let release = URL(fileURLWithPath: gate)
        XCTAssertFalse(files.fileExists(atPath: gate), "use a fresh counts gate")
        XCTAssertFalse(files.fileExists(atPath: gate + ".requested"), "use a fresh fixture")
        defer { try? Data().write(to: release, options: .atomic) }

        let app = XCUIApplication()
        app.launchEnvironment = [
            "EV_URL": "\(old[0])#Legacy,\(new[0])#Current",
            "EV_TOKEN": "\(old[1]),\(new[1])",
        ]
        app.launch()
        open(app, repository: "app", machine: "Legacy")
        app.buttons["github-issues"].firstMatch.tap()
        let issue = app.buttons["item-7"].firstMatch
        XCTAssertTrue(issue.waitForExistence(timeout: 10))
        issue.tap()
        try postLegacyComment(in: app)

        open(app, repository: "app", machine: "Current")
        let requested = NSPredicate { _, _ in files.fileExists(atPath: gate + ".requested") }
        XCTAssertEqual(XCTWaiter.wait(for: [expectation(for: requested, evaluatedWith: nil)], timeout: 5), .completed)
        app.buttons["github-new-pull"].firstMatch.tap()
        let base = app.textFields["composer-base"]
        let branchKnown = NSPredicate { _, _ in base.value as? String == "main" }
        XCTAssertEqual(XCTWaiter.wait(for: [expectation(for: branchKnown, evaluatedWith: nil)], timeout: 5), .completed)
        XCTAssertTrue(app.buttons["github-upload-photo"].firstMatch.exists)
        keep("current-owner-photo-picker")
        app.buttons["Close"].firstMatch.tap()
        try planTwoIssues(in: app)
        XCTAssertFalse(files.fileExists(atPath: gate + ".expired"), "the fixture is still holding the counts response")
    }

    private func postLegacyComment(in app: XCUIApplication) throws {
        let comment = app.buttons["comment-button"].firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 10))
        comment.tap()
        let text = app.textViews["composer-text"].firstMatch
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["github-upload-photo"].firstMatch.exists)
        let words = "Legacy owner text comment \(UUID().uuidString)"
        text.tap()
        text.typeText(words)
        app.buttons["composer-send"].firstMatch.tap()
        XCTAssertTrue(text.waitForNonExistence(timeout: 10))
        let posted = app.staticTexts[words].firstMatch
        for _ in 0 ..< 6 where !posted.exists {
            app.swipeUp()
        }
        XCTAssertTrue(posted.waitForExistence(timeout: 10))
    }

    func testPlanningTwoIssuesWhileOpenCountsWait() throws {
        guard let path = ProcessInfo.processInfo.environment["EV_GITHUB_COUNTS_GATE"] else {
            throw XCTSkip("set TEST_RUNNER_EV_GITHUB_COUNTS_GATE for the held-counts fixture")
        }
        let gate = URL(fileURLWithPath: path)
        let requested = URL(fileURLWithPath: path + ".requested")
        let files = FileManager.default
        XCTAssertFalse(files.fileExists(atPath: path), "use a fresh gate")
        XCTAssertFalse(files.fileExists(atPath: requested.path), "use a fresh fixture")
        defer { try? Data().write(to: gate, options: .atomic) }

        let app = try launch("EV_GITHUB_FIXTURE", name: "held-counts")
        open(app, repository: "app")
        let appeared = NSPredicate { _, _ in files.fileExists(atPath: requested.path) }
        XCTAssertEqual(XCTWaiter.wait(for: [expectation(for: appeared, evaluatedWith: nil)], timeout: 5), .completed)
        try planTwoIssues(in: app)
        XCTAssertFalse(files.fileExists(atPath: path))
        XCTAssertFalse(files.fileExists(atPath: path + ".expired"), "the fixture is still holding the counts response")
    }

    private func planTwoIssues(in app: XCUIApplication) throws {
        app.buttons["github-issues"].firstMatch.tap()
        XCTAssertTrue(app.buttons["item-7"].firstMatch.waitForExistence(timeout: 10))
        app.buttons["state-filter"].firstMatch.tap()
        app.buttons["All"].firstMatch.tap()
        let select = app.buttons["select-github-issues"].firstMatch
        XCTAssertTrue(select.waitForExistence(timeout: 10))
        select.tap()
        app.buttons["item-7"].firstMatch.tap()
        app.buttons["item-5"].firstMatch.tap()
        keep("selected-issues", of: app)
        app.buttons["plan-selected-issues"].firstMatch.tap()
        let draft = app.descendants(matching: .any)["composer"].firstMatch
        XCTAssertTrue(draft.waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["app · main"].firstMatch.exists)
        let text = try XCTUnwrap(draft.value as? String)
        XCTAssertTrue(text.hasPrefix("Plan how to address the selected issues:"))
        XCTAssertTrue(app.staticTexts["What are we planning for?"].exists)
        XCTAssertTrue(text.contains("https://github.com/fixture/app/issues/5"))
        XCTAssertTrue(text.contains("https://github.com/fixture/app/issues/7"))
        XCTAssertTrue(app.descendants(matching: .any)["issue-inputs"].firstMatch.exists)
        keep("plan-two-issues", of: app)
    }
}

@MainActor
private func assertLastCommentClearsToolbar(in app: XCUIApplication) {
    let comment = app.otherElements["comment-8001"]
    let toolbar = app.buttons["comment-button"].firstMatch
    for _ in 0 ..< 4 where !comment.exists || comment.frame.maxY > toolbar.frame.minY {
        app.swipeUp()
    }
    XCTAssertTrue(comment.exists)
    XCTAssertFalse(comment.frame.isEmpty)
    XCTAssertLessThanOrEqual(comment.frame.maxY, toolbar.frame.minY, "The last comment clears the toolbar")
}

extension GitHubTests {
    func testIssueLabelsCanBeAddedAndTheLastOneRemoved() throws {
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
        let app = try launch("EV_GITHUB_LABEL_FIXTURE", name: "labels")
        open(app, repository: "app")
        app.buttons["github-issues"].tap()
        app.buttons["item-7"].tap()
        let labels = app.staticTexts["github-item-labels"]
        let apply = app.buttons["confirm-github-labels"]
        let bug = app.buttons["github-label-bug"]

        app.buttons["item-actions"].tap()
        app.buttons["edit-issue-labels"].tap()
        XCTAssertTrue(bug.waitForExistence(timeout: 10))
        XCTAssertFalse(bug.isSelected)
        bug.tap()
        XCTAssertTrue(bug.isSelected)
        keep("issue-label-picker")
        apply.tap()
        XCTAssertTrue(labels.waitForExistence(timeout: 10))
        XCTAssertTrue(labels.label.contains("bug"))

        app.buttons["item-actions"].tap()
        app.buttons["edit-issue-labels"].tap()
        XCTAssertTrue(bug.waitForExistence(timeout: 10))
        XCTAssertTrue(bug.isSelected)
        bug.tap()
        apply.tap()
        XCTAssertTrue(labels.waitForNonExistence(timeout: 10))
    }

    func testLabeledPullKeepsItsNumberAndRepairsOnlyTheMissingLabel() throws {
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
        let app = try launch("EV_GITHUB_LABEL_FIXTURE", name: "labels")
        open(app, repository: "app")
        let new = app.buttons["github-new-pull"]
        new.tap()
        let choose = app.buttons["choose-pull-labels"]
        XCTAssertTrue(choose.waitForExistence(timeout: 10))
        choose.tap()
        let docs = app.buttons["github-label-documentation"]
        XCTAssertTrue(docs.waitForExistence(timeout: 10))
        docs.tap()
        app.buttons["confirm-github-labels"].tap()
        XCTAssertTrue(app.staticTexts["1 selected"].waitForExistence(timeout: 5))
        keep("new-pull-labels")
        let head = app.textFields["composer-head"]
        head.tap()
        head.typeText("ios/label-test")
        let title = app.textFields["composer-title"]
        title.tap()
        title.typeText("Verify label recovery")
        app.buttons["composer-send"].tap()

        let review = app.buttons["Review Labels"]
        XCTAssertTrue(review.waitForExistence(timeout: 20))
        XCTAssertFalse(app.buttons["composer-send"].exists)
        keep("created-pull-with-pending-labels")
        app.buttons["Close"].firstMatch.tap()
        new.tap()
        XCTAssertTrue(review.waitForExistence(timeout: 10))
        review.tap()
        XCTAssertTrue(docs.waitForExistence(timeout: 10))
        XCTAssertTrue(docs.isSelected)
        XCTAssertFalse(app.buttons["github-label-bug"].exists)
        app.buttons["confirm-github-labels"].tap()
        XCTAssertTrue(app.staticTexts["github-item-title"].waitForExistence(timeout: 20))
        XCTAssertEqual(app.staticTexts["github-item-title"].label, "Verify label recovery")
        XCTAssertTrue(app.staticTexts["github-item-labels"].label.contains("documentation"))
        keep("labeled-pull-receipt")
    }
}
