import XCTest

/// Uses the app as a person does, on a phone that cannot reach the Mac's
/// files: starts a session from the home page with a model and a
/// repository, sends `EV_USE_PROMPT`, follows it for `EV_USE_SECONDS`, and
/// keeps a picture of each step in the result. Runs only when asked
/// (`TEST_RUNNER_EV_USE_PROMPT`), since it sends a real prompt.
@MainActor
final class UseTests: XCTestCase {
    func testStartASessionAndFollowIt() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let prompt = env["EV_USE_PROMPT"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_USE_PROMPT")
        }
        let model = env["EV_USE_MODEL"] ?? "gpt-6.2-sol"
        let repository = env["EV_USE_REPOSITORY"] ?? "ev · main"
        let seconds = Double(env["EV_USE_SECONDS"] ?? "240") ?? 240
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? ""]
        app.launch()
        XCTAssertTrue(app.staticTexts["What would you like to do?"].waitForExistence(timeout: 30), "not the home page")
        keep(app, "home")

        // the model, from the title's menu: a tap where the title is.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.09)).tap()
        let pick = app.buttons[model].firstMatch
        XCTAssertTrue(pick.waitForExistence(timeout: 10), "no \(model) in the model menu")
        pick.tap()

        let place = app.buttons["Repository"].firstMatch
        if place.waitForExistence(timeout: 5) {
            place.tap()
            let chosen = app.buttons[repository].firstMatch
            if chosen.waitForExistence(timeout: 5) {
                chosen.tap()
            }
            // the menu stays open for more choices: a tap away closes it.
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3)).tap()
        }
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 10), "no composer")
        composer.tap()
        composer.typeText(prompt)
        keep(app, "typed")
        app.buttons["Start"].firstMatch.tap()

        let state = app.descendants(matching: .any)["session-state"].firstMatch
        XCTAssertTrue(state.waitForExistence(timeout: 60), "the session did not open")
        let start = Date()
        var shot = 0
        while Date().timeIntervalSince(start) < seconds {
            sleep(30)
            shot += 1
            keep(app, "session-\(shot)")
            print("USE state at \(Int(Date().timeIntervalSince(start)))s:", state.value as? String ?? "")
            if let value = state.value as? String, value.hasPrefix("idle"), shot > 1 {
                break
            }
        }
        keep(app, "end")
    }

    private func keep(_: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
