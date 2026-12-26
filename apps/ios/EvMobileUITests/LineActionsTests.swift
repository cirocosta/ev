import UIKit
import XCTest

/// Comment on a Line in Changes, without a long-press (#1543), on the
/// gallery's fixture page: no server. The toolbar entry starts choosing,
/// an ordinary tap or the keyboard chooses a line, and the bar at the
/// bottom copies it or opens its comment. With the mode off, the rows
/// are as quiet as before: no buttons.
@MainActor
final class LineActionsTests: XCTestCase {
    private func launch(
        longLine: Bool = false, accessibility: Bool = false, baseline: Bool = false,
        orientation: UIDeviceOrientation = .portrait
    ) -> XCUIApplication {
        XCUIDevice.shared.orientation = orientation
        XCUIDevice.shared.appearance = .light
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "changes"]
        if longLine {
            app.launchEnvironment["EV_GALLERY_LONG_DIFF"] = "1"
        }
        if baseline {
            app.launchEnvironment["EV_GALLERY_DIFF_BASELINE"] = "1"
        }
        if accessibility || longLine {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        }
        app.launch()
        return app
    }

    private func row(_ app: XCUIApplication, _ prefix: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH %@", prefix)).firstMatch
    }

    func testATapChoosesALineToCopyOrCommentOn() {
        checkShortLineActions(accessibility: false)
    }

    func testAccessibilityLineActionsKeepBothSides() {
        checkShortLineActions(accessibility: true)
    }

    private func checkShortLineActions(accessibility: Bool) {
        let app = launch(accessibility: accessibility)
        let choose = app.buttons["line-choose"]
        XCTAssertTrue(choose.waitForExistence(timeout: 15), "no Comment on a Line in the toolbar")
        XCTAssertEqual(choose.label, "Comment on a Line")
        // off: a line is text, not a button, and there is no bar.
        XCTAssertTrue(row(app, "Added line 174").waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Added line'")).firstMatch.exists)
        XCTAssertFalse(app.buttons["line-copy"].exists)

        choose.tap()
        let status = app.staticTexts["line-status"]
        XCTAssertTrue(status.waitForExistence(timeout: 5))
        XCTAssertEqual(status.label, "Tap a line")
        XCTAssertFalse(app.buttons["line-comment"].isEnabled, "Comment before a line was chosen")
        XCTAssertFalse(app.buttons["line-copy"].isEnabled)
        keep("1-choosing", of: app)

        // an added line, chosen by tap, and copied.
        let added = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Added line 174'")).firstMatch
        XCTAssertTrue(added.waitForExistence(timeout: 5), "an added line is not a button while choosing")
        added.tap()
        XCTAssertEqual(status.label, "Line 174")
        XCTAssertTrue(added.isSelected, "the chosen line does not say it is selected")
        UIPasteboard.general.items = []
        app.buttons["line-copy"].tap()
        XCTAssertTrue(app.buttons["Copied"].waitForExistence(timeout: 5), "Copy Line did not say it copied")
        XCTAssertTrue(UIPasteboard.general.hasStrings, "Copy Line put nothing on the pasteboard")
        keep("2-chosen-copied", of: app)
        XCUIDevice.shared.appearance = .dark
        // the change of look animates: the shot waits until it is drawn.
        Thread.sleep(forTimeInterval: 2)
        keep("2-chosen-copied-dark", of: app)
        XCUIDevice.shared.appearance = .light

        checkCommentSides(in: app, status: status, added: added, accessibility: accessibility)
    }

    private func checkCommentSides(
        in app: XCUIApplication, status: XCUIElement, added: XCUIElement, accessibility: Bool
    ) {
        // a removed line, by its old number, opens its comment.
        let removed = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Removed line 174'")).firstMatch
        if accessibility {
            // The earlier tall row can sit under the pinned file header after copying the next row.
            let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.43))
            let end = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.63))
            start.press(forDuration: 0.05, thenDragTo: end)
        }
        XCTAssertTrue(removed.waitForExistence(timeout: 5))
        keep("before-old-side-selection", of: app)
        removed.tap()
        XCTAssertEqual(status.label, "Line 174")
        XCTAssertEqual(status.value as? String, "Removed")
        if removed.exists {
            XCTAssertTrue(removed.isSelected)
        }
        if added.exists {
            XCTAssertFalse(added.isSelected, "two lines chosen at once")
        }
        XCTAssertTrue(app.buttons["Copy Line"].exists, "Copied stayed on another line")
        app.buttons["line-comment"].tap()
        XCTAssertTrue(
            app.navigationBars["Comment on Line 174"].waitForExistence(timeout: 5),
            "Comment did not open the line's comment"
        )
        let code = app.staticTexts["line-comment-code"]
        XCTAssertTrue(app.staticTexts["Line 174, as it was"].exists)
        XCTAssertTrue(code.label.contains("@State private var annotations"), code.label)
        keep("3-comment-sheet", of: app)

        app.buttons["Close"].tap()
        added.tap()
        app.buttons["line-comment"].tap()
        XCTAssertTrue(app.staticTexts["Line 174, as it is now"].waitForExistence(timeout: 5))
        XCTAssertTrue(code.label.contains("Whether the lines above the first error are shown."), code.label)
        keep("4-comment-sheet-new-side", of: app)
    }

    func testLongLineCommentHasABoundedExcerptAtLargestType() {
        checkLongLine(.portrait)
    }

    func testLongLineCommentInLandscape() {
        defer { XCUIDevice.shared.orientation = .portrait }
        checkLongLine(.landscapeLeft)
    }

    private func checkLongLine(_ orientation: UIDeviceOrientation) {
        continueAfterFailure = false
        let app = launch(longLine: true, orientation: orientation)
        let choose = app.buttons["line-choose"]
        XCTAssertTrue(choose.waitForExistence(timeout: 15))
        choose.tap()
        let added = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Added line 174'")).firstMatch
        XCTAssertTrue(added.waitForExistence(timeout: 10))
        added.tap()
        UIPasteboard.general.items = []
        app.buttons["line-copy"].tap()
        XCTAssertTrue(app.buttons["Copied"].waitForExistence(timeout: 5))
        XCTAssertTrue(UIPasteboard.general.hasStrings)
        app.buttons["line-comment"].tap()
        let path = app.staticTexts["line-comment-path"]
        XCTAssertTrue(path.waitForExistence(timeout: 5))
        XCTAssertEqual(path.label, "apps/ios/EvMobile/GitHub/CheckPages.swift")
        XCTAssertTrue(app.staticTexts["Line 174, as it is now"].exists)
        let code = app.staticTexts["line-comment-code"].label
        XCTAssertTrue(code.hasPrefix("const config=") && code.hasSuffix("…"))
        XCTAssertLessThanOrEqual(code.utf8.count, 512)
        keep("inline-comment-large-type-long-line", of: app)
    }

    func testAccessibilityPinnedFileDetailsAcrossRotation() {
        defer { XCUIDevice.shared.orientation = .portrait }
        continueAfterFailure = false
        let app = launch(accessibility: true, baseline: true)
        XCTAssertTrue(row(app, "Added line 41").waitForExistence(timeout: 10))
        keep("short-ax5-portrait", of: app)
        app.buttons["line-choose"].tap()
        let line = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Added line 41")).firstMatch
        line.tap()
        XCTAssertTrue(line.isSelected)
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(line.isSelected)
        keepScreen("short-ax5-landscape-selected")

        checkRenamedFileDetails(in: app)
        app.buttons["Jump to File"].tap()
        app.buttons["parse.rs"].tap()
        XCTAssertTrue(line.isSelected)

        app.buttons["line-done"].tap()
        app.buttons["Jump to File"].tap()
        app.buttons["renamed_parser.rs"].tap()
        let start = app.coordinate(withNormalizedOffset: CGVector(dx: 0.52, dy: 0.79))
        let end = app.coordinate(withNormalizedOffset: CGVector(dx: 0.52, dy: 0.47))
        start.press(forDuration: 0.05, thenDragTo: end, withVelocity: .slow, thenHoldForDuration: 0.3)
        keepScreen("renamed-ax5-landscape-after-hunk")
    }

    private func checkRenamedFileDetails(in app: XCUIApplication) {
        app.buttons["Jump to File"].tap()
        app.buttons["renamed_parser.rs"].tap()
        let renamed = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "renamed from src/")).firstMatch
        XCTAssertTrue(renamed.waitForExistence(timeout: 5))
        keepScreen("renamed-ax5-landscape-pinned")
        let details = app.buttons.matching(
            NSPredicate(format: "label == %@", "File details for renamed_parser.rs")
        ).firstMatch
        XCTAssertTrue(details.waitForExistence(timeout: 5))
        details.tap()
        let current = app.buttons["diff-current-path-toggle"]
        let previous = app.buttons["diff-previous-path-toggle"]
        let currentPath = "src/" + String(repeating: "exceptionally-long-directory/", count: 6)
            + "renamed_parser.rs"
        let previousPath = "src/" + String(repeating: "previous-long-directory/", count: 6) + "old_parser.rs"
        let currentText = app.staticTexts.matching(NSPredicate(
            format: "identifier == %@ AND label == %@", "diff-current-path-toggle", currentPath
        )).firstMatch
        let previousText = app.staticTexts.matching(NSPredicate(
            format: "identifier == %@ AND label == %@", "diff-previous-path-toggle", previousPath
        )).firstMatch
        XCTAssertTrue(current.waitForExistence(timeout: 5))
        XCTAssertTrue(current.isHittable)
        XCTAssertTrue(previous.isHittable)
        XCTAssertFalse(currentText.exists)
        XCTAssertFalse(previousText.exists)
        let collapsedPreviousFrame = previous.frame
        keepScreen("renamed-ax5-landscape-details")
        current.tap()
        XCTAssertTrue(currentText.waitForExistence(timeout: 5))
        current.tap()
        XCTAssertFalse(currentText.exists)
        let settled = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in
            previous.isHittable && abs(previous.frame.minY - collapsedPreviousFrame.minY) < 1
        }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [settled], timeout: 5), .completed)
        previous.tap()
        XCTAssertTrue(previousText.waitForExistence(timeout: 5))
        previous.tap()
        checkCopiedPath(currentPath, from: current, in: app)
        XCTAssertTrue(details.waitForExistence(timeout: 5))
        details.tap()
        checkCopiedPath(previousPath, from: previous, in: app)
        XCTAssertEqual(renamed.value as? String, "Shown")
    }

    private func checkCopiedPath(_ path: String, from row: XCUIElement, in app: XCUIApplication) {
        UIPasteboard.general.items = []
        row.press(forDuration: 0.8)
        let copy = app.buttons["Copy Path"].firstMatch
        XCTAssertTrue(copy.waitForExistence(timeout: 5))
        copy.tap()
        app.buttons["Close"].tap()

        // The runner cannot read another app's pasteboard. Paste in ev,
        // where the copy originated, without sending the comment.
        app.buttons["line-comment"].tap()
        let editor = app.textViews["composer-text"]
        XCTAssertTrue(editor.waitForExistence(timeout: 5))
        editor.tap()
        editor.press(forDuration: 1)
        let paste = app.menuItems["Paste"]
        XCTAssertTrue(paste.waitForExistence(timeout: 5))
        paste.tap()
        XCTAssertEqual(editor.value as? String, path)
        editor.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: path.count))
        app.buttons["Close"].tap()
    }

    private func keepScreen(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    /// The mode passes the system's accessibility audit: each line is a
    /// labelled control. Not its hit region: a diff's line is a line of
    /// footnote type, as dense as without the mode. Not contrast either:
    /// the audit fails the system's own glass toolbar text over the diff.
    func testChoosingPassesTheAudit() throws {
        let app = launch()
        let choose = app.buttons["line-choose"]
        XCTAssertTrue(choose.waitForExistence(timeout: 15))
        choose.tap()
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Added line 174'")).firstMatch.tap()
        try app.performAccessibilityAudit(for: [.sufficientElementDescription]) { issue in
            let mine = issue.element?.identifier.hasPrefix("line-") == true
                || issue.element?.label.contains(" line ") == true
            if mine {
                print(
                    "AUDIT \(issue.compactDescription) | \(issue.element?.label ?? "") | \(issue.detailedDescription)"
                )
            }
            // the gallery's own section titles are not the page's.
            return !mine
        }
    }
}
