import XCTest

/// Puts the widget on the Home Screen, as a person does, and photographs
/// it there: the one place a widget is really seen. Changes the Home
/// Screen it runs on, so it runs only when asked (`TEST_RUNNER_EV_WIDGET=1`).
/// The steps are the system's and are found by their labels.
@MainActor
final class HomeScreenTests: XCTestCase {
    func testTheWidgetGoesOnTheHomeScreen() throws {
        guard ProcessInfo.processInfo.environment["EV_WIDGET"] != nil else {
            throw XCTSkip("set TEST_RUNNER_EV_WIDGET=1; this changes the Home Screen")
        }
        let board = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        // whatever happens, the Home Screen is left as a Home Screen.
        addTeardownBlock { @MainActor in XCUIDevice.shared.press(.home) }
        XCUIDevice.shared.press(.home)
        XCUIDevice.shared.press(.home)
        // an empty stretch of the page, held until the icons jiggle.
        board.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.72)).press(forDuration: 2)
        say(board, "editing")
        let edit = board.buttons["Edit"]
        XCTAssertTrue(edit.waitForExistence(timeout: 5), "the Home Screen is not being edited")
        edit.tap()
        let add = board.buttons["Add Widget"]
        XCTAssertTrue(add.waitForExistence(timeout: 5), "no Add Widget")
        add.tap()
        let search = board.searchFields.firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 10), "no widget gallery")
        search.tap()
        search.typeText("ev")
        say(board, "gallery")
        let ours = board.cells.matching(NSPredicate(format: "label ==[c] 'ev'")).firstMatch
        XCTAssertTrue(ours.waitForExistence(timeout: 10), "ev is not in the gallery")
        ours.tap()
        let place = board.buttons.matching(NSPredicate(format: "label CONTAINS 'Add Widget'")).firstMatch
        XCTAssertTrue(place.waitForExistence(timeout: 10), "no way to add it")
        say(board, "preview")
        place.tap()
        let done = board.buttons["Done"]
        if done.waitForExistence(timeout: 5) {
            done.tap()
        }
        sleep(2)
        say(board, "placed")
    }

    /// Keeps a picture of the screen and prints what can be pressed.
    private func say(_ board: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = "home-\(name)"
        shot.lifetime = .keepAlways
        add(shot)
        print("HOME \(name):", board.buttons.allElementsBoundByIndex.prefix(40).map(\.label))
    }
}
