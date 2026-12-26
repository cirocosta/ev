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
        "tokens", "browse-rows", "tools", "tool-details", "plan", "plan-review", "agents", "linked-sessions", "voice",
        "thinking",
        "diff", "changes",
        "jira",
        "jira-ticket",
        "jira-retry", "jira-stale", "jira-denied", "jira-tree", "github-stale-checks", "github-stale-item",
        "github-gone", "github-draft-unsaved", "github-draft-cleanup", "archive-blocked", "archive-moved",
        "archive-legacy", "question", "question-short", "question-card", "recovered", "missed-steer", "sessions",
        "sessions-empty",
        "sessions-unreachable", "sessions-stale", "new-session", "composer", "composer-arriving", "github-warm",
        "github-warm-failed", "github-warm-loading", "github-warm-empty", "github-warm-spent", "github-warm-scroll",
        "github-warm-scroll-metadata",
        "github-warm-more", "github-issue-selection", "github-issue-reading", "github-pull-reading",
        "errors", "github-draft-saving", "github-draft-typing", "github-draft-photos",
    ]

    /// Opens `section` and fails unless that section, and only it, shows.
    func open(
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
