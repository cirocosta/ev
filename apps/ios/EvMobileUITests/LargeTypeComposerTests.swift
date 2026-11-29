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

    private func name(_ size: String?) -> String {
        size.map { String($0.dropFirst("UICTContentSizeCategory".count)) } ?? "default"
    }

    func testNewSessionKeyboardReturnAddsALine() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("new-session", size: nil)
        let field = composer(app)
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap()
        field.typeText("First line")

        let keyboard = app.keyboards.firstMatch
        let returnKey = keyboard.descendants(matching: .any)
            .matching(NSPredicate(format: "label ==[c] %@", "Return")).firstMatch
        XCTAssertTrue(returnKey.waitForExistence(timeout: 5))
        returnKey.tap()
        field.typeText("Second line")

        XCTAssertEqual(field.value as? String, "First line\nSecond line")
        XCTAssertTrue(app.buttons["Start"].firstMatch.isHittable)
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
        // the page scrolled to the composer as the keyboard rose: Start
        // is in view before any swipe.
        XCTAssertLessThanOrEqual(start.frame.maxY, keyboard.frame.minY + 1, "Start above the keyboard at once")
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
                reach(start, in: app, "Start, \(label)", typing: true)
                keep("new-session-\(label)-typed")
                start.tap()
                let failed = app.staticTexts.matching(NSPredicate(format: "label CONTAINS[c] 'server'")).firstMatch
                XCTAssertTrue(failed.waitForExistence(timeout: 15), "a failed start says why, \(label)")
                reach(failed, in: app, "the failure, \(label)", size: false, allowOversized: true)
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
        reach(send, in: app, "Send, \(label)", typing: true)
        let mode = app.descendants(matching: .any)["send-mode"].firstMatch
        let steer = mode.exists ? mode : app.buttons["Steer Now"].firstMatch
        reach(steer, in: app, "the choice of when it arrives, \(label)", size: mode.exists, typing: true)
        keep("composer-\(label)-typed")

        let add = app.buttons["Add"].firstMatch
        reach(add, in: app, "Add, \(label)", typing: true)
        add.tap()
        // the system's menu, at the largest size held sideways, is taller
        // than the screen: it scrolls to bring Goal down.
        choose("Goal", in: app)
        let setGoal = app.buttons["Set Goal"].firstMatch
        reach(setGoal, in: app, "Set Goal, \(label)", typing: true)
        keep("composer-\(label)-goal")
        if XCUIDevice.shared.orientation.isLandscape {
            add.tap()
            choose("Cancel Goal", in: app, capture: "composer-\(label)-cancel-goal")
            XCTAssertTrue(setGoal.waitForNonExistence(timeout: 5))
            reach(send, in: app, "Send after cancelling the goal, \(label)", typing: true)
            XCTAssertEqual(field.value as? String, Self.draft, "cancelling keeps the entire draft")
            keep("composer-\(label)-send-after-cancel")
        }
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

    private func choose(_ label: String, in app: XCUIApplication, capture: String? = nil) {
        let item = app.buttons[label].firstMatch
        XCTAssertTrue(item.waitForExistence(timeout: 5))
        for _ in 0 ..< 3 where item.frame.minY < app.windows.firstMatch.frame.minY {
            app.buttons["Photos"].firstMatch.swipeDown(velocity: .slow)
        }
        if let capture {
            keep(capture)
        }
        item.tap()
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
            reach(answer, in: app, "Answer, \(label)", typing: true)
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

    /// At accessibility sizes the placement chips fold into one Where
    /// menu that names the choice (#1678); at the default size they stay.
    func testThePlaceChipsFoldIntoWhereAtAccessibilitySizes() {
        XCUIDevice.shared.orientation = .portrait
        for size in [nil, "UICTContentSizeCategoryAccessibilityXXXL"] {
            for look in [XCUIDevice.Appearance.light, .dark] where size != nil || look == .light {
                XCUIDevice.shared.appearance = look
                let app = open("new-session", size: size)
                XCTAssertTrue(composer(app).waitForExistence(timeout: 5))
                let folded = app.buttons["session-where"].firstMatch
                if size == nil {
                    XCTAssertTrue(app.buttons["No project"].exists, "the chips stay at the default size")
                    XCTAssertFalse(folded.exists)
                } else {
                    XCTAssertTrue(folded.exists, "one Where menu")
                    XCTAssertFalse(app.buttons["No project"].exists, "not four chips")
                    XCTAssertTrue(folded.label.contains("toronto-ev"))
                    XCTAssertTrue((folded.value as? String)?.contains("toronto-ev") == true)
                    XCTAssertTrue(app.buttons["model-picker"].exists)
                    folded.tap()
                    let project = app.buttons.matching(NSPredicate(format: "label == 'No project'")).firstMatch
                    XCTAssertTrue(project.waitForExistence(timeout: 5), "its menu holds the project")
                    keep("where-\(name(size))-\(look == .dark ? "dark" : "light")-open")
                    project.tap()
                    let newProject = app.buttons["New Project…"]
                    XCTAssertTrue(newProject.waitForExistence(timeout: 5), "and project creation")
                    if look == .light {
                        newProject.tap()
                        XCTAssertTrue(app.navigationBars["New Project"].waitForExistence(timeout: 5))
                    }
                }
                keep("where-\(name(size))-\(look == .dark ? "dark" : "light")")
                app.terminate()
            }
        }
        XCUIDevice.shared.appearance = .light
    }
}

