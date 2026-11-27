import XCTest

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

    func testHeldIssueLabelSettlesBeforeAnotherApply() throws {
        guard let gate = ProcessInfo.processInfo.environment["EV_GITHUB_LABEL_WRITE_GATE"] else {
            throw XCTSkip("set TEST_RUNNER_EV_GITHUB_LABEL_WRITE_GATE for the held label fixture")
        }
        continueAfterFailure = false
        let signal = URL(fileURLWithPath: gate)
        let requested = URL(fileURLWithPath: gate + ".requested")
        defer { try? Data().write(to: signal) }
        let app = try launch("EV_GITHUB_LABEL_HELD", name: "held labels")
        openLabelIssue(app)
        app.buttons["edit-issue-labels"].tap()
        let bug = app.buttons["github-label-bug"]
        let apply = app.buttons["confirm-github-labels"]
        XCTAssertTrue(bug.waitForExistence(timeout: 10))
        bug.tap()
        apply.tap()
        let waiting = NSPredicate { _, _ in FileManager.default.fileExists(atPath: requested.path) }
        XCTAssertEqual(
            XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: waiting, object: nil)], timeout: 8),
            .completed
        )
        app.buttons["Close"].firstMatch.tap()
        app.buttons["item-actions"].tap()
        app.buttons["edit-issue-labels"].tap()
        XCTAssertFalse(apply.exists, "the saved operation is still awaiting its receipt")
        try Data().write(to: signal)
        XCTAssertTrue(bug.waitForExistence(timeout: 10))
        XCTAssertTrue(bug.isSelected)
        XCTAssertEqual(try String(contentsOf: requested, encoding: .utf8), "requested\n")
        keep("reconciled-held-issue-label")
    }

    func testOlderOwnerHidesLabelActions() throws {
        continueAfterFailure = false
        let app = try launch("EV_GITHUB_LEGACY", name: "older owner")
        open(app, repository: "app")
        app.buttons["github-new-pull"].tap()
        XCTAssertTrue(app.textFields["composer-head"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["choose-pull-labels"].exists)
        keep("older-owner-without-label-selection")
        app.buttons["Close"].firstMatch.tap()
        openLabelIssue(app)
        XCTAssertFalse(app.buttons["edit-issue-labels"].exists)
        keep("older-issue-without-label-action")
    }

    private func openLabelIssue(_ app: XCUIApplication) {
        if !app.buttons["github-issues"].exists {
            open(app, repository: "app")
        }
        app.buttons["github-issues"].tap()
        app.buttons["item-7"].tap()
        let actions = app.buttons["item-actions"]
        XCTAssertTrue(actions.waitForExistence(timeout: 10))
        actions.tap()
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
        app.terminate()
        app.launch()
        open(app, repository: "app")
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
