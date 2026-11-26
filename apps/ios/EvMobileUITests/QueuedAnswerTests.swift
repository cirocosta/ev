import XCTest

/// A pending question answered after a message was sent and left queued,
/// with the keyboard up (#1569): the Answer banner opens the sheet, the
/// answer is taken, and the queued message goes on. Needs a session of a
/// throwaway server that waits on a one-question ask, such as "Use your
/// ask tool to ask me one multiple-choice question: red or blue? Then
/// wait." A local Chat Completions fake can ask it without a model:
///
///     TEST_RUNNER_EV_QUEUED_ANSWER=url,token,session xcodebuild test ...
@MainActor
final class QueuedAnswerTests: XCTestCase {
    func testAnswerAfterAQueuedMessage() throws {
        guard let spec = ProcessInfo.processInfo.environment["EV_QUEUED_ANSWER"] else {
            throw XCTSkip("set TEST_RUNNER_EV_QUEUED_ANSWER=url,token,session of a throwaway server")
        }
        let parts = spec.split(separator: ",", omittingEmptySubsequences: false).map(String.init)
        guard parts.count == 3 else { throw XCTSkip("EV_QUEUED_ANSWER is url,token,session") }
        let app = XCUIApplication()
        app.launchEnvironment = [
            "EV_URL": "\(parts[0])#throwaway", "EV_TOKEN": parts[1], "EV_OPEN": parts[2], "EV_PHRASES": "off",
        ]
        app.launch()
        let answer = app.staticTexts["Answer"].firstMatch
        XCTAssertTrue(answer.waitForExistence(timeout: 30), "no question waits")
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        composer.tap()
        composer.typeText("and then say done")
        app.buttons["Send"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Queued"].waitForExistence(timeout: 10), "stage: the message is not queued")
        // the keyboard stays up after a send, as in Messages.
        print("QUEUED keyboard shown: \(app.keyboards.firstMatch.exists)")
        keep("1-queued", of: app)
        answer.tap()
        let send = app.buttons["send-answer"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5), "stage: the sheet did not open")
        keep("2-sheet", of: app)
        app.buttons["Blue"].firstMatch.tap()
        XCTAssertTrue(send.isEnabled, "stage: a choice does not enable Send Answer")
        send.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 10), "stage: the answer was not taken")
        XCTAssertTrue(answer.waitForNonExistence(timeout: 10), "stage: the question still waits")
        XCTAssertTrue(
            app.staticTexts["Queued"].waitForNonExistence(timeout: 20),
            "stage: the queued message did not go on"
        )
        keep("3-after", of: app)
    }
}
