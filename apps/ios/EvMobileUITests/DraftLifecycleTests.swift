import XCTest

/// The real GitHub write sheet keeps typing that never rested (#1680):
/// typed, then closed or left within the rest, the text is on disk, and a
/// relaunch from that shelf finds it with nothing sent. The fixture's rest
/// is an hour, so only the sheet's close and leave-the-screen hooks can
/// write; either missing fails its test. No server.
@MainActor
final class DraftLifecycleTests: XCTestCase {
    private let words = "Checked on staging"

    private func launch(fresh: Bool) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "github-draft-typing"]
        if fresh {
            app.launchEnvironment["EV_GALLERY_FRESH"] = "1"
        }
        app.launch()
        return app
    }

    private func openSheet(_ app: XCUIApplication) -> XCUIElement {
        let write = app.buttons["typing-write"]
        XCTAssertTrue(write.waitForExistence(timeout: 10))
        write.tap()
        let text = app.textViews["composer-text"]
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        return text
    }

    /// Relaunched from the shelf alone: the text is there, and nothing was
    /// sent, nor is anything being sent under a new id.
    private func assertKept(_ app: XCUIApplication) {
        app.terminate()
        let again = launch(fresh: false)
        let text = openSheet(again)
        XCTAssertEqual(text.value as? String, words, "the last text is on disk")
        XCTAssertFalse(again.staticTexts["Sending…"].exists, "nothing is sent on reopening")
        XCTAssertFalse(again.descendants(matching: .any)["outcome-unknown"].exists)
        XCTAssertFalse(again.descendants(matching: .any)["outcome-rejected"].exists)
        again.terminate()
    }

    func testTypingClosedBeforeTheRestIsKept() {
        XCUIDevice.shared.orientation = .portrait
        let app = launch(fresh: true)
        let text = openSheet(app)
        text.tap()
        text.typeText(words)
        app.buttons["Close"].tap()
        XCTAssertTrue(app.buttons["typing-write"].waitForExistence(timeout: 5), "the sheet closed")
        assertKept(app)
    }

    func testTypingLeftInTheBackgroundBeforeTheRestIsKept() {
        XCUIDevice.shared.orientation = .portrait
        let app = launch(fresh: true)
        let text = openSheet(app)
        text.tap()
        text.typeText(words)
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackgroundSuspended, timeout: 10) || app.state == .runningBackground)
        assertKept(app)
    }
}
