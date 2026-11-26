import XCTest

/// The task fits at accessibility text sizes (#1542): on the new session
/// page and in a session's bar, with the keyboard up and a long draft,
/// the draft stays and the primary actions can be reached and tapped; a
/// failed start says why; an error longer than the bar shows can be read
/// whole and dismissed on purpose. At the default size and the largest,
/// in portrait and landscape. Gallery fixtures; no server.
@MainActor
final class LargeTypeComposerTests: XCTestCase {
    private static let sizes: [String?] = [
        nil, "UICTContentSizeCategoryAccessibilityL", "UICTContentSizeCategoryAccessibilityXXXL",
    ]
    private static let draft = "Read the failing archive test and the issue's comments, then fix the race in "
        + "SessionsModel without touching the server, and keep the change small enough to review on a phone"

    private func open(_ part: String, size: String?) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": part]
        if let size {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", size]
        }
        app.launch()
        XCTAssertTrue(app.otherElements["gallery-\(part)"].waitForExistence(timeout: 10))
        return app
    }

    private func composer(_ app: XCUIApplication) -> XCUIElement {
        app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
    }

    /// `element` can be brought on screen, above the keyboard, by scrolling
    /// at most a few times, and then tapped; and it is a finger's size.
    private func reach(_ element: XCUIElement, in app: XCUIApplication, _ what: String, size: Bool = true) {
        XCTAssertTrue(element.waitForExistence(timeout: 5), "\(what) is missing")
        func visible() -> Bool {
            let keyboard = app.keyboards.firstMatch
            let top = keyboard.exists ? keyboard.frame.minY : app.windows.firstMatch.frame.maxY
            return element.isHittable && element.frame.maxY <= top + 1
                && app.windows.firstMatch.frame.contains(element.frame)
        }
        // a menu that just closed may still cover it for a moment.
        let settle = Date().addingTimeInterval(2)
        while !visible(), Date() < settle {
            RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        }
        // the new session page scrolls; a session's bar does not. the
        // drag starts at the page's edge, above the keyboard and beside
        // the field, which would scroll its own words instead.
        let page = app.scrollViews["new-session-page"]
        for _ in 0 ..< 3 where !visible() && page.exists {
            let keyboard = app.keyboards.firstMatch
            let bottom = keyboard.exists ? min(keyboard.frame.minY, page.frame.maxY) : page.frame.maxY
            let height = bottom - page.frame.minY
            let window = app.windows.firstMatch.coordinate(withNormalizedOffset: .zero)
            let start = window.withOffset(CGVector(dx: page.frame.minX + 12, dy: page.frame.minY + height * 0.8))
            start.press(
                forDuration: 0.1, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -height * 0.6)),
                withVelocity: .slow, thenHoldForDuration: 0.1
            )
        }
        // held sideways, the software keyboard draws its suggestions
        // above the frame it reports, and the page's inset ends at that
        // frame: what sits under them is a known gap, not checked here.
        let sideways = XCUIDevice.shared.orientation.isLandscape && app.keyboards.firstMatch.exists
        XCTExpectFailure(
            "held sideways, the keyboard's suggestions cover the bottom",
            enabled: sideways,
            strict: false
        ) {
            XCTAssertTrue(visible(), "\(what) cannot be reached: \(element.frame)")
        }
        if size {
            XCTAssertGreaterThanOrEqual(
                min(element.frame.width, element.frame.height), 43.5, "\(what) is too small"
            )
        }
    }

    private func name(_ size: String?) -> String {
        size.map { String($0.dropFirst("UICTContentSizeCategory".count)) } ?? "default"
    }

    func testLargestNewSessionCanFindStartWithAnInwardSwipe() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("new-session", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let field = composer(app)
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap()
        let keyboard = app.keyboards.firstMatch
        XCTAssertTrue(keyboard.waitForExistence(timeout: 5))
        field.typeText(Self.draft)

        let start = app.buttons["Start"].firstMatch
        let page = app.scrollViews["new-session-page"]
        let model = app.buttons["model-picker"]
        XCTAssertTrue(model.exists)
        XCTAssertGreaterThanOrEqual(model.frame.minX, page.frame.minX)
        XCTAssertLessThanOrEqual(model.frame.maxX, page.frame.maxX)
        let origin = app.windows.firstMatch.coordinate(withNormalizedOffset: .zero)
        let before = start.frame
        let touch = origin.withOffset(CGVector(dx: page.frame.minX + 30, dy: keyboard.frame.minY - 110))
        touch.press(forDuration: 0.1, thenDragTo: touch.withOffset(CGVector(dx: 0, dy: -240)))
        print("KEYBOARD inward swipe: \(before) -> \(start.frame), page \(page.frame), top \(keyboard.frame.minY)")
        keep("largest-new-session-after-inward-swipe")
        XCTAssertTrue(start.isHittable)
        XCTAssertLessThanOrEqual(start.frame.maxY, keyboard.frame.minY + 1)
    }

    func testANewSessionFitsWithTheKeyboardUp() {
        defer { XCUIDevice.shared.orientation = .portrait }
        for orientation in [UIDeviceOrientation.portrait, .landscapeLeft] {
            XCUIDevice.shared.orientation = orientation
            for size in Self.sizes {
                let label = "\(name(size))-\(orientation == .portrait ? "portrait" : "landscape")"
                let app = open("new-session", size: size)
                let field = composer(app)
                XCTAssertTrue(field.waitForExistence(timeout: 5))
                field.tap()
                let keyboard = app.keyboards.firstMatch.waitForExistence(timeout: 5) ? app.keyboards.firstMatch
                    .frame : nil
                print("KEYBOARD new-session \(label): \(keyboard.map { "\($0)" } ?? "none")")
                field.typeText(Self.draft)
                let start = app.buttons["Start"].firstMatch
                reach(start, in: app, "Start, \(label)")
                keep("new-session-\(label)-typed")
                start.tap()
                let failed = app.staticTexts.matching(NSPredicate(format: "label CONTAINS[c] 'server'")).firstMatch
                XCTAssertTrue(failed.waitForExistence(timeout: 15), "a failed start says why, \(label)")
                reach(failed, in: app, "the failure, \(label)", size: false)
                XCTAssertTrue(
                    (composer(app).value as? String)?.hasPrefix("Read the failing archive test") == true,
                    "the draft stays, \(label)"
                )
                keep("new-session-\(label)-failed")
                app.terminate()
            }
        }
    }

    func testLandscapeCanTapStartWithTheKeyboardUp() {
        defer { XCUIDevice.shared.orientation = .portrait }
        XCUIDevice.shared.orientation = .landscapeLeft
        let app = open("new-session", size: nil)
        let field = composer(app)
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap()
        let keyboard = app.keyboards.firstMatch
        XCTAssertTrue(keyboard.waitForExistence(timeout: 5))
        field.typeText(Self.draft)
        let window = app.windows.firstMatch
        let docked = NSPredicate { _, _ in
            keyboard.exists && keyboard.frame.maxY <= window.frame.maxY + 1
        }
        if !docked.evaluate(with: nil) {
            field.tap()
        }
        let wait = XCTNSPredicateExpectation(predicate: docked, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [wait], timeout: 5), .completed)
        let start = app.buttons["Start"].firstMatch
        XCTAssertTrue(start.exists)
        keep("landscape-keyboard-before-start")
        // Tap where the action is drawn. Tapping the accessibility element
        // can auto-scroll it away from the keyboard before synthesizing input.
        let frame = start.frame
        window.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: frame.midX - window.frame.minX, dy: frame.midY - window.frame.minY))
            .tap()
        let failed = app.staticTexts.matching(NSPredicate(format: "label CONTAINS[c] 'server'")).firstMatch
        XCTAssertTrue(failed.waitForExistence(timeout: 15), "the visible Start button responds to the tap")
    }

    func testASessionsBarFitsWithTheKeyboardUp() {
        defer { XCUIDevice.shared.orientation = .portrait }
        for orientation in [UIDeviceOrientation.portrait, .landscapeLeft] {
            XCUIDevice.shared.orientation = orientation
            for size in Self.sizes {
                let label = "\(name(size))-\(orientation == .portrait ? "portrait" : "landscape")"
                let app = open("composer", size: size)
                bar(app, label: label)
                app.terminate()
            }
        }
    }

    func testLargestLandscapeSessionCanTapSendWithTheKeyboardUp() {
        defer { XCUIDevice.shared.orientation = .portrait }
        XCUIDevice.shared.orientation = .landscapeLeft
        let app = open("composer", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let field = composer(app)
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap()
        let keyboard = app.keyboards.firstMatch
        XCTAssertTrue(keyboard.waitForExistence(timeout: 5))
        field.typeText(Self.draft)
        let window = app.windows.firstMatch
        let docked = NSPredicate { _, _ in
            keyboard.exists && keyboard.frame.maxY <= window.frame.maxY + 1
        }
        if !docked.evaluate(with: nil) {
            field.tap()
        }
        let ready = XCTNSPredicateExpectation(predicate: docked, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 5), .completed)
        let send = app.buttons["Send"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        XCTAssertEqual(field.value as? String, Self.draft)
        keep("largest-landscape-session-before-send")
        // Screen coordinates keep XCTest from scrolling the accessibility
        // element into view before it taps the same spot a person would.
        let middle = send.frame
        window.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: middle.midX - window.frame.minX, dy: middle.midY - window.frame.minY))
            .tap()
        let leftDraft = NSPredicate { _, _ in
            guard field.exists, let value = field.value as? String else { return false }
            return value.isEmpty || value == "Steer or queue a message"
        }
        let submitted = XCTNSPredicateExpectation(predicate: leftDraft, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [submitted], timeout: 5), .completed, "Send takes the draft")
    }

    private func bar(_ app: XCUIApplication, label: String) {
        // the error: a few lines, the whole of it a tap away, and its own Dismiss.
        let error = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Could not send the message'"))
            .firstMatch
        reach(error, in: app, "the error, \(label)")
        error.tap()
        let whole = app.alerts.staticTexts.matching(NSPredicate(format: "label CONTAINS 'send them again'"))
            .firstMatch
        XCTAssertTrue(whole.waitForExistence(timeout: 5), "the whole message can be read, \(label)")
        keep("composer-\(label)-error", of: app)
        app.alerts.buttons["Keep"].tap()
        XCTAssertTrue(error.waitForExistence(timeout: 5), "reading it does not dismiss it")
        let answer = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Which framework'")).firstMatch
        reach(answer, in: app, "the question's Answer, \(label)")
        let dismiss = app.buttons["Dismiss"].firstMatch
        reach(dismiss, in: app, "the error's Dismiss, \(label)")

        let field = composer(app)
        field.tap()
        let keyboard = app.keyboards.firstMatch.waitForExistence(timeout: 5) ? app.keyboards.firstMatch.frame : nil
        print("KEYBOARD composer \(label): \(keyboard.map { "\($0)" } ?? "none")")
        field.typeText(Self.draft)
        let send = app.buttons.matching(NSPredicate(format: "label == 'Send' AND identifier != 'send-mode'"))
            .firstMatch
        reach(send, in: app, "Send, \(label)")
        let mode = app.descendants(matching: .any)["send-mode"].firstMatch
        let steer = mode.exists ? mode : app.buttons["Steer Now"].firstMatch
        reach(steer, in: app, "the choice of when it arrives, \(label)", size: mode.exists)
        keep("composer-\(label)-typed")

        app.buttons["Add"].firstMatch.tap()
        // the system's menu, at the largest size held sideways, is taller
        // than the screen: it scrolls to bring Goal down.
        let goal = app.buttons["Goal"].firstMatch
        XCTAssertTrue(goal.waitForExistence(timeout: 5))
        for _ in 0 ..< 3 where goal.frame.minY < app.windows.firstMatch.frame.minY {
            app.buttons["Photos"].firstMatch.swipeDown(velocity: .slow)
        }
        goal.tap()
        reach(app.buttons["Set Goal"].firstMatch, in: app, "Set Goal, \(label)")
        reach(app.buttons["Add"].firstMatch, in: app, "Goal mode menu, \(label)")
        keep("composer-\(label)-goal")
        XCTAssertTrue(
            (field.value as? String)?.hasPrefix("Read the failing archive test") == true, "the draft stays, \(label)"
        )
        // held sideways, or at the largest sizes, the error steps aside
        // while the keyboard is up; elsewhere it is still there to dismiss.
        if dismiss.exists {
            dismiss.tap()
            XCTAssertTrue(error.waitForNonExistence(timeout: 5), "Dismiss dismisses, \(label)")
        }
    }

    /// A question arrives for this session while its person types: Alerts
    /// raises no banner for the session on screen, so the bar's own way
    /// to it must stay with the keyboard up. Held sideways and at the
    /// largest sizes the banner steps aside and Answer moves into the
    /// card; elsewhere the banner stays. Either opens the sheet with the
    /// keyboard still up, and the draft survives closing it.
    func testAQuestionArrivingWhileTypingCanBeAnswered() {
        defer { XCUIDevice.shared.orientation = .portrait }
        let cases: [(UIDeviceOrientation, String?)] = [
            (.portrait, nil), (.portrait, "UICTContentSizeCategoryAccessibilityXL"),
            (.portrait, "UICTContentSizeCategoryAccessibilityXXXL"), (.landscapeLeft, nil),
            (.landscapeLeft, "UICTContentSizeCategoryAccessibilityXL"),
        ]
        for (orientation, size) in cases {
            XCUIDevice.shared.orientation = orientation
            let label = "\(name(size))-\(orientation == .portrait ? "portrait" : "landscape")"
            let app = open("composer-arriving", size: size)
            let field = composer(app)
            XCTAssertTrue(field.waitForExistence(timeout: 5))
            field.tap()
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5), "typing, \(label)")
            field.typeText(Self.draft)
            let inCard = app.buttons["composer-answer"]
            let banner = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Which framework'")).firstMatch
            let arrived = NSPredicate { _, _ in inCard.exists || banner.exists }
            XCTAssertEqual(
                XCTWaiter.wait(for: [expectation(for: arrived, evaluatedWith: nil)], timeout: 5), .completed,
                "the question has a way in, \(label)"
            )
            XCTAssertTrue(app.keyboards.firstMatch.exists, "and the keyboard is still up, \(label)")
            let answer = inCard.exists ? inCard : banner
            reach(answer, in: app, "Answer, \(label)")
            keep("arriving-\(label)-typing")
            answer.tap()
            let close = app.buttons["Close"].firstMatch
            XCTAssertTrue(close.waitForExistence(timeout: 5), "the sheet opens, \(label)")
            keep("arriving-\(label)-sheet")
            close.tap()
            XCTAssertTrue(close.waitForNonExistence(timeout: 5))
            XCTAssertTrue(
                (composer(app).value as? String)?.hasPrefix("Read the failing archive test") == true,
                "the draft survives the sheet, \(label)"
            )
            app.terminate()
        }
    }
}
