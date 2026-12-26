import XCTest

/// The component gallery, from fixtures; no server. By default each
/// section opens once and must show itself, not another section or any
/// screen at all, and the list here must be the gallery's own. The visual
/// matrix, every section in light, dark and large type with screenshots
/// kept, runs on demand (#1503): TEST_RUNNER_EV_GALLERY_VISUAL=1, and
/// TEST_RUNNER_EV_GALLERY_ONLY=a,b to capture only those sections.
@MainActor
final class GalleryTests: XCTestCase {
    static let all = [
        "tokens", "browse-rows", "tools", "tool-details", "plan", "plan-review", "agents", "linked-sessions", "voice", "thinking",
        "diff", "changes",
        "jira",
        "jira-ticket",
        "jira-retry", "jira-stale", "jira-denied", "jira-tree", "github-stale-checks", "github-stale-item",
        "github-gone", "github-draft-unsaved", "github-draft-cleanup", "archive-blocked", "archive-moved",
        "archive-legacy", "question", "question-short", "question-card", "recovered", "missed-steer", "sessions", "sessions-empty",
        "sessions-unreachable", "sessions-stale", "new-session", "composer", "composer-arriving", "github-warm",
        "github-warm-failed", "github-warm-loading", "github-warm-empty", "github-warm-spent", "github-warm-scroll",
        "github-warm-scroll-metadata",
        "github-warm-more", "github-issue-selection", "github-issue-reading", "github-pull-reading",
        "errors", "github-draft-saving", "github-draft-typing", "github-draft-photos",
    ]

