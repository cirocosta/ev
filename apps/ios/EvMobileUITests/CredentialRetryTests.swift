import XCTest

/// A saved machine whose credential could not be read at launch (#1904):
/// the app says so and offers Try Again, rather than the page that pairs
/// a first machine or a machine contacted without its token, and a read
/// that then succeeds lists the machine. Fixtures only: the machine's
/// address answers nothing.
@MainActor
final class CredentialRetryTests: XCTestCase {
    func testAnUnreadableCredentialIsRetried() {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_CREDENTIAL_FIXTURE": "1", "EV_PHRASES": "off"]
        app.launch()
        let title = app.staticTexts["Couldn't Read This Machine's Credential"]
        XCTAssertTrue(title.waitForExistence(timeout: 10), "no retry page")
        XCTAssertFalse(app.textFields["connect-address"].exists, "offered to pair a first machine")
        let retry = app.buttons["credential-retry"]
        XCTAssertTrue(retry.exists)
        keep("1904-1-unreadable", of: app)
        // the fixture's keychain unlocks three seconds after the first read.
        Thread.sleep(forTimeInterval: 3.5)
        retry.tap()
        XCTAssertTrue(title.waitForNonExistence(timeout: 10), "the read did not recover")
        XCTAssertFalse(app.textFields["connect-address"].exists)
        keep("1904-2-recovered", of: app)
    }
}
