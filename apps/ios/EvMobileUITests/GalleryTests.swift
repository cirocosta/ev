import XCTest

/// The component gallery, from fixtures; no server. By default each
/// section opens once and must show itself, not another section or any
/// screen at all. The visual matrix, every section in light, dark and
/// large type with screenshots kept, runs on demand (#1503):
/// TEST_RUNNER_EV_GALLERY_VISUAL=1, and TEST_RUNNER_EV_GALLERY_ONLY=a,b
/// to capture only those sections.
@MainActor
final class GalleryTests: XCTestCase {
    static let all = [
        "tokens", "tools", "plan", "agents", "voice", "thinking", "diff", "jira", "jira-ticket", "jira-retry",
        "jira-stale", "jira-denied", "jira-tree", "archive-blocked", "archive-moved", "archive-legacy",
        "question", "question-short",
    ]

    private var sections: [String] {
        ProcessInfo.processInfo.environment["EV_GALLERY_ONLY"]
            .map { $0.split(separator: ",").map(String.init) } ?? Self.all
    }

    /// Opens `section` and fails unless that section, and only it, shows.
    private func open(_ section: String, size: String? = nil) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": section]
        if let size {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", size]
        }
        app.launch()
        XCTAssertTrue(
            app.otherElements["gallery-\(section)"].waitForExistence(timeout: 10), "\(section) did not show itself"
        )
        let others = app.otherElements.matching(NSPredicate(
            format: "identifier BEGINSWITH 'gallery-' AND identifier != %@", "gallery-\(section)"
        ))
        XCTAssertEqual(others.count, 0, "\(section) showed another section")
        return app
    }

    func testEachSectionShowsItself() {
        XCUIDevice.shared.appearance = .light
        for section in sections {
            open(section).terminate()
        }
    }

    func testEverySectionInEveryAppearance() throws {
        guard ProcessInfo.processInfo.environment["EV_GALLERY_VISUAL"] != nil else {
            throw XCTSkip("set TEST_RUNNER_EV_GALLERY_VISUAL=1 for the visual matrix")
        }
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
            XCUIDevice.shared.appearance = look.appearance
            for section in sections {
                let app = open(section, size: look.size)
                keep("\(section)-\(look.name)")
                app.swipeUp()
                keep("\(section)-\(look.name)-more")
                app.terminate()
            }
        }
        XCUIDevice.shared.appearance = .light
    }
}
