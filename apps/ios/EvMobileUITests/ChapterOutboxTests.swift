import XCTest

/// The fixture answers as two chapters of the same assistant. No provider
/// is called: it loses A's submit reply and exposes B in place of closed A.
@MainActor
final class ChapterOutboxTests: XCTestCase {
    func testKnownChapterOpensBeforeLookupWithoutLosingADraft() async throws {
        let address = try await fixture(mode: "held-assistant")
        for typing in [false, true] {
            try await control("hold-assistant", at: address)
            let app = openAssistant(address)
            let composer = app.textViews["composer"].firstMatch
            let known = app.navigationBars["Chapter A"]
            guard known.waitForExistence(timeout: 5), composer.waitForExistence(timeout: 5) else {
                XCTFail("The known chapter should open before the assistant lookup returns")
                try await control("release-assistant", at: address)
                return
            }
            if typing {
                composer.tap()
                dismissKeyboardTip(in: app)
                composer.typeText("Keep my draft on chapter A")
            }
            try await control("release-assistant", at: address)
            let current = app.navigationBars["Chapter B"]
            if typing {
                XCTAssertFalse(current.waitForExistence(timeout: 2))
                XCTAssertTrue(known.exists)
                XCTAssertEqual(composer.value as? String, "Keep my draft on chapter A")
            } else {
                XCTAssertTrue(current.waitForExistence(timeout: 10))
            }
            app.terminate()
        }
    }

