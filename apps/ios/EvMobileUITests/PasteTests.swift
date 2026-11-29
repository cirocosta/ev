import UIKit
import XCTest

/// Pasting into a session's composer: an image joins the draft's images,
/// as one picked from Photos does, and text still goes into the words.
/// Point it at a server and a session through the test runner's
/// environment:
///
///     TEST_RUNNER_EV_URL=http://127.0.0.1:7448 TEST_RUNNER_EV_TOKEN=... \
///     TEST_RUNNER_EV_OPEN=<session id> xcodebuild test ...
///
/// It uploads two small images to that session and sends nothing.
@MainActor
final class PasteTests: XCTestCase {
    func testModeShortcutsKeepCaretAndRequireExplicitSubmission() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_OPEN to run against a server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()
        let composer = app.descendants(matching: .any)["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 20))
        composer.tap()
        UIPasteboard.general.string = "/plan/notes"
        composer.typeKey("v", modifierFlags: .command)
        XCTAssertEqual(composer.value as? String, "/plan/notes")
        composer.typeKey("a", modifierFlags: .command)
        UIPasteboard.general.string = "/goal Write notes"
        composer.typeKey("v", modifierFlags: .command)
        composer.typeText("!")
        XCTAssertEqual(composer.value as? String, "Write notes!")
        XCTAssertTrue(app.buttons["Set Goal"].exists)
        XCTAssertFalse(app.buttons["Send"].exists)
    }

    /// Typed a key at a time, a word that starts like a command stays
    /// text and asks for no mode: `/plan` alone waits for its separator.
    func testATypedWordLikeACommandStaysText() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_OPEN to run against a server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()
        let composer = app.descendants(matching: .any)["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 20))
        composer.tap()
        for literal in ["/planner notes", "/goalkeeper notes"] {
            composer.typeText(literal)
            XCTAssertEqual(composer.value as? String, literal)
            XCTAssertFalse(app.buttons["Set Goal"].exists)
            XCTAssertFalse(app.descendants(matching: .any)["composer-mode-status"].exists, "no mode was asked for")
            let typed = (composer.value as? String ?? "").count
            composer.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: typed))
        }
    }

    func testPastingLiteralSlashPathIntoEmptyComposerFromEditMenu() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_OPEN to run against a server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()
        let composer = app.descendants(matching: .any)["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 20))
        composer.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        UIPasteboard.general.string = "/plan/notes"
        composer.press(forDuration: 1)
        let paste = app.menuItems["Paste"]
        XCTAssertTrue(paste.waitForExistence(timeout: 5), "no Paste action in the empty composer")
        paste.tap()
        XCTAssertTrue(waitForValue(composer, "/plan/notes"), "literal slash path became \(composer.value ?? "nil")")
        XCTAssertFalse(app.buttons["Set Goal"].exists)
        XCTAssertTrue(app.buttons["Send"].exists)
    }

    func testPastingAnImageAttachesItAndTextStillPastes() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_OPEN to run against a server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()

        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 20), "no composer")
        composer.tap()
        composer.typeText("look")
        let removes = app.buttons.matching(identifier: "Remove image")

        // a hardware keyboard's command-V.
        UIPasteboard.general.image = Self.image(.systemTeal)
        composer.typeKey("v", modifierFlags: .command)
        XCTAssertTrue(removes.firstMatch.waitForExistence(timeout: 20), "command-V attached no image")
        XCTAssertEqual(composer.value as? String, "look", "pasting an image changed the words")
        keep("1-command-v", of: app)

        // the edit menu's Paste.
        UIPasteboard.general.image = Self.image(.systemOrange)
        composer.press(forDuration: 1)
        let paste = app.menuItems["Paste"]
        XCTAssertTrue(paste.waitForExistence(timeout: 5), "no Paste in the edit menu")
        paste.tap()
        XCTAssertTrue(waitFor(removes, count: 2), "the edit menu's Paste attached no image")
        keep("2-edit-menu", of: app)

        // text is pasted as text, and attaches nothing.
        UIPasteboard.general.string = " here"
        composer.typeKey("v", modifierFlags: .command)
        XCTAssertTrue(waitForValue(composer, "look here"), "text did not paste; got \(composer.value ?? "")")
        XCTAssertEqual(removes.count, 2)
    }

    private static func image(_ color: UIColor) -> UIImage {
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        return UIGraphicsImageRenderer(size: CGSize(width: 64, height: 48), format: format).image { context in
            color.setFill()
            context.fill(CGRect(x: 0, y: 0, width: 64, height: 48))
        }
    }

    private func waitFor(_ query: XCUIElementQuery, count: Int) -> Bool {
        let deadline = Date().addingTimeInterval(20)
        while Date() < deadline {
            if query.count == count {
                return true
            }
            RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        }
        return false
    }

    private func waitForValue(_ element: XCUIElement, _ value: String) -> Bool {
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline {
            if element.value as? String == value {
                return true
            }
            RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        }
        return false
    }
}
