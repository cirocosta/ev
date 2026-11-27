import XCTest

extension GitHubTests {
    func testDenseThreadShowsItsBoundedLatestReply() throws {
        try checkDenseThread()
    }

    func testDenseThreadShowsItsBoundedLatestReplyAtLargestType() throws {
        try checkDenseThread(size: "UICTContentSizeCategoryAccessibilityXXXL")
    }

    private func checkDenseThread(size: String? = nil) throws {
        guard let path = ProcessInfo.processInfo.environment["EV_GITHUB_DENSE_REVIEW_GATE"] else {
            throw XCTSkip("set TEST_RUNNER_EV_GITHUB_DENSE_REVIEW_GATE to the fixture's --dense-review path")
        }
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
        let app = try launch("EV_GITHUB_DENSE_REVIEW", name: "dense review fixture", size: size)
        open(app, repository: "app")
        app.buttons["github-pulls"].tap()
        app.buttons["item-42"].tap()
        let changes = app.buttons["changes-row"]
        XCTAssertTrue(changes.waitForExistence(timeout: 10))
        let gate = URL(fileURLWithPath: path)
        try Data().write(to: gate, options: .withoutOverwriting)
        addTeardownBlock { try FileManager.default.removeItem(at: gate) }
        changes.tap()
        let heading = NSPredicate(format: "label BEGINSWITH 'Code-heavy latest reply.'")
        let latest = app.staticTexts.matching(heading).firstMatch
        XCTAssertTrue(latest.waitForExistence(timeout: 10))
        XCTAssertLessThanOrEqual(latest.label.utf8.count, 1024)
        XCTAssertTrue(app.staticTexts["Is this import still used?"].exists)
        XCTAssertTrue(app.staticTexts["1 earlier reply"].exists)
        keep(size == nil ? "dense-thread-default" : "dense-thread-largest", of: app)

        let reply = app.buttons["reply-to-thread-71"]
        XCTAssertTrue(reply.exists)
        for _ in 0 ..< 3 where !reply.isHittable {
            app.scrollViews.firstMatch.swipeUp(velocity: .slow)
        }
        if size != nil {
            keep("dense-thread-largest-reply", of: app)
        }
        XCTAssertTrue(reply.isHittable)
        XCTAssertGreaterThanOrEqual(reply.frame.height, 44)
    }
}