    func testScheduledRunReadsWholeInstruction() async throws {
        let address = try await fixture(mode: "scheduled-run")
        let app = openAssistant(address, launchArguments: [
            "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL",
        ])
        let instruction = "Check the release notes, review the build results, "
            + "and summarize anything that still needs attention."
        let row = app.buttons["scheduled-run"].firstMatch
        guard row.waitForExistence(timeout: 10) else {
            XCTFail("A scheduled input should be a readable run row, not a user bubble")
            return
        }
        XCTAssertEqual(row.label, "Scheduled run: \(instruction)")
        row.tap()
        XCTAssertTrue(app.navigationBars["Scheduled run"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts[instruction].firstMatch.exists)
    }

    func testSessionToolbarOmitsLandmarks() async throws {
        let address = try await fixture(mode: "title-edges")
        let app = openAssistant(address)
        let toolbar = app.navigationBars.firstMatch
        XCTAssertTrue(toolbar.buttons["pending-questions"].waitForExistence(timeout: 10))
        XCTAssertTrue(toolbar.buttons["session-menu"].exists)
        XCTAssertTrue(toolbar.descendants(matching: .any)["session-header"].firstMatch.exists)
        XCTAssertFalse(toolbar.buttons["landmarks"].exists)
    }

    func testSessionTitleAndScrollEdgesInBothAppearances() async throws {
        let address = try await fixture(mode: "title-edges")
        let original = XCUIDevice.shared.appearance
        defer { XCUIDevice.shared.appearance = original }
        for appearance in [XCUIDevice.Appearance.light, .dark] {
            XCUIDevice.shared.appearance = appearance
            let app = openAssistant(address)
            let badge = app.buttons["pending-questions"]
            guard badge.waitForExistence(timeout: 10) else {
                XCTFail("Expected the waiting question in the toolbar")
                return
            }
            let title = app.descendants(matching: .any)["session-header"].firstMatch
            let feed = app.scrollViews.firstMatch
            XCTAssertTrue(title.exists && feed.exists)
            let look = appearance == .dark ? "dark" : "light"
            feed.swipeDown()
            keep("session-top-edge-\(look)", of: app)
            feed.swipeUp(velocity: .slow)
            keep("session-bottom-edge-\(look)", of: app)
            XCTAssertFalse(title.frame.intersects(badge.frame), "The title should not sit under the question badge")
            let back = app.navigationBars.buttons.firstMatch.frame
            XCTAssertLessThan(title.frame.minX - back.maxX, 24, "The title starts beside the back button")
            XCTAssertEqual(title.frame.midY, back.midY, accuracy: 4, "on the same line")
            XCTAssertGreaterThan(title.frame.width, 100, "and takes the room up to the badge")
            app.terminate()
        }
    }

    func testAssistantMenuOmitsInternalWorkspaceAndPermissions() async throws {
        let address = try await fixture(mode: "unconfirmed")
        let app = openAssistant(address)
        app.buttons["session-menu"].tap()
        XCTAssertTrue(app.buttons["Copy Session ID"].firstMatch.waitForExistence(timeout: 5))
        let details = app.descendants(matching: .any)
        XCTAssertFalse(details.matching(NSPredicate(format: "label CONTAINS %@", "assistant-workspace")).firstMatch
            .exists)
        XCTAssertFalse(details.matching(NSPredicate(format: "label ==[c] %@", "Full-access")).firstMatch.exists)
    }

    func testEmptyAssistantExampleFillsComposerWithoutSending() async throws {
        let address = try await fixture(mode: "unconfirmed")
        let app = openAssistant(address, launchArguments: [
            "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL",
        ])
        let request = "What’s running on this machine?"
        let example = app.buttons[request].firstMatch
        guard example.waitForExistence(timeout: 10) else {
            XCTFail("The first empty chapter should offer an example request")
            return
        }
        example.tap()
        let composer = app.textViews["composer"].firstMatch
        XCTAssertEqual(composer.value as? String, request)
        let sent = try await posts(address)
        XCTAssertTrue(sent.isEmpty, "choosing an example only fills the draft")
    }

    func testSchedulesReloadAfterConflictAtLargeType() async throws {
        let address = try await fixture(mode: "schedules")
        let app = openAssistant(address, launchArguments: [
            "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL",
        ])
        let example = app.buttons["Check the build every 30 minutes for the next two hours."]
        XCTAssertTrue(example.waitForExistence(timeout: 10))
        app.buttons["session-menu"].tap()
        app.buttons["Schedules"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Check the build"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts.containing(NSPredicate(format: "label BEGINSWITH %@", "Every 10 minutes"))
            .firstMatch.exists)
        let actions = app.buttons["Actions"].firstMatch
        if !actions.isHittable {
            app.swipeUp()
        }
        actions.tap()
        app.buttons["Cancel schedule"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Cancel this schedule?"].waitForExistence(timeout: 5))
        app.buttons["Keep schedule"].firstMatch.tap()
        actions.tap()
        app.buttons["Pause"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["This schedule changed."].waitForExistence(timeout: 10))
        if !actions.isHittable {
            app.swipeUp()
        }
        actions.tap()
        XCTAssertTrue(app.buttons["Resume"].firstMatch.waitForExistence(timeout: 5))
    }

    func testTransientScheduleDiscoveryCanBeRetriedWithoutLeavingAssistant() async throws {
        let address = try await fixture(mode: "schedule-retry")
        let app = openAssistant(address)
        let readsURL = try XCTUnwrap(URL(string: address + "/fixture/schedule-reads"))
        var reads = 0
        for _ in 0 ..< 100 {
            let (data, _) = try await URLSession.shared.data(from: readsURL)
            reads = try JSONDecoder().decode(Int.self, from: data)
            if reads > 0 {
                break
            }
            try await Task.sleep(for: .milliseconds(50))
        }
        XCTAssertEqual(reads, 1, "the first read is the transient 503")
        XCTAssertFalse(app.buttons["Check the build every 30 minutes for the next two hours."].exists)
        let schedules = app.buttons["Schedules"].firstMatch
        // The fixture records receipt of the request before the app folds its
        // response. Reopen the menu if its first snapshot predates discovery.
        for attempt in 0 ..< 3 {
            app.buttons["session-menu"].tap()
            if schedules.waitForExistence(timeout: 3) || attempt == 2 {
                break
            }
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.5)).tap()
        }
        guard schedules.exists else {
            XCTFail("A transient first schedule read must not hide its retry entry point")
            return
        }
        keep("schedules-retry-menu", of: app)
        schedules.tap()
        let retry = app.buttons["Retry"].firstMatch
        XCTAssertTrue(retry.waitForExistence(timeout: 10), "a second failed read offers an explicit retry")
        keep("schedules-retry-error", of: app)
        retry.tap()
        XCTAssertTrue(app.staticTexts["Check the build"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts.containing(NSPredicate(format: "label BEGINSWITH %@", "Every 10 minutes"))
            .firstMatch.exists)
        let (data, _) = try await URLSession.shared.data(from: readsURL)
        XCTAssertGreaterThanOrEqual(try JSONDecoder().decode(Int.self, from: data), 3)
        let sent = try await posts(address)
        XCTAssertTrue(sent.isEmpty, "opening schedules sends no input")
        let writesURL = try XCTUnwrap(URL(string: address + "/fixture/schedule-writes"))
        let (writes, _) = try await URLSession.shared.data(from: writesURL)
        XCTAssertTrue(
            try JSONDecoder().decode([[String]].self, from: writes).isEmpty,
            "retrying discovery attempts no schedule mutation"
        )
        keep("schedules-retry-recovered", of: app)
    }
}

extension ChapterOutboxTests {
    func testDirectOpenKeepsEarlierChapterReadableAndOffersContinuation() async throws {
        let address = try await fixture(mode: "direct-open")
        let app = XCUIApplication()
        app.launchEnvironment = [
            "EV_URL": address, "EV_OPEN": String(repeating: "a", count: 32),
            "EV_FRAMES": "list", "EV_PHRASES": "off",
        ]
        app.launch()
        XCTAssertTrue(app.staticTexts["An answer in chapter A"].waitForExistence(timeout: 10))
        let continuation = app.buttons["Continue conversation"].firstMatch
        guard continuation.waitForExistence(timeout: 10) else {
            XCTFail("An explicitly opened closed chapter must offer a way to continue")
            return
        }
        continuation.tap()
        XCTAssertTrue(app.navigationBars["Chapter B"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.textViews["composer"].firstMatch.waitForExistence(timeout: 10))
        let sent = try await posts(address)
        XCTAssertTrue(sent.isEmpty)
    }

    func testNewerChapterDoesNotReplaceUnsettledOriginal() async throws {
        let address = try await fixture(mode: "unconfirmed")
        let app = openAssistant(address)
        let composer = app.textViews["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        dismissKeyboardTip(in: app)
        composer.typeText("keep this on chapter A")
        app.buttons["Send"].firstMatch.tap()
        let retry = app.buttons["Retry"].firstMatch
        XCTAssertTrue(retry.waitForExistence(timeout: 10))
        let initialPosts = try await posts(address)
        XCTAssertEqual(initialPosts.count, 1)
        let original = try XCTUnwrap(initialPosts.first)
        XCTAssertEqual(original.first, "/v1/sessions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/commands")
        XCTAssertEqual(original.last?.count, 32)
        let newer = app.buttons["View newer messages"].firstMatch
        guard newer.waitForExistence(timeout: 10) else {
            XCTFail("Uncertainty in A must not block looking at B")
            return
        }
        newer.tap()
        let b = app.navigationBars["Chapter B"]
        XCTAssertTrue(b.waitForExistence(timeout: 10))
        XCTAssertFalse(retry.exists, "B inherits no outbox from A")
        keep("chapter-b", of: app)
        b.buttons.firstMatch.tap()
        XCTAssertTrue(retry.waitForExistence(timeout: 10), "Back returns to A's original recovery")
        XCTAssertTrue(app.staticTexts["keep this on chapter A"].exists)
        keep("chapter-a-back", of: app)

        newer.tap()
        XCTAssertTrue(b.waitForExistence(timeout: 10))
        let earlier = app.buttons["Show earlier messages"].firstMatch
        XCTAssertTrue(earlier.waitForExistence(timeout: 10))
        earlier.tap()
        XCTAssertTrue(retry.waitForExistence(timeout: 10), "Earlier messages returns to A, not a duplicate page")
        XCTAssertTrue(app.staticTexts["keep this on chapter A"].exists)

        let finalPosts = try await posts(address)
        XCTAssertEqual(finalPosts, initialPosts, "navigation must neither retry A nor send to B")
    }

    func testVisitingKnownSuccessorDoesNotAskForItAgain() async throws {
        let address = try await fixture(mode: "catalogue-lag")
        let app = openAssistant(address)
        let composer = app.textViews["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        dismissKeyboardTip(in: app)
        composer.typeText("keep this on chapter A")
        app.buttons["Send"].firstMatch.tap()
        let retry = app.buttons["Retry"].firstMatch
        XCTAssertTrue(retry.waitForExistence(timeout: 10))
        let newer = app.buttons["View newer messages"].firstMatch
        XCTAssertTrue(newer.waitForExistence(timeout: 10))
        newer.tap()
        let b = app.navigationBars["Chapter B"]
        guard b.waitForExistence(timeout: 10) else {
            keep("known-successor-unavailable", of: app)
            XCTFail("Use the successor already returned, even if the list is stale and lookup is now unavailable")
            return
        }
        XCTAssertFalse(retry.exists)
        keep("known-successor", of: app)
        // Returning to A can refresh its successor; opening B must not.
        let url = try XCTUnwrap(URL(string: address + "/fixture/successor-lookups"))
        let (data, _) = try await URLSession.shared.data(from: url)
        XCTAssertEqual(try JSONDecoder().decode(Int.self, from: data), 1, "no second lookup to open B")
        b.buttons.firstMatch.tap()
        XCTAssertTrue(retry.waitForExistence(timeout: 10))
        let sent = try await posts(address)
        XCTAssertEqual(sent.count, 1, "visiting B never resends work")
    }

    func testClosedSuccessorWaitsForItsHeldHistory() async throws {
        let address = try await fixture(mode: "held-replay")
        let app = openAssistant(address)
        let composer = app.textViews["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        dismissKeyboardTip(in: app)
        composer.typeText("keep this on chapter A")
        app.buttons["Send"].firstMatch.tap()
        let newer = app.buttons["View newer messages"].firstMatch
        XCTAssertTrue(newer.waitForExistence(timeout: 10))
        // B was returned to A, but closes before the user visits it.
        try await control("close-successor", at: address)
        newer.tap()
        let b = app.navigationBars["Chapter B"]
        let url = try XCTUnwrap(URL(string: address + "/fixture/successor-lookups"))
        var lookups = 0
        for _ in 0 ..< 100 {
            let (data, _) = try await URLSession.shared.data(from: url)
            lookups = try JSONDecoder().decode(Int.self, from: data)
            if lookups >= 2 {
                break
            }
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTAssertGreaterThanOrEqual(lookups, 2, "B requested C while its replay was held")
        XCTAssertTrue(
            app.buttons["Continue conversation"].firstMatch.waitForExistence(timeout: 10),
            "B must apply C's response before its own replay is released"
        )
        XCTAssertTrue(b.exists, "do not skip B just because its history has not arrived")
        XCTAssertFalse(app.navigationBars["Chapter C"].exists)
        try await control("release-successor", at: address)
        XCTAssertTrue(app.staticTexts["B answer to read"].firstMatch.waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["Continue conversation"].firstMatch.waitForExistence(timeout: 10))
        XCTAssertTrue(b.exists, "B has an answer to read before continuing to C")
        keep("closed-successor-history", of: app)
        let sent = try await posts(address)
        XCTAssertEqual(sent.count, 1)
    }

    func testSettlementUnderNewerChapterKeepsIndependentDraft() async throws {
        let address = try await fixture(mode: "late")
        let app = openAssistant(address)
        let composer = app.textViews["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        dismissKeyboardTip(in: app)
        composer.typeText("keep this on chapter A")
        app.buttons["Send"].firstMatch.tap()
        let retry = app.buttons["Retry"].firstMatch
        XCTAssertTrue(retry.waitForExistence(timeout: 10))
        let initialPosts = try await posts(address)
        XCTAssertEqual(initialPosts.count, 1)

        // A different, ordinary draft makes automatic replacement observable.
        composer.tap()
        dismissKeyboardTip(in: app)
        composer.typeText("independent unsent draft")
        try await control("close", at: address)
        let newer = app.buttons["View newer messages"].firstMatch
        XCTAssertTrue(newer.waitForExistence(timeout: 10))
        newer.tap()
        let b = app.navigationBars["Chapter B"]
        XCTAssertTrue(b.waitForExistence(timeout: 10))
        try await control("settle", at: address)
        b.buttons.firstMatch.tap()
        let a = app.navigationBars["Chapter A"]
        XCTAssertTrue(a.waitForExistence(timeout: 10))
        let continuation = app.buttons["Continue conversation"].firstMatch
        XCTAssertTrue(continuation.waitForExistence(timeout: 10), "the old outbox settled")
        XCTAssertFalse(retry.exists)
        XCTAssertEqual(composer.value as? String, "independent unsent draft")
        XCTAssertTrue(a.exists, "settlement must not replace the covered chapter")
        keep("settled-original", of: app)
        let finalPosts = try await posts(address)
        XCTAssertEqual(finalPosts, initialPosts)
        dismissKeyboardTip(in: app)
        XCTAssertTrue(continuation.isHittable)
        continuation.tap()
        if !b.waitForExistence(timeout: 10) {
            keep("continue-did-not-open", of: app)
            XCTFail("Explicit Continue did not open chapter B")
            return
        }
        XCTAssertEqual(composer.value as? String, "independent unsent draft")
        let afterContinue = try await posts(address)
        XCTAssertEqual(afterContinue, initialPosts, "explicit Continue carries text but sends nothing")
    }

    func testEditingARefusedMessageTakesItsTextAlong() async throws {
        let address = try await fixture(mode: "refuse")
        let app = openAssistant(address)
        let composer = app.textViews["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        dismissKeyboardTip(in: app)
        composer.typeText("say this again")
        app.buttons["Send"].firstMatch.tap()
        let edit = app.buttons["Edit"].firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["This conversation has moved on."].exists)
        keep("refused-message", of: app)
        edit.tap()
        XCTAssertTrue(
            app.navigationBars["Chapter B"].waitForExistence(timeout: 10),
            "an ordinary message must not be held on the ended chapter"
        )
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        XCTAssertEqual(composer.value as? String, "say this again")
        keep("refused-message-moved", of: app)
        let sent = try await posts(address)
        XCTAssertEqual(sent.count, 1, "moving the text sends nothing")
    }

    func testDismissRefusedPlanCommentOnOriginalChapter() async throws {
        let address = try await fixture(mode: "plan-comment")
        let app = openAssistant(address)
        let plan = app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "Plan ready")).firstMatch
        XCTAssertTrue(plan.waitForExistence(timeout: 10))
        plan.tap()
        let paragraph = app.textViews.matching(NSPredicate(format: "value == %@", "Verify the rollback.")).firstMatch
        XCTAssertTrue(paragraph.waitForExistence(timeout: 8))
        paragraph.coordinate(withNormalizedOffset: CGVector(dx: 0.15, dy: 0.5)).tap()
        let note = app.descendants(matching: .any)["plan-comment-note"].firstMatch
        XCTAssertTrue(note.waitForExistence(timeout: 5))
        note.typeText("Add a backup.")
        app.buttons["Send Feedback"].tap()
        let dismiss = app.buttons["Dismiss"].firstMatch
        XCTAssertTrue(dismiss.waitForExistence(timeout: 10), "definitive refusal must stay on the closed chapter")
        XCTAssertFalse(app.buttons["Retry"].exists)
        XCTAssertFalse(app.buttons["Edit"].exists)
        let initial = try await posts(address)
        XCTAssertEqual(initial.count, 1)
        keep("refused-plan-comment", of: app)
        dismiss.tap()
        XCTAssertTrue(dismiss.waitForNonExistence(timeout: 5))
        let continuation = app.buttons["Continue conversation"].firstMatch
        XCTAssertTrue(continuation.waitForExistence(timeout: 10))
        continuation.tap()
        XCTAssertTrue(app.navigationBars["Chapter B"].waitForExistence(timeout: 10))
        let final = try await posts(address)
        XCTAssertEqual(final, initial, "dismissal and continuation send no feedback")
    }

    private func fixture(mode: String) async throws -> String {
        guard let address = ProcessInfo.processInfo.environment["EV_CHAPTER_FIXTURE"] else {
            throw XCTSkip("Run scripts/ios-chapter-outbox-fixture.py and set TEST_RUNNER_EV_CHAPTER_FIXTURE")
        }
        let endpoint = try XCTUnwrap(URL(string: address))
        guard endpoint.scheme == "http", endpoint.host == "127.0.0.1" else {
            throw XCTSkip("Requires the local fixture")
        }
        let url = try XCTUnwrap(URL(string: address + "/fixture/mode"))
        let (data, _) = try await URLSession.shared.data(from: url)
        guard try JSONDecoder().decode(String.self, from: data) == mode else {
            throw XCTSkip("Select the fixture mode for this test")
        }
        return address
    }

    private func openAssistant(_ address: String, launchArguments: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = launchArguments
        app.launchEnvironment = ["EV_URL": address, "EV_FRAMES": "list", "EV_PHRASES": "off"]
        app.launch()
        let assistant = app.descendants(matching: .any)["assistant-chapter-fixture"].firstMatch
        XCTAssertTrue(assistant.waitForExistence(timeout: 15), "No Board assistant row")
        assistant.tap()
        return app
    }

    private func dismissKeyboardTip(in app: XCUIApplication) {
        // A fresh simulator can show QuickPath onboarding over the app.
        let tip = app.buttons["Continue"].firstMatch
        if tip.waitForExistence(timeout: 1), tip.isHittable {
            tip.tap()
        }
    }

    private func control(_ action: String, at address: String) async throws {
        var request = try URLRequest(url: XCTUnwrap(URL(string: address + "/fixture/" + action)))
        request.httpMethod = "POST"
        let (_, response) = try await URLSession.shared.data(for: request)
        XCTAssertEqual((response as? HTTPURLResponse)?.statusCode, 200)
    }

    private func posts(_ address: String) async throws -> [[String]] {
        let url = try XCTUnwrap(URL(string: address + "/fixture/posts"))
        let (data, _) = try await URLSession.shared.data(from: url)
        return try JSONDecoder().decode([[String]].self, from: data)
    }
}
