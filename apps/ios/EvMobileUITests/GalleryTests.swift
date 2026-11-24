import XCTest

/// The component gallery, section by section, in light, dark and large
/// type: screenshots kept with the result, to check the parts against the
/// design. No server.
@MainActor
final class GalleryTests: XCTestCase {
    func testEverySectionInEveryAppearance() {
        let sections = ["tokens", "tools", "plan", "agents", "voice", "jira", "jira-ticket", "jira-retry"]
        struct Look {
            var name: String
            var appearance: XCUIDevice.Appearance
            var size: String?
        }
        let looks = [
            Look(name: "light", appearance: .light), Look(name: "dark", appearance: .dark),
            Look(name: "large", appearance: .light, size: "UICTContentSizeCategoryAccessibilityL"),
        ]
        for look in looks {
            let (appearance, size) = (look.appearance, look.size)
            XCUIDevice.shared.appearance = appearance
            for section in sections {
                let app = XCUIApplication()
                app.launchEnvironment = ["EV_GALLERY": section]
                if let size {
                    app.launchArguments += ["-UIPreferredContentSizeCategoryName", size]
                }
                app.launch()
                XCTAssertTrue(app.otherElements["gallery-\(section)"].waitForExistence(timeout: 10)
                    || app.staticTexts.firstMatch.waitForExistence(timeout: 10))
                keep("\(section)-\(look.name)")
                app.swipeUp()
                keep("\(section)-\(look.name)-more")
                app.terminate()
            }
        }
        XCUIDevice.shared.appearance = .light
    }

    private func keep(_ name: String) {
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
}
