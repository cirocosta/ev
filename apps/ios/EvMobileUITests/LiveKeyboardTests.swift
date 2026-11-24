import XCTest

/// Live Voice with the keyboard open, on a real phone: the composer keeps
/// its focus and keyboard as a room starts, and its text, focus and
/// keyboard as it ends. Uses the demo
/// room, so nothing is spoken to a server and nothing is sent. Point it at
/// a session:
///
///     TEST_RUNNER_EV_URL=... TEST_RUNNER_EV_OPEN=<session> xcodebuild test ...
@MainActor
final class LiveKeyboardTests: XCTestCase {
    func testLiveVoiceKeepsTheKeyboard() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_OPEN")
        }
        XCUIDevice.shared.appearance = .dark
        defer { XCUIDevice.shared.appearance = .light }
        let app = XCUIApplication()
        app.launchEnvironment = [
            "EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session,
            "EV_ROOM_DEMO": "1", "EV_ROOM_SILENT": "1", "EV_PHRASES": "off",
        ]
        app.launch()
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 20), "no composer")
        composer.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        // the empty composer on the keyboard, for the keyboard-top match.
        keep("1-voice-off-empty")

        // a room starts from an empty field.
        app.buttons["Add"].firstMatch.tap()
        app.buttons["Live Voice"].firstMatch.tap()
        let live = app.buttons["live-voice"]
        XCTAssertTrue(live.waitForExistence(timeout: 10), "no live mic")
        sleep(3)
        keep("2-live-started")
        // no tap: a tap would give back focus the room took away.
        XCTAssertTrue(app.keyboards.firstMatch.exists, "starting the room dismissed the keyboard")
        XCTAssertTrue(focused(composer), "starting the room took the composer's focus")
        app.typeText("typing with voice on")
        XCTAssertEqual(composer.value as? String, "typing with voice on")
        sleep(3)
        keep("3-live-keyboard")

        live.press(forDuration: 1)
        sleep(1)
        keep("4-live-menu")
        app.buttons["End Live Voice"].firstMatch.tap()
        XCTAssertTrue(live.waitForNonExistence(timeout: 5), "the room did not end")
        XCTAssertEqual(composer.value as? String, "typing with voice on", "ending lost the text")
        keep("5-ended")
        XCTAssertTrue(app.keyboards.firstMatch.exists, "ending the room dismissed the keyboard")
        XCTAssertTrue(focused(composer), "ending the room took the composer's focus")
    }

    /// The element holds the keyboard's focus: what a tap would give it,
    /// read without tapping.
    private func focused(_ element: XCUIElement) -> Bool {
        (element.value(forKey: "hasKeyboardFocus") as? Bool) ?? false
    }

    private func keep(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
