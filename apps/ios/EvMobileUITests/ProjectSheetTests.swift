import XCTest

@MainActor
final class ProjectSheetTests: XCTestCase {
    func testNewProjectFocusesItsNameFromBothEntryPoints() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL to a paired test server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? ""]
        app.launch()

        let project = app.buttons["No project"].firstMatch
        XCTAssertTrue(project.waitForExistence(timeout: 15))
        project.tap()
        app.buttons["New Project…"].firstMatch.tap()
        checkName(in: app, text: "From the composer")
        app.buttons["Cancel"].firstMatch.tap()

        app.navigationBars.buttons.firstMatch.tap()
        app.navigationBars.buttons.firstMatch.tap()
        let create = app.buttons["New Project"].firstMatch
        XCTAssertTrue(create.waitForExistence(timeout: 10))
        create.tap()
        checkName(in: app, text: "From the library")
    }

    private func checkName(in app: XCUIApplication, text: String) {
        let name = app.textFields["project-name"].firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 10))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        app.typeText(text)
        XCTAssertEqual(name.value as? String, text)
    }
}
