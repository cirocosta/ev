import XCTest

/// Live Voice with the keyboard open, on a real phone: the composer keeps
/// its text, focus and keyboard as a room starts and ends. Uses the demo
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
        composer.typeText("typing with voice off")
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        keep("1-voice-off-keyboard")

        app.buttons["Add"].firstMatch.tap()
        app.buttons["Live Voice"].firstMatch.tap()
        let live = app.buttons["live-voice"]
        XCTAssertTrue(live.waitForExistence(timeout: 10), "no live mic")
        sleep(3)
        keep("2-live-started")
        composer.tap()
        composer.typeText(" and with voice on")
        XCTAssertTrue(app.keyboards.firstMatch.exists, "the keyboard went away")
        XCTAssertEqual(composer.value as? String, "typing with voice off and with voice on")
        sleep(3)
        keep("3-live-keyboard")

        live.press(forDuration: 1)
        sleep(1)
        keep("4-live-menu")
        app.buttons["End Live Voice"].firstMatch.tap()
        XCTAssertTrue(live.waitForNonExistence(timeout: 5), "the room did not end")
        XCTAssertEqual(composer.value as? String, "typing with voice off and with voice on", "ending lost the text")
        keep("5-ended")
    }

    private func keep(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
