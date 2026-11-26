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
    /// The top of the keyboard as drawn, suggestions included: the
    /// gallery's `keyboard-top` reads it from the system, as the keyboard
    /// element stops under the suggestions (#1688). The window's bottom
    /// while no keyboard is up.
    private func keyboardTop(_ app: XCUIApplication) -> CGFloat {
        let bottom = app.windows.firstMatch.frame.maxY
        let keyboard = app.keyboards.firstMatch
        guard keyboard.exists else { return bottom }
        let drawn = (app.descendants(matching: .any)["keyboard-top"].value as? String).flatMap(Double.init)
        return min(keyboard.frame.minY, drawn.map { CGFloat($0) } ?? bottom)
    }

    /// `element` can be brought fully into view, between the bar and the
    /// keyboard as drawn, by scrolling at most a few times; it can be
    /// tapped there; and it is a finger's size.
    private func reach(_ element: XCUIElement, in app: XCUIApplication, _ what: String, size: Bool = true) {
        XCTAssertTrue(element.waitForExistence(timeout: 5), "\(what) is missing")
        let bar = app.navigationBars.firstMatch
        func visible() -> Bool {
            let top = bar.exists ? bar.frame.maxY : app.windows.firstMatch.frame.minY
            let bottom = keyboardTop(app)
            let frame = element.frame
            // what is taller than the space left, as a long failure at
            // the largest size held sideways, fills that space instead,
            // above the page's bottom margin.
            let fits = frame.height <= bottom - top
            let inView = fits
                ? frame.minY >= top - 1 && frame.maxY <= bottom + 1
                : frame.minY <= top + 1 && frame.maxY >= bottom - 16
            return element.isHittable && inView && app.windows.firstMatch.frame.contains(frame)
        }
        // a menu that just closed may still cover it for a moment.
        let settle = Date().addingTimeInterval(2)
        while !visible(), Date() < settle {
            RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        }
        // the new session page scrolls; a session's bar does not. the
        // drag starts between the bar and the keyboard as drawn, beside
        // the field, which would scroll its own words.
        let page = app.scrollViews["new-session-page"]
        for _ in 0 ..< 6 where !visible() && page.exists {
            let top = bar.exists ? bar.frame.maxY : page.frame.minY
            let height = keyboardTop(app) - top
            let window = app.windows.firstMatch.coordinate(withNormalizedOffset: .zero)
            // on the card's glass, left of its words: the page's margin
            // held sideways is safe area, which the scroll view leaves.
            let field = composer(app).frame
            let x = field.minX.isFinite ? field.minX - 8 : page.frame.midX
            let start = window.withOffset(CGVector(dx: x, dy: top + height * 0.85))
            start.press(
                forDuration: 0.1, thenDragTo: start.withOffset(CGVector(dx: 0, dy: -height * 0.35)),
                withVelocity: .slow, thenHoldForDuration: 0.1
            )
        }
        XCTAssertTrue(
            visible(), "\(what) is not fully in view: \(element.frame), keyboard drawn from \(keyboardTop(app))"
        )
        if size {
            XCTAssertGreaterThanOrEqual(
                min(element.frame.width, element.frame.height), 43.5, "\(what) is too small"
            )
        }
    }

    private func name(_ size: String?) -> String {
        size.map { String($0.dropFirst("UICTContentSizeCategory".count)) } ?? "default"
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

        reach(app.buttons["Add"].firstMatch, in: app, "Add, \(label)")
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
        // held sideways the goal's line steps aside while typing; Set
        // Goal's flag says what it is.
        if !XCUIDevice.shared.orientation.isLandscape {
            reach(app.buttons["Cancel"].firstMatch, in: app, "Cancel the goal, \(label)", size: false)
        }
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

    /// At accessibility sizes the four place chips fold into one Where
    /// menu that names the choice (#1678); at the default size they stay.
    func testThePlaceChipsFoldIntoWhereAtAccessibilitySizes() {
        XCUIDevice.shared.orientation = .portrait
        let whereMenu = NSPredicate(format: "label BEGINSWITH 'Where'")
        for size in [nil, "UICTContentSizeCategoryAccessibilityXXXL"] {
            for look in [XCUIDevice.Appearance.light, .dark] where size != nil || look == .light {
                XCUIDevice.shared.appearance = look
                let app = open("new-session", size: size)
                XCTAssertTrue(composer(app).waitForExistence(timeout: 5))
                let folded = app.buttons.matching(whereMenu).firstMatch
                if size == nil {
                    XCTAssertTrue(app.buttons["No project"].exists, "the chips stay at the default size")
                    XCTAssertFalse(folded.exists)
                } else {
                    XCTAssertTrue(folded.exists, "one Where menu")
                    XCTAssertFalse(app.buttons["No project"].exists, "not four chips")
                    XCTAssertTrue(folded.label.contains("Least busy"), "it names the choice: \(folded.label)")
                    folded.tap()
                    let project = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Project'")).firstMatch
                    XCTAssertTrue(project.waitForExistence(timeout: 5), "its menu holds the project")
                    keep("where-\(name(size))-\(look == .dark ? "dark" : "light")-open")
                    project.tap()
                    XCTAssertTrue(app.buttons["No project"].waitForExistence(timeout: 5), "and its choices")
                }
                keep("where-\(name(size))-\(look == .dark ? "dark" : "light")")
                app.terminate()
            }
        }
        XCUIDevice.shared.appearance = .light
    }
}
