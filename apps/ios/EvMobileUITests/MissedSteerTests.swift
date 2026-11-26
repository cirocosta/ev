import XCTest

/// A steer for a turn that ended, an image and no words, while the next
/// turn runs (#1559): the bar says its turn ended and offers Edit; Edit
/// hands the image back, After This Turn can be chosen for it, and Send
/// queues it, by the person. Gallery fixture; no server.
@MainActor
final class MissedSteerTests: XCTestCase {
    func testAMissedSteerIsQueuedByThePerson() {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "missed-steer"]
        app.launch()
        let sent = app.staticTexts["gallery-sent"].firstMatch
        XCTAssertTrue(sent.waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["Its turn ended"].waitForExistence(timeout: 5), "the refusal is said")
        XCTAssertTrue(app.staticTexts["Edit it to send After This Turn."].exists, "and how to recover")
        XCTAssertEqual(sent.label, "sent: steer", "only the steer went; nothing queued by itself")
        keep("1-refused", of: app)
        app.buttons["Edit"].firstMatch.tap()
        let timing = app.buttons["send-mode"].firstMatch
        XCTAssertTrue(timing.waitForExistence(timeout: 5))
        timing.tap()
        let after = app.buttons["After This Turn"].firstMatch
        XCTAssertTrue(after.waitForExistence(timeout: 5), "an image-only draft can wait for the turn")
        after.tap()
        keep("2-edited", of: app)
        XCTAssertEqual(sent.label, "sent: steer", "Edit sends nothing")
        app.buttons["Send"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["sent: queue"].waitForExistence(timeout: 5), "queued, by the person")
        keep("3-queued", of: app)
    }
}
