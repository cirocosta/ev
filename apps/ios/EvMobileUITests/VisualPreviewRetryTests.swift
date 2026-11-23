import XCTest

@MainActor
final class VisualPreviewRetryTests: XCTestCase {
    func testRetryRecoversWithoutMovingTheVisibleRow() {
        let app = XCUIApplication()
        app.launchEnvironment["EV_PREVIEW_RETRY_FIXTURE"] = "1"
        app.launch()

        let retry = app.buttons["Retry Preview"]
        guard retry.waitForExistence(timeout: 10) else {
            return XCTFail("the visible row did not offer a retry after the stub filled its queue")
        }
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
