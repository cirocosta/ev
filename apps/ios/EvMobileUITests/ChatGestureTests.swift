import XCTest

/// A chat started from the new session page stays open under a downward
/// drag, with the keyboard up and down: it is pushed like any page, not
/// zoomed out of the composer, so a drag cannot shrink it back into a card
/// (#1489). Back still leaves it. Each test checks the keyboard it means
/// is really on screen first, and fails, not skips, when it is not: only
/// a lane whose home page shows no software keyboard skips the
/// keyboard-up test. Starts a real session
/// with a short prompt, so point it at a server of your own:
///
///     TEST_RUNNER_EV_URL=... xcodebuild test ...
@MainActor
final class ChatGestureTests: XCTestCase {
    func testADownwardDragKeepsANewChatWithTheKeyboardUp() throws {
        let chat = try openNewChat()
        let (app, state) = (chat.app, chat.state)
        // only a lane without a software keyboard skips: one the home page
        // showed and the chat does not is the chat's failure.
        guard chat.softwareKeyboard else {
            throw XCTSkip("no software keyboard on the home page: turn off Connect Hardware Keyboard")
        }
        if !keyboardShown(app) {
            composer(app).tap()
        }
        guard wait(for: true, app) else {
            return XCTFail("the chat's composer did not bring the keyboard up")
        }
        drag(app, state, round: "keyboard")
    }

    func testADownwardDragKeepsANewChatWithTheKeyboardDown() throws {
        let chat = try openNewChat()
        let (app, state) = (chat.app, chat.state)
        if keyboardShown(app) {
            app.swipeDown()
        }
        guard wait(for: false, app) else {
            return XCTFail("the keyboard did not go down before the drag")
        }
        drag(app, state, round: "no-keyboard")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(app.staticTexts["What would you like to do?"].waitForExistence(timeout: 10), "back did not leave")
    }

    /// Starts a chat; also whether the home page's composer showed a
    /// software keyboard, before anything of the chat could matter.
    private struct Chat {
        let app: XCUIApplication
        let state: XCUIElement
        let softwareKeyboard: Bool
    }

    private func openNewChat() throws -> Chat {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"] else { throw XCTSkip("set TEST_RUNNER_EV_URL") }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_PHRASES": "off"]
        app.launch()
        XCTAssertTrue(app.staticTexts["What would you like to do?"].waitForExistence(timeout: 30), "not the home page")
        XCTAssertTrue(composer(app).waitForExistence(timeout: 10))
        composer(app).tap()
        composer(app).typeText("Reply with the single word ok.")
        let softwareKeyboard = keyboardShown(app)
        app.buttons["Start"].firstMatch.tap()
        let state = app.descendants(matching: .any)["session-state"].firstMatch
        XCTAssertTrue(state.waitForExistence(timeout: 60), "the session did not open")
        return Chat(app: app, state: state, softwareKeyboard: softwareKeyboard)
    }

    /// A drag from the chat's upper area down to its bottom.
    private func drag(_ app: XCUIApplication, _ state: XCUIElement, round: String) {
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.22))
        from.press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.9)))
        sleep(2)
        keep("after-drag-\(round)")
        XCTAssertTrue(state.exists, "a drag left the chat (\(round))")
        XCTAssertFalse(app.staticTexts["What would you like to do?"].isHittable, "back on the new page (\(round))")
    }

    private func composer(_ app: XCUIApplication) -> XCUIElement {
        app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
    }

    /// A keyboard on screen, not the bar a hardware keyboard leaves.
    private func keyboardShown(_ app: XCUIApplication) -> Bool {
        let keyboard = app.keyboards.firstMatch
        return keyboard.exists && keyboard.frame.height > 150
    }

    private func wait(for shown: Bool, _ app: XCUIApplication) -> Bool {
        for _ in 0 ..< 25 where keyboardShown(app) != shown {
            usleep(200_000)
        }
        return keyboardShown(app) == shown
    }
}
