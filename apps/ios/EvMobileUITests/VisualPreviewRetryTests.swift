import XCTest

@MainActor
final class VisualPreviewRetryTests: XCTestCase {
    func testRetryRecoversWithoutMovingTheVisibleRow() {
        recovers(after: "1", saying: "Preview is busy")
    }

    /// A request lost to the network is not the server's refusal: the row
    /// offers the same retry, and the picture comes.
    func testALostRequestRecoversToo() {
        recovers(after: "offline", saying: "Preview could not be loaded")
    }

    private func recovers(after failure: String, saying words: String) {
        let app = XCUIApplication()
        app.launchEnvironment["EV_PREVIEW_RETRY_FIXTURE"] = failure
        app.launch()

        let retry = app.buttons["Retry Preview"]
        guard retry.waitForExistence(timeout: 10) else {
            return XCTFail("the visible row did not offer a retry after the stub filled its queue")
        }
        XCTAssertTrue(app.staticTexts[words].exists)
        let anchor = app.staticTexts["Preview fixture anchor"]
        let source = app.buttons["View Source"]
        XCTAssertTrue(anchor.isHittable)
        XCTAssertTrue(source.isHittable)
        let top = anchor.frame.maxY
        let bottom = source.frame.minY

        retry.tap()
        let preview = app.buttons["Open svg preview"]
        XCTAssertTrue(preview.waitForExistence(timeout: 10))
        XCTAssertTrue(preview.isHittable)
        XCTAssertFalse(retry.exists)
        XCTAssertEqual(anchor.frame.maxY, top, accuracy: 1, "the scroll anchor moved")
        XCTAssertEqual(source.frame.minY, bottom, accuracy: 1, "the row's bottom moved")
    }
}
