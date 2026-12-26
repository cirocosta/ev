import XCTest

extension GalleryTests {
    func testRemovingTheSecondDraftPhotoKeepsTheFirstAndTheText() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-draft-photos")
        let photos = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'github-draft-photo-'"))
        let first = photos.firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 5))
        XCTAssertEqual(photos.count, 2)
        let keptID = first.identifier
        let discardedID = photos.element(boundBy: 1).identifier
        app.buttons[discardedID].tap()
        XCTAssertTrue(app.buttons[discardedID].waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons[keptID].exists)
        XCTAssertEqual(photos.count, 1)
        XCTAssertEqual(app.textViews["composer-text"].value as? String, "The updated layout is ready for review.")
    }

    func testDraftPhotoControlsAreVisibleAtLargestTextSize() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-draft-photos", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let buttons = app.buttons.matching(NSPredicate(format: "identifier BEGINSWITH 'github-draft-photo-'"))
        XCTAssertTrue(buttons.firstMatch.waitForExistence(timeout: 5))
        XCTAssertEqual(buttons.count, 2)
        for button in buttons.allElementsBoundByIndex {
            XCTAssertTrue(button.isHittable)
            XCTAssertGreaterThanOrEqual(min(button.frame.width, button.frame.height), 43.5)
        }
        keep("github-draft-photos-accessibility-controls")
    }

    func testGitHubIssueReferenceOpensTheRightURL() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-issue-reading")
        let reference = app.links["#17"]
        guard reference.waitForExistence(timeout: 5) else {
            return XCTFail("No issue link in the description: \(app.debugDescription)")
        }
        reference.tap()
        let opened = app.staticTexts["gallery-opened-url"]
        XCTAssertTrue(opened.waitForExistence(timeout: 5))
        XCTAssertEqual(opened.label, "https://github.com/acme/checkout/issues/17")
    }

    func testGitHubDiscussionJumpReachesTheFirstComment() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-issue-reading", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let comment = app.otherElements["comment-38"]
        XCTAssertFalse(comment.exists && comment.isHittable)
        app.buttons["item-actions"].tap()
        app.buttons["jump-to-discussion"].tap()
        XCTAssertTrue(comment.waitForExistence(timeout: 5))
        XCTAssertTrue(comment.isHittable)
    }

    func testGitHubDisclosureOpensAndClosesAtLargestTextSize() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-issue-reading", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let disclosure = app.buttons["Verification details"]
        let list = app.collectionViews.firstMatch
        for _ in 0 ..< 8 where !disclosure.exists || !disclosure.isHittable {
            list.swipeUp()
        }
        XCTAssertTrue(disclosure.exists && disclosure.isHittable)
        let body = app.staticTexts["The retry preserves the receipt number."]
        XCTAssertFalse(body.exists)
        keep("github-disclosure-closed-accessibility", of: app)
        disclosure.tap()
        XCTAssertTrue(body.waitForExistence(timeout: 5))
        keep("github-disclosure-open-accessibility", of: app)
        let checked = app.images["Checked"]
        for _ in 0 ..< 5 where !checked.exists || !checked.isHittable {
            list.swipeUp(velocity: .slow)
        }
        XCTAssertTrue(checked.exists && checked.isHittable)
        for _ in 0 ..< 5 where !disclosure.exists || !disclosure.isHittable {
            list.swipeDown(velocity: .slow)
        }
        XCTAssertTrue(disclosure.exists && disclosure.isHittable)
        disclosure.tap()
        XCTAssertTrue(body.waitForNonExistence(timeout: 5))
    }

    func testGitHubOpenDisclosureInCommentShowsItsMarkdown() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-issue-reading")
        app.buttons["item-actions"].tap()
        app.buttons["jump-to-discussion"].tap()
        let comment = app.otherElements["comment-38"]
        XCTAssertTrue(comment.waitForExistence(timeout: 5))
        let summary = app.buttons["Staging notes"]
        XCTAssertTrue(summary.waitForExistence(timeout: 5))
        XCTAssertTrue(summary.isHittable)
        XCTAssertFalse(comment.buttons["Staging notes"].exists)
        XCTAssertTrue(app.staticTexts["The staging run reached the retry screen."].waitForExistence(timeout: 5))
        keep("github-disclosure-open-comment", of: app)
    }

    /// A comment's disclosure is its own List row: at the largest text
    /// size it stays a full-size target below its comment's header, and
    /// a review's section with the same summary stays closed.
    func testGitHubCommentDisclosureAtLargestTextSize() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-disclosure-refresh", size: "UICTContentSizeCategoryAccessibilityXXXL")
        app.buttons["item-actions"].tap()
        app.buttons["jump-to-discussion"].tap()
        let list = app.collectionViews.firstMatch
        let header = app.otherElements["comment-38"]
        let disclosure = app.otherElements["comment-38-body-1-0"].buttons.firstMatch
        for _ in 0 ..< 8 where !disclosure.exists || !disclosure.isHittable {
            list.swipeUp(velocity: .slow)
        }
        XCTAssertTrue(disclosure.exists && disclosure.isHittable)
        XCTAssertGreaterThanOrEqual(disclosure.frame.height, 44)
        if header.exists {
            XCTAssertGreaterThanOrEqual(disclosure.frame.minY, header.frame.maxY)
        }
        keep("github-comment-disclosure-closed-accessibility", of: app)
        disclosure.tap()
        XCTAssertEqual(disclosure.value as? String, "Expanded")
        // the opened section's rows follow its button and List builds only
        // the visible ones.
        let pending = app.staticTexts["The release note is pending."]
        for _ in 0 ..< 4 where !pending.waitForExistence(timeout: 2) {
            list.swipeUp(velocity: .slow)
        }
        XCTAssertTrue(pending.exists)
        keep("github-comment-disclosure-open-accessibility", of: app)
        // the review's same-named section stays closed and separate.
        let review = app.otherElements["review-38-body-1-0"].buttons.firstMatch
        for _ in 0 ..< 8 where !review.exists {
            list.swipeDown(velocity: .slow)
        }
        XCTAssertTrue(review.exists)
        XCTAssertEqual(review.value as? String, "Collapsed")
    }

    func testGitHubDisclosureKeepsItsExpansionAcrossTheSameCommentRefresh() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-disclosure-refresh")
        let original = app.otherElements["comment-38"]
        let disclosure = app.otherElements["comment-38-body-1-0"].buttons.firstMatch
        let pending = app.staticTexts["The release note is pending."]
        let ready = app.staticTexts["The release note is ready."]
        let receipt = app.staticTexts["The original receipt is retained."]
        let refresh = app.buttons["Refresh Issue"]

        XCTAssertTrue(disclosure.waitForExistence(timeout: 5))
        XCTAssertFalse(pending.exists)
        keep("github-disclosure-closed-default", of: app)
        XCTAssertTrue(disclosure.isHittable)
        XCTAssertFalse(original.buttons["Release details"].exists)
        XCTAssertGreaterThanOrEqual(disclosure.frame.minY, original.frame.maxY)
        disclosure.tap()
        XCTAssertTrue(pending.waitForExistence(timeout: 5))
        let review = app.otherElements["review-38-body-1-0"].buttons.firstMatch
        XCTAssertTrue(review.exists)
        XCTAssertEqual(review.value as? String, "Collapsed")
        XCTAssertFalse(app.staticTexts["Review-only note."].exists)
        checkEditStartsFromTheShownComment(original, in: app)
        keep("github-disclosure-open-default", of: app)
        let nested = app.buttons["Receipt details"]
        XCTAssertEqual(nested.value as? String, "Collapsed")
        guard tapClearOfToolbar(nested, in: app) else {
            return XCTFail("Receipt details did not reach the clear viewport above the Comment toolbar")
        }
        XCTAssertFalse(disclosure.frame.intersects(nested.frame))
        XCTAssertEqual(disclosure.value as? String, "Expanded")
        XCTAssertTrue(pending.exists, "Opening the receipt should leave the release disclosure open")
        XCTAssertTrue(receipt.waitForExistence(timeout: 5))
        XCTAssertEqual(nested.value as? String, "Expanded")
        refresh.tap()
        XCTAssertTrue(ready.waitForExistence(timeout: 5))
        XCTAssertFalse(pending.exists)
        XCTAssertTrue(receipt.waitForExistence(timeout: 5))

        refresh.tap()
        XCTAssertTrue(original.waitForNonExistence(timeout: 5))
        let replacementDisclosure = app.otherElements["comment-39-body-1-0"].buttons.firstMatch
        let replacementBody = app.staticTexts["The release note is ready."]
        XCTAssertTrue(replacementDisclosure.waitForExistence(timeout: 5))
        XCTAssertFalse(replacementBody.exists)
        XCTAssertTrue(replacementDisclosure.isHittable)
        replacementDisclosure.tap()
        XCTAssertTrue(replacementBody.waitForExistence(timeout: 5))
        XCTAssertFalse(receipt.exists)
    }

    private func checkEditStartsFromTheShownComment(_ comment: XCUIElement, in app: XCUIApplication) {
        let edit = comment.buttons["Edit"]
        XCTAssertTrue(edit.isHittable)
        edit.tap()
        let editBar = app.navigationBars["Edit Comment"]
        let editor = app.textViews["composer-text"]
        XCTAssertTrue(editBar.waitForExistence(timeout: 5))
        XCTAssertTrue(editor.waitForExistence(timeout: 5))
        XCTAssertEqual(editor.value as? String, """
        <details>
        <summary>Release details</summary>

        The release note is pending.

        <details>
        <summary>Receipt details</summary>

        The original receipt is retained.

        </details>

        </details>
        """)
        editBar.buttons["Close"].tap()
        XCTAssertTrue(editBar.waitForNonExistence(timeout: 5))
        XCTAssertTrue(editor.waitForNonExistence(timeout: 5))
    }

    /// Scrolls `element` clear of the window edge and the bottom Comment
    /// button, then taps its middle; false when it never got clear.
    private func tapClearOfToolbar(_ element: XCUIElement, in app: XCUIApplication) -> Bool {
        let window = app.windows.firstMatch
        let toolbar = app.buttons["Comment"]
        func clearFrame() -> CGRect? {
            let frame = element.frame
            let bottom = toolbar.exists ? toolbar.frame.minY : window.frame.maxY
            guard element.isHittable, frame.minY >= window.frame.minY + 8, frame.maxY <= bottom - 8 else { return nil }
            return frame
        }
        for _ in 0 ..< 4 where clearFrame() == nil {
            let start = window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.72))
            let end = window.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.57))
            start.press(forDuration: 0.05, thenDragTo: end)
        }
        guard let frame = clearFrame() else { return false }
        window.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(
            dx: frame.midX - window.frame.minX, dy: frame.midY - window.frame.minY
        )).tap()
        return true
    }

    func testGitHubDescriptionDisclosureReconcilesNestedRows() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-disclosure-description-refresh")
        let release = app.buttons["Release details"]
        let nested = app.buttons["Receipt details"]
        let pending = app.staticTexts["The release note is pending."]
        let ready = app.staticTexts["The release note is ready."]
        let receipt = app.staticTexts["The original receipt is retained."]
        let refresh = app.buttons["Refresh Issue"]

        XCTAssertTrue(release.waitForExistence(timeout: 5))
        XCTAssertFalse(pending.exists)
        release.tap()
        XCTAssertTrue(receipt.waitForExistence(timeout: 5))
        XCTAssertEqual(nested.value as? String, "Expanded")
        nested.tap()
        XCTAssertTrue(receipt.waitForNonExistence(timeout: 5))
        XCTAssertTrue(pending.exists)

        refresh.tap()
        XCTAssertTrue(ready.waitForExistence(timeout: 5))
        XCTAssertEqual(release.value as? String, "Expanded")
        XCTAssertEqual(nested.value as? String, "Collapsed")
        XCTAssertFalse(receipt.exists)
        nested.tap()
        XCTAssertTrue(receipt.waitForExistence(timeout: 5))

        refresh.tap()
        XCTAssertTrue(release.waitForNonExistence(timeout: 5))
        XCTAssertFalse(receipt.exists)
        refresh.tap()
        XCTAssertTrue(release.waitForExistence(timeout: 5))
        XCTAssertEqual(release.value as? String, "Collapsed")
        XCTAssertFalse(ready.exists)
    }

    func testGitHubPullJumpReachesReviewsAndThread() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-pull-reading")
        app.buttons["item-actions"].tap()
        app.buttons["jump-to-discussion"].tap()
        XCTAssertTrue(app.staticTexts["Staging checks passed."].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Retry check 1"].waitForExistence(timeout: 5))
        keep("github-pull-reading-thread", of: app)
    }

    func testGitHubPullDiscussionAtLargestTextSize() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-pull-reading", size: "UICTContentSizeCategoryAccessibilityXXXL")
        app.buttons["item-actions"].tap()
        app.buttons["jump-to-discussion"].tap()
        XCTAssertTrue(app.staticTexts["Staging checks passed."].waitForExistence(timeout: 5))
        keep("github-pull-review-accessibility", of: app)
        let list = app.collectionViews.firstMatch
        let thread = app.staticTexts["Retry check 1"]
        for _ in 0 ..< 4 where !thread.exists || !thread.isHittable {
            list.swipeUp()
        }
        XCTAssertTrue(thread.exists && thread.isHittable)
        keep("github-pull-thread-accessibility", of: app)
    }

    func testGitHubPullThreadRefreshShowsTheChangedComment() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-pull-reading", githubRefresh: true)
        XCTAssertTrue(app.staticTexts["Keeps the order visible during retries. Fixes #24."]
            .waitForExistence(timeout: 5))
        app.buttons["Refresh Pull Request"].tap()
        app.buttons["item-actions"].tap()
        app.buttons["jump-to-discussion"].tap()
        XCTAssertTrue(app.staticTexts["Retry check revised"].waitForExistence(timeout: 5))
    }

    func testGitHubTaskStatesRemainReadableAtLargestTextSize() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-issue-reading", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let list = app.collectionViews.firstMatch
        XCTAssertTrue(list.waitForExistence(timeout: 5))
        let unchecked = app.images["Unchecked"]
        for _ in 0 ..< 5 where !unchecked.exists || !unchecked.isHittable {
            list.swipeUp()
        }
        XCTAssertTrue(app.images["Checked"].exists)
        XCTAssertTrue(unchecked.exists && unchecked.isHittable)
    }
}
