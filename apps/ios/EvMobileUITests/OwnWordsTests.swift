import XCTest

/// A person sees the words they write in a question's sheet: the field
/// grows with them, and its end stays above the button that sends them.
@MainActor
final class OwnWordsTests: XCTestCase {
    func testALongReplyToACardStaysInView() {
        write(in: "question-card", field: "async-own-words-0", send: "async-send")
    }

    func testALongAnswerStaysInView() {
        write(in: "question", field: "own-words-0", send: "send-answer")
    }

    private func write(in gallery: String, field: String, send: String) {
        let app = XCUIApplication()
        app.launchEnvironment["EV_GALLERY"] = gallery
        app.launch()
        let words = app.descendants(matching: .any)[field].firstMatch
        XCTAssertTrue(words.waitForExistence(timeout: 10), "the field shows without pulling the sheet up")
        words.tap()
        words.typeText(
            "Close the first two as completed, each with a comment that names its commit and its test. "
                + "Keep the third open: change its title so that it covers only what is left, the idle timer "
                + "that no one starts after a restart, and say so in a comment that links to this answer."
        )
        let button = app.buttons[send].firstMatch
        let inView = NSPredicate { _, _ in words.exists && words.frame.maxY <= button.frame.minY + 1 }
        let result = XCTWaiter.wait(for: [XCTNSPredicateExpectation(predicate: inView, object: nil)], timeout: 5)
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.lifetime = .keepAlways
        add(shot)
        XCTAssertEqual(result, .completed, "field \(words.frame) under the button \(button.frame)")
    }
}
