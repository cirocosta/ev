import XCTest

/// A pending question answered with the software keyboard up (#1489): the
/// question sheet opens at once from the question bar, and the page stays
/// responsive after it. Needs a software keyboard, so a physical phone,
/// and a session of a throwaway server sent a prompt that asks a question,
/// such as "Use your ask tool to ask me: red or blue? Then wait." (the
/// test runner on a phone may not reach the server itself):
///
///     TEST_RUNNER_EV_ANSWER=url,token,session xcodebuild test ...
@MainActor
final class AnswerWithKeyboardTests: XCTestCase {
    func testAnswerOpensWithTheKeyboardUp() throws {
        guard let spec = ProcessInfo.processInfo.environment["EV_ANSWER"] else {
            throw XCTSkip("set TEST_RUNNER_EV_ANSWER=url,token,session of a throwaway server")
        }
        let parts = spec.split(separator: ",").map(String.init)
        guard parts.count == 3 else { throw XCTSkip("EV_ANSWER is url,token,session") }
        let (url, token, id) = (parts[0], parts[1], parts[2])
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": "\(url)#throwaway", "EV_TOKEN": token, "EV_OPEN": id, "EV_PHRASES": "off"]
        app.launch()
        let answer = app.staticTexts["Answer"].firstMatch
        XCTAssertTrue(answer.waitForExistence(timeout: 120), "no question was asked")
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        composer.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 10), "no software keyboard")
        keep("1-keyboard-up", of: app)
        let tapped = Date()
        answer.tap()
        let send = app.buttons["Send Answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 3), "the sheet did not open at once")
        print(String(
            format: "ANSWER sheet shown %.2f s after the tap (through XCUITest)",
            Date().timeIntervalSince(tapped)
        ))
        keep("2-sheet", of: app)
        // the sheet goes; the page answers again.
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5), "the sheet did not close")
        composer.tap()
        composer.typeText("still here")
        XCTAssertEqual(composer.value as? String, "still here", "the composer did not respond")
        app.navigationBars.buttons.element(boundBy: 0).tap()
        // an opened session goes back to the new session page.
        XCTAssertTrue(
            app.staticTexts["What would you like to do?"].waitForExistence(timeout: 10),
            "Back did not respond"
        )
        keep("3-after", of: app)
    }
}