private extension LargeTypeComposerTests {
    /// The gallery gets the frame from UIKit, including the suggestions
    /// above the keyboard element that XCTest exposes (#1688).
    func drawnKeyboardTop(_ app: XCUIApplication) -> CGFloat? {
        let probe = app.descendants(matching: .any)["keyboard-top"]
        guard probe.exists, let value = probe.value as? String, let top = Double(value) else { return nil }
        let window = app.windows.firstMatch.frame
        let y = CGFloat(top)
        return y > window.minY && y < window.maxY ? y : nil
    }

    /// `element` can be brought fully into view, between the bar and the
    /// keyboard as drawn, by scrolling at most a few times; it can be
    /// tapped there; and it is a finger's size.
    func reach(
        _ element: XCUIElement, in app: XCUIApplication, _ what: String,
        size: Bool = true, typing: Bool = false, allowOversized: Bool = false
    ) {
        XCTAssertTrue(element.waitForExistence(timeout: 5), "\(what) is missing")
        let keyboard = app.keyboards.firstMatch
        let requireDrawn = typing && XCUIDevice.shared.orientation.isLandscape
        func keyboardTop() -> CGFloat? {
            if requireDrawn {
                return keyboard.exists ? drawnKeyboardTop(app) : nil
            }
            guard keyboard.exists else { return app.windows.firstMatch.frame.maxY }
            let reported = keyboard.frame.minY
            return min(reported, drawnKeyboardTop(app) ?? reported)
        }
        let bar = app.navigationBars.firstMatch
        func visible() -> Bool {
            let top = bar.exists ? bar.frame.maxY : app.windows.firstMatch.frame.minY
            guard let bottom = keyboardTop() else { return false }
            let frame = element.frame
            // a long error can fill the available strip above the bottom
            // margin. interactive controls must fit inside it.
            let inView = allowOversized && frame.height > bottom - top
                ? frame.minY <= top + 1 && frame.maxY >= bottom - 16
                : frame.minY >= top - 1 && frame.maxY <= bottom + 1
            return element.isHittable && inView && app.windows.firstMatch.frame.contains(frame)
        }
        // a menu that just closed may still cover it for a moment.
        let settle = Date().addingTimeInterval(requireDrawn ? 5 : 2)
        while !visible(), Date() < settle {
            RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        }
        guard keyboardTop() != nil else {
            return XCTFail("Missing visible UIKit keyboard frame for \(what)")
        }
        // the new session page scrolls; a session's bar does not. the
        // drag starts between the bar and the keyboard as drawn, beside
        // the field, which would scroll its own words.
        let page = app.scrollViews["new-session-page"]
        for _ in 0 ..< 6 where !visible() && page.exists {
            let top = bar.exists ? bar.frame.maxY : page.frame.minY
            guard let bottom = keyboardTop() else { break }
            let height = bottom - top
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
        let drawn = keyboardTop().map { "\($0)" } ?? "unknown"
        XCTAssertTrue(visible(), "\(what) is not fully in view: \(element.frame), keyboard drawn from \(drawn)")
        if size {
            XCTAssertGreaterThanOrEqual(
                min(element.frame.width, element.frame.height), 43.5, "\(what) is too small"
            )
        }
    }
}
