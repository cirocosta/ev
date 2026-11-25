import XCTest

/// The strip between the composer and the software keyboard (#1339): a
/// session's composer focused, in dark and in light appearance, kept as
/// screenshots to compare. Needs a software keyboard, so a physical phone,
/// and a session of a throwaway server:
///
///     TEST_RUNNER_EV_SEAM=url,token,session xcodebuild test ...
@MainActor
final class KeyboardSeamTests: XCTestCase {
    func testTheComposerMeetsTheKeyboard() throws {
        guard let spec = ProcessInfo.processInfo.environment["EV_SEAM"] else {
            throw XCTSkip("set TEST_RUNNER_EV_SEAM=url,token,session of a throwaway server")
        }
        let parts = spec.split(separator: ",").map(String.init)
        guard parts.count == 3 else { throw XCTSkip("EV_SEAM is url,token,session") }
        // the phone's own appearance is put back after.
        let original = XCUIDevice.shared.appearance
        defer { XCUIDevice.shared.appearance = original == .unspecified ? .light : original }
        for appearance in [XCUIDevice.Appearance.dark, .light] {
            XCUIDevice.shared.appearance = appearance
            let app = XCUIApplication()
            app.launchEnvironment = [
                "EV_URL": "\(parts[0])#throwaway", "EV_TOKEN": parts[1], "EV_OPEN": parts[2], "EV_PHRASES": "off",
            ]
            app.launch()
            let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
            XCTAssertTrue(composer.waitForExistence(timeout: 30))
            composer.tap()
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 10), "no software keyboard")
            sleep(1)
            keep("seam-\(appearance == .dark ? "dark" : "light")", of: app)
            app.terminate()
        }
    }
}