    /// Opens `section` and fails unless that section, and only it, shows.
    private func open(
        _ section: String, size: String? = nil, appearance: String? = nil, githubRefresh: Bool = false
    ) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": section]
        if githubRefresh {
            app.launchEnvironment["EV_GALLERY_GITHUB_REFRESH"] = "1"
        }
        if let appearance {
            app.launchEnvironment["EV_GALLERY_APPEARANCE"] = appearance
        }
        if let size {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", size]
        }
        app.launch()
        XCTAssertTrue(
            app.otherElements["gallery-\(section)"].waitForExistence(timeout: 10), "\(section) did not show itself"
        )
        let others = app.otherElements.matching(NSPredicate(
            format: "identifier BEGINSWITH 'gallery-' AND identifier != %@", "gallery-\(section)"
        ))
        XCTAssertEqual(others.count, 0, "\(section) showed another section")
        return app
    }

    /// The whole gallery, opened once, has exactly the sections listed
    /// here: a section added there and not here fails, rather than going
    /// untested.
    func testTheListIsTheGallerysOwn() {
        // the simulator is shared: another run may have left it on its side.
        XCUIDevice.shared.orientation = .portrait
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "all"]
        app.launch()
        XCTAssertTrue(app.otherElements["gallery-tokens"].waitForExistence(timeout: 10))
        let shown = app.otherElements.matching(NSPredicate(format: "identifier BEGINSWITH 'gallery-'"))
            .allElementsBoundByIndex.map { String($0.identifier.dropFirst("gallery-".count)) }
        XCTAssertEqual(Set(shown), Set(Self.all))
        app.terminate()
    }

    func testEachSectionShowsItself() {
        XCUIDevice.shared.orientation = .portrait
        XCUIDevice.shared.appearance = .light
        for section in Self.all {
            open(section).terminate()
        }
    }

    func testNarrowToolRunLeavesRoomForTheSummaryAndFailure() {
        let app = open("tools", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let row = app.buttons["Ran 2 commands, 1 failed"].firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        XCTAssertGreaterThan(row.frame.height, 190, "the wrapped summary and separate failure line both fit")
        keep("tool-failure-narrow-large-type", of: app)
    }

    func testDiffGalleryShowsItsInlineReview() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("diff")
        XCTAssertTrue(app.staticTexts["Should this default to the error line instead?"].waitForExistence(timeout: 5))
    }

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

    /// The error line's dismiss is a full 44 point target level with the
    /// message's first line, and that target overlaps the row rather than
    /// growing it: the message starts right under its section's name.
    func testTheErrorDismissSitsBesideItsFirstLineWithoutGrowingTheRow() {
        XCUIDevice.shared.orientation = .portrait
        XCUIDevice.shared.appearance = .light
        let app = open("errors")
        let header = app.staticTexts["CANNOT CONNECT"]
        let reach = NSPredicate(format: "label CONTAINS %@", "Can't reach the server")
        let message = app.buttons.matching(reach).firstMatch
        let dismiss = app.buttons.matching(identifier: "error-dismiss").firstMatch
        XCTAssertTrue(header.exists && message.exists && dismiss.exists)
        XCTAssertGreaterThanOrEqual(dismiss.frame.width, 44)
        XCTAssertGreaterThanOrEqual(dismiss.frame.height, 44)
        // two lines: the x's centre is on the first, the upper half.
        XCTAssertGreaterThanOrEqual(dismiss.frame.midY, message.frame.minY)
        XCTAssertLessThanOrEqual(dismiss.frame.midY, message.frame.midY)
        // the section's own spacing (4 points) and no more above the words.
        XCTAssertLessThanOrEqual(message.frame.minY - header.frame.maxY, 6)
        app.terminate()
    }

    func testFileLookupShowsTheGlobAndKeepsTheRawArguments() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("tool-details")
        XCTAssertTrue(app.staticTexts["**/*.swift"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["Input"].exists)
        XCTAssertFalse(app.staticTexts["Output"].exists)
        let error = app.staticTexts["No such file or directory (os error 2)"].firstMatch
        XCTAssertTrue(error.exists)
        let raw = app.buttons["Raw Tool Details"].firstMatch
        XCTAssertTrue(raw.exists)
        raw.tap()
        app.buttons["Raw Arguments"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Raw Arguments"].waitForExistence(timeout: 5))
    }

    func testStructuredToolShowsFieldsAndKeepsRawJSON() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("tool-details")
        XCTAssertTrue(app.staticTexts["file"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["reports/summary.txt"].exists)
        XCTAssertTrue(app.staticTexts["lines"].exists)
        XCTAssertTrue(app.staticTexts["3"].exists)
        XCTAssertTrue(app.staticTexts["Three lines available."].exists)
        let json = app.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "\"file\"")).firstMatch
        XCTAssertFalse(json.exists)
        app.buttons.matching(identifier: "Raw Tool Details").element(boundBy: 1).tap()
        app.buttons["Raw Arguments"].tap()
        XCTAssertTrue(app.navigationBars["Raw Arguments"].waitForExistence(timeout: 5))
        XCTAssertTrue(json.waitForExistence(timeout: 5))
    }

    func testGoalAndSessionResultsHaveNativeLabels() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("tool-details")
        XCTAssertTrue(app.staticTexts["Working"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Confirm the Plan handoff"].exists)
        app.swipeUp()
        XCTAssertTrue(app.staticTexts["Gallery Mac"].exists)
        XCTAssertTrue(app.staticTexts["fixture-model"].exists)
        XCTAssertTrue(app.staticTexts["No active subagents"].exists)
        let json = app.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "\"active_children\""))
        XCTAssertFalse(json.firstMatch.exists)
    }

    func testLongPlanCanOpenInlineFeedbackAtAccessibilitySize() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("plan-review", size: "UICTContentSizeCategoryAccessibilityXXXL")
        app.buttons["Review Plan"].tap()
        XCTAssertTrue(app.navigationBars["Plan"].waitForExistence(timeout: 5))
        let paragraph = app.textViews.matching(NSPredicate(format: "value == %@", "Café")).firstMatch
        XCTAssertTrue(paragraph.waitForExistence(timeout: 8))
        keep("long-plan-first-viewport")
        paragraph.coordinate(withNormalizedOffset: CGVector(dx: 0.08, dy: 0.5)).tap()
        let quote = app.staticTexts["plan-comment-quote"].firstMatch
        XCTAssertTrue(quote.waitForExistence(timeout: 5))
        XCTAssertEqual(quote.label, "Café")
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        XCTAssertTrue(app.navigationBars["Plan"].exists)
        keep("long-plan-comment-keyboard")
        app.buttons["Cancel Comment"].tap()
        XCTAssertTrue(quote.waitForNonExistence(timeout: 5))
        paragraph.coordinate(withNormalizedOffset: CGVector(dx: 0.08, dy: 0.5)).doubleTap()
        let comment = app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", "Comment")).firstMatch
        XCTAssertTrue(comment.waitForExistence(timeout: 5))
        comment.tap()
        XCTAssertTrue(quote.waitForExistence(timeout: 5))
        XCTAssertEqual(quote.label, "Café")
    }

    func testPlanCommentStaysAboveTheKeyboard() {
        XCUIDevice.shared.orientation = .portrait
        XCUIDevice.shared.appearance = .light
        let app = open("plan-review")
        app.buttons["Review Plan"].tap()
        let paragraph = app.textViews.matching(NSPredicate(format: "value BEGINSWITH %@", "Check case 1.")).firstMatch
        XCTAssertTrue(paragraph.waitForExistence(timeout: 8))
        paragraph.coordinate(withNormalizedOffset: CGVector(dx: 0.12, dy: 0.5)).tap()
        let note = app.descendants(matching: .any)["plan-comment-note"].firstMatch
        XCTAssertTrue(note.waitForExistence(timeout: 5))
        let keyboard = app.keyboards.firstMatch
        let keyboardShown = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            keyboard.exists && keyboard.frame.height > 150 && keyboard.frame.intersects(app.frame)
        }, object: nil)
        guard XCTWaiter.wait(for: [keyboardShown], timeout: 5) == .completed else {
            return XCTFail("The software keyboard did not appear")
        }
        note.typeText("Include a rollback step.")
        let send = app.buttons["Send Feedback"]
        XCTAssertTrue(send.isEnabled)
        XCTAssertLessThanOrEqual(send.frame.maxY, keyboard.frame.minY)
        XCTAssertTrue(app.navigationBars["Plan"].exists)
        keep("plan-comment-standard-keyboard")
        send.tap()
        XCTAssertTrue(app.navigationBars["Plan"].waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Review Plan"].isHittable)
    }

    func testIssueSelectionSurvivesAPageRebuild() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("github-issue-selection")
        let first = app.buttons["item-11"].firstMatch
        let second = app.buttons["item-22"].firstMatch
        XCTAssertTrue(first.waitForExistence(timeout: 10))
        if !second.exists {
            app.buttons["load-more"].firstMatch.tap()
        }
        XCTAssertTrue(second.waitForExistence(timeout: 10))
        app.buttons["select-github-issues"].firstMatch.tap()
        first.tap()
        second.tap()
        app.buttons["Refresh Issue List"].tap()
        XCTAssertTrue(second.waitForNonExistence(timeout: 10), "refresh should remove the loaded page two")
        let hidden = app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", "outside loaded pages"))
            .firstMatch
        XCTAssertTrue(hidden.waitForExistence(timeout: 10))
        app.buttons["Release Page Two"].tap()
        if !second.exists, app.buttons["load-more"].firstMatch.isHittable {
            app.buttons["load-more"].firstMatch.tap()
        }
        XCTAssertTrue(second.waitForExistence(timeout: 10))
        app.buttons["plan-selected-issues"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Started issues: 11, 22"].waitForExistence(timeout: 5))
    }

    func testLinkedSessionsShowObservedGroupsAndNavigate() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("linked-sessions")
        app.buttons["Open Session Details"].tap()
        XCTAssertTrue(app.staticTexts["1 observed running"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["Waiting"].exists)
        XCTAssertTrue(app.staticTexts["Status unknown"].exists)
        let finished = app.buttons["Finished (1)"]
        XCTAssertTrue(finished.exists)
        let done = app.descendants(matching: .any)["linked-00000000000000000000000000000004"].firstMatch
        XCTAssertFalse(done.exists)
        let unavailable = app.descendants(matching: .any)["linked-00000000000000000000000000000003"].firstMatch
        XCTAssertTrue(unavailable.label.contains("Status unknown"))
        XCTAssertTrue(unavailable.label.contains("remote-machine"))
        XCTAssertFalse(app.buttons["linked-00000000000000000000000000000003"].exists)
        finished.tap()
        XCTAssertTrue(done.waitForExistence(timeout: 5))
        app.buttons["Finish running child"].tap()
        XCTAssertTrue(app.staticTexts["0 observed running"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Finished (2)"].exists)
        let reachable = app.buttons["linked-00000000000000000000000000000002"]
        XCTAssertTrue(reachable.waitForExistence(timeout: 10))
        XCTAssertTrue(reachable.label.contains("Check replay behavior"))
        XCTAssertTrue(reachable.label.contains("Waiting for answer"))
        reachable.tap()
        XCTAssertTrue(app.staticTexts["Opened child 2"].waitForExistence(timeout: 5))
    }

    func testLinkedSessionsAtLargestType() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("linked-sessions", size: "UICTContentSizeCategoryAccessibilityXXXL", appearance: "light")
        app.buttons["Open Session Details"].tap()
        let sheet = app.scrollViews.firstMatch
        XCTAssertTrue(sheet.waitForExistence(timeout: 5))

        func reveal(_ row: XCUIElement, scrollingBack: Bool = false) {
            for _ in 0 ..< 10 {
                if row.exists, row.isHittable, sheet.frame.contains(row.frame) { return }
                if scrollingBack { sheet.swipeDown(velocity: .slow) } else { sheet.swipeUp(velocity: .slow) }
            }
            XCTAssertTrue(row.exists && row.isHittable && sheet.frame.contains(row.frame), "could not reveal \(row)")
        }

        let rows = sheet.descendants(matching: .any)
        let remoteID = "linked-00000000000000000000000000000003"
        let remote = rows[remoteID].firstMatch
        reveal(remote)
        XCTAssertEqual(remote.label, "Unreachable worker, Status unknown, remote-machine")
        XCTAssertFalse(sheet.buttons[remoteID].exists)

        let finished = sheet.buttons["Finished (1)"]
        reveal(finished)
        let done = rows["linked-00000000000000000000000000000004"].firstMatch
        XCTAssertFalse(done.exists)
        finished.tap()
        reveal(done)
        XCTAssertTrue(done.label.contains("Finished review, Done"))

        let localID = "linked-00000000000000000000000000000002"
        reveal(rows[localID].firstMatch, scrollingBack: true)
        let local = sheet.buttons[localID]
        XCTAssertTrue(local.waitForExistence(timeout: 10))
        XCTAssertTrue(local.label.contains("Check replay behavior, Waiting for answer"))
        local.tap()
        XCTAssertTrue(app.staticTexts["Opened child 2"].waitForExistence(timeout: 5))
    }

    func testEverySectionInEveryAppearance() throws {
        let environment = ProcessInfo.processInfo.environment
        guard environment["EV_GALLERY_VISUAL"] == "1" else {
            throw XCTSkip("set TEST_RUNNER_EV_GALLERY_VISUAL=1 for the visual matrix")
        }
        var sections = Self.all
        if let only = environment["EV_GALLERY_ONLY"] {
            sections = only.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
                .filter { !$0.isEmpty }
            let unknown = sections.filter { !Self.all.contains($0) }
            guard !sections.isEmpty, unknown.isEmpty else {
                return XCTFail("EV_GALLERY_ONLY must name known sections, not \"\(only)\"")
            }
        }
        struct Look {
            var name: String
            var appearance: String
            var size: String?
        }
        let looks = [
            Look(name: "light", appearance: "light"), Look(name: "dark", appearance: "dark"),
            Look(name: "large", appearance: "light", size: "UICTContentSizeCategoryAccessibilityXXXL"),
        ]
        // the simulator is shared: another run may have left it on its side.
        XCUIDevice.shared.orientation = .portrait
        for look in looks {
            for section in sections {
                let app = open(section, size: look.size, appearance: look.appearance)
                showCaptureState(section, in: app)
                keep("\(section)-\(look.name)")
                app.swipeUp()
                keep("\(section)-\(look.name)-more")
                app.terminate()
            }
        }
    }

    private func showCaptureState(_ section: String, in app: XCUIApplication) {
        switch section {
        case "linked-sessions":
            app.buttons["Open Session Details"].tap()
            XCTAssertTrue(app.staticTexts["1 observed running"].waitForExistence(timeout: 10))
        case "plan-review":
            app.buttons["Review Plan"].tap()
            XCTAssertTrue(app.navigationBars["Plan"].waitForExistence(timeout: 5))
            XCTAssertTrue(app.buttons["Implement"].waitForExistence(timeout: 5))
        case "github-draft-typing":
            app.buttons["Write a Comment"].tap()
            XCTAssertTrue(app.descendants(matching: .any)["composer-text"].firstMatch.waitForExistence(timeout: 5))
        default:
            break
        }
    }
}

extension GalleryTests {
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
