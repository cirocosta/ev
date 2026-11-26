import XCTest

/// The component gallery, from fixtures; no server. By default each
/// section opens once and must show itself, not another section or any
/// screen at all, and the list here must be the gallery's own. The visual
/// matrix, every section in light, dark and large type with screenshots
/// kept, runs on demand (#1503): TEST_RUNNER_EV_GALLERY_VISUAL=1, and
/// TEST_RUNNER_EV_GALLERY_ONLY=a,b to capture only those sections.
@MainActor
final class GalleryTests: XCTestCase {
    static let all = [
        "tokens", "tools", "tool-details", "plan", "agents", "voice", "thinking", "diff", "changes", "jira",
        "jira-ticket",
        "jira-retry", "jira-stale", "jira-denied", "jira-tree", "github-stale-checks", "github-stale-item",
        "github-gone", "github-draft-unsaved", "github-draft-cleanup", "archive-blocked", "archive-moved",
        "archive-legacy", "question", "question-short", "recovered", "missed-steer", "sessions", "sessions-empty",
        "sessions-unreachable", "sessions-stale", "new-session", "composer", "composer-arriving", "github-warm",
        "github-warm-failed", "github-warm-loading", "github-warm-empty", "github-warm-spent", "github-warm-scroll",
        "github-warm-more",
        "errors", "github-draft-saving", "github-draft-typing",
    ]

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

    /// The whole gallery, opened once, has exactly the sections listed
    /// here: a section added there and not here fails, rather than going
    /// untested.
    func testTheListIsTheGallerysOwn() {
        // the simulator is shared: another run may have left it on its side.
        XCUIDevice.shared.orientation = .portrait
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "all"]
        app.launch()
        XCTAssertTrue(app.otherElements["gallery-tokens"].waitForExistence(timeout: 10))
        let shown = app.otherElements.matching(NSPredicate(format: "identifier BEGINSWITH 'gallery-'"))
            .allElementsBoundByIndex.map { String($0.identifier.dropFirst("gallery-".count)) }
        XCTAssertEqual(Set(shown), Set(Self.all))
        app.terminate()
    }

    func testEachSectionShowsItself() {
        XCUIDevice.shared.orientation = .portrait
        XCUIDevice.shared.appearance = .light
        for section in Self.all {
            open(section).terminate()
        }
    }

    /// The error line's dismiss is a full 44 point target level with the
    /// message's first line, and that target overlaps the row rather than
    /// growing it: the message starts right under its section's name.
    func testTheErrorDismissSitsBesideItsFirstLineWithoutGrowingTheRow() {
        XCUIDevice.shared.orientation = .portrait
        XCUIDevice.shared.appearance = .light
        let app = open("errors")
        let header = app.staticTexts["CANNOT CONNECT"]
        let reach = NSPredicate(format: "label CONTAINS %@", "Can't reach the server")
        let message = app.buttons.matching(reach).firstMatch
        let dismiss = app.buttons.matching(identifier: "error-dismiss").firstMatch
        XCTAssertTrue(header.exists && message.exists && dismiss.exists)
        XCTAssertGreaterThanOrEqual(dismiss.frame.width, 44)
        XCTAssertGreaterThanOrEqual(dismiss.frame.height, 44)
        // two lines: the x's centre is on the first, the upper half.
        XCTAssertGreaterThanOrEqual(dismiss.frame.midY, message.frame.minY)
        XCTAssertLessThanOrEqual(dismiss.frame.midY, message.frame.midY)
        // the section's own spacing (4 points) and no more above the words.
        XCTAssertLessThanOrEqual(message.frame.minY - header.frame.maxY, 6)
        app.terminate()
    }

    func testFileLookupShowsTheGlobAndKeepsTheRawArguments() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("tool-details")
        XCTAssertTrue(app.staticTexts["**/*.swift"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["Input"].exists)
        XCTAssertFalse(app.staticTexts["Output"].exists)
        let error = app.staticTexts["No such file or directory (os error 2)"].firstMatch
        XCTAssertTrue(error.exists)
        let raw = app.buttons["Raw Tool Details"].firstMatch
        XCTAssertTrue(raw.exists)
        raw.tap()
        app.buttons["Raw Arguments"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Raw Arguments"].waitForExistence(timeout: 5))
    }

    func testEverySectionInEveryAppearance() throws {
        let environment = ProcessInfo.processInfo.environment
        guard environment["EV_GALLERY_VISUAL"] == "1" else {
            throw XCTSkip("set TEST_RUNNER_EV_GALLERY_VISUAL=1 for the visual matrix")
        }
        var sections = Self.all
        if let only = environment["EV_GALLERY_ONLY"] {
            sections = only.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
                .filter { !$0.isEmpty }
            let unknown = sections.filter { !Self.all.contains($0) }
            guard !sections.isEmpty, unknown.isEmpty else {
                return XCTFail("EV_GALLERY_ONLY must name known sections, not \"\(only)\"")
            }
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
        // the simulator is shared: another run may have left it on its side.
        XCUIDevice.shared.orientation = .portrait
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
