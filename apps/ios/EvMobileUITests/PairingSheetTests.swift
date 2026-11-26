import XCTest

/// Pairing a second machine from a link while a draft is open on the
/// first (#1541): the Add Machine sheet closes over the same page, with
/// the draft as it was, and the new machine is there to choose. Needs two
/// throwaway servers, passed with the `TEST_RUNNER_` prefix:
///
///     TEST_RUNNER_EV_PAIR_A=http://127.0.0.1:17611,<token>
///     TEST_RUNNER_EV_PAIR_B=http://127.0.0.1:17612,<token>
///
/// It pairs B for real, so it writes the app's saved machines and B's
/// token, and removes B again at the end. Run it only where the app's
/// saved machines are disposable or put back afterwards.
@MainActor
final class PairingSheetTests: XCTestCase {
    private func servers() throws -> (a: [Substring], b: [Substring]) {
        let env = ProcessInfo.processInfo.environment
        guard let a = env["EV_PAIR_A"]?.split(separator: ","), let b = env["EV_PAIR_B"]?.split(separator: ","),
              a.count == 2, b.count == 2
        else { throw XCTSkip("set TEST_RUNNER_EV_PAIR_A and TEST_RUNNER_EV_PAIR_B to url,token of two servers") }
        return (a, b)
    }

    /// The app on A's new session page with a draft, and B's pairing link
    /// opened over it, as the camera opens one.
    private func draftThenLink(a: [Substring], b: [Substring]) throws -> (XCUIApplication, XCUIElement) {
        XCUIDevice.shared.orientation = .portrait
        XCUIDevice.shared.appearance = .light
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": String(a[0]), "EV_TOKEN": String(a[1])]
        app.launch()
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 20), "no new session page")
        composer.tap()
        composer.typeText("keep this draft")
        XCTAssertEqual(composer.value as? String, "keep this draft")
        var link = URLComponents()
        link.scheme = "ev"
        link.host = "connect"
        link.queryItems = [
            URLQueryItem(name: "url", value: String(b[0])),
            URLQueryItem(name: "token", value: String(b[1])),
        ]
        try XCUIDevice.shared.system.open(XCTUnwrap(link.url))
        // the system may ask before it hands a link to the app.
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        if springboard.buttons["Open"].waitForExistence(timeout: 3) {
            springboard.buttons["Open"].tap()
        }
        return (app, composer)
    }

    /// Closing the sheet without pairing returns to the draft too.
    func testClosingAddMachineKeepsTheDraft() throws {
        let (a, b) = try servers()
        let (app, composer) = try draftThenLink(a: a, b: b)
        let connect = app.buttons["Connect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 10), "the link did not open Add Machine")
        app.navigationBars["Add Machine"].buttons.firstMatch.tap()
        XCTAssertTrue(connect.waitForNonExistence(timeout: 10), "the sheet did not close")
        XCTAssertEqual(composer.value as? String, "keep this draft", "closing Add Machine lost the draft")
    }

    func testPairingAnotherMachineKeepsTheDraft() throws {
        let (a, b) = try servers()
        let (app, composer) = try draftThenLink(a: a, b: b)
        let connect = app.buttons["Connect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 10), "the link did not open Add Machine")
        keep("1-add-machine", of: app)
        XCUIDevice.shared.appearance = .dark
        // the change of look animates: the shot waits until it is drawn.
        Thread.sleep(forTimeInterval: 2)
        keep("1-add-machine-dark", of: app)
        XCUIDevice.shared.appearance = .light
        connect.tap()
        XCTAssertTrue(connect.waitForNonExistence(timeout: 20), "the sheet did not close after pairing")

        // the same page, with its draft, and B to choose.
        XCTAssertTrue(composer.waitForExistence(timeout: 5), "the new session page went")
        XCTAssertEqual(composer.value as? String, "keep this draft", "pairing B lost the draft on A")
        keep("2-back-with-draft", of: app)
        let chip = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Least busy'")).firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 5), "no machine chip")
        chip.tap()
        let port = URL(string: String(b[0]))?.port ?? 0
        let offered = app.buttons.matching(NSPredicate(format: "label ENDSWITH %@", ":\(port)")).firstMatch
        XCTAssertTrue(offered.waitForExistence(timeout: 10), "B is not offered on the new session page")
        keep("3-b-offered", of: app)
        app.buttons.matching(NSPredicate(format: "label == 'Least busy'")).firstMatch.tap()

        // put B away again: back to the library, and remove it.
        let back = app.navigationBars.buttons.element(boundBy: 0)
        back.tap()
        app.navigationBars.buttons.element(boundBy: 0).tap()
        let card = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", ":\(port)")).firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 10), "B is not in the library")
        card.swipeLeft()
        app.buttons["Remove"].tap()
        app.buttons["Remove Machine"].firstMatch.tap()
        XCTAssertTrue(card.waitForNonExistence(timeout: 10), "B stayed after its removal")
        XCTAssertTrue(app.navigationBars["ev"].exists, "removing B left the library")
    }
}
