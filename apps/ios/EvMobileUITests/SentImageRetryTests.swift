import XCTest

/// A sent image whose first read failed comes on Retry, with exactly one
/// more request to the blob route (#1773).
@MainActor
final class SentImageRetryTests: XCTestCase {
    func testRetryAsksOnceMoreAndShowsTheImage() {
        let app = XCUIApplication()
        app.launchEnvironment["EV_SENT_IMAGE_FIXTURE"] = "1"
        app.launch()

        let requests = app.staticTexts["sent-image-requests"]
        let unavailable = app.descendants(matching: .any)["Sent image unavailable"]
        XCTAssertTrue(unavailable.waitForExistence(timeout: 10), "the failed read was not labeled")
        XCTAssertEqual(requests.label, "blob requests: 1")

        // the tile combines its words and Retry: Retry is its lower part.
        if app.buttons["Retry"].exists {
            app.buttons["Retry"].tap()
        } else {
            unavailable.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.85)).tap()
        }

        let image = app.buttons["Sent image"]
        XCTAssertTrue(image.waitForExistence(timeout: 10), "the retried read did not show the image")
        XCTAssertFalse(unavailable.exists)
        // settle: a second retry or a duplicate read would show here.
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(requests.label, "blob requests: 2")
    }
}
