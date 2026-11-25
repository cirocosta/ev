import XCTest

@MainActor
extension XCTestCase {
    /// Keeps a screenshot in the result under `name`: of `app` when given,
    /// else of the whole screen, system UI included.
    func keep(_ name: String, of app: XCUIApplication? = nil) {
        let shot = XCTAttachment(screenshot: app?.screenshot() ?? XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
