import XCTest

/// A chat started from the new session page stays open under a downward
/// drag, with the keyboard up and down: it is pushed like any page, not
/// zoomed out of the composer, so a drag cannot shrink it back into a card
/// (#1489). Back still leaves it. Starts a real session with a short
/// prompt, so point it at a server of your own:
///
///     TEST_RUNNER_EV_URL=... xcodebuild test ...
@MainActor
final class ChatGestureTests: XCTestCase {
    func testADownwardDragKeepsANewChat() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"] else { throw XCTSkip("set TEST_RUNNER_EV_URL") }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_PHRASES": "off"]
        app.launch()
        XCTAssertTrue(app.staticTexts["What would you like to do?"].waitForExistence(timeout: 30), "not the home page")
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText("Reply with the single word ok.")
        app.buttons["Start"].firstMatch.tap()
        let state = app.descendants(matching: .any)["session-state"].firstMatch
        XCTAssertTrue(state.waitForExistence(timeout: 60), "the session did not open")

        // with the keyboard up, then down: a drag from the chat's upper area.
        for round in ["keyboard", "no-keyboard"] {
            if round == "no-keyboard", app.keyboards.firstMatch.exists {
                app.swipeDown()
                sleep(1)
            }
            let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.22))
            from.press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.9)))
            sleep(2)
            keep("after-drag-\(round)")
            XCTAssertTrue(state.exists, "a drag left the chat (\(round))")
            XCTAssertFalse(app.staticTexts["What would you like to do?"].isHittable, "back on the new page (\(round))")
        }

        app.navigationBars.buttons.element(boundBy: 0).tap()
        XCTAssertTrue(app.staticTexts["What would you like to do?"].waitForExistence(timeout: 10), "back did not leave")
    }

    private func keep(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
