import UIKit
import XCTest

/// Comment on a Line in Changes, without a long-press (#1543), on the
/// gallery's fixture page: no server. The toolbar entry starts choosing,
/// an ordinary tap or the keyboard chooses a line, and the bar at the
/// bottom copies it or opens its comment. With the mode off, the rows
/// are as quiet as before: no buttons.
@MainActor
final class LineActionsTests: XCTestCase {
    private func launch(longLine: Bool = false) -> XCUIApplication {
        XCUIDevice.shared.orientation = .portrait
        XCUIDevice.shared.appearance = .light
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": "changes"]
        if longLine {
            app.launchEnvironment["EV_GALLERY_LONG_DIFF"] = "1"
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        }
        app.launch()
        return app
    }

    private func row(_ app: XCUIApplication, _ prefix: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH %@", prefix)).firstMatch
    }

    func testATapChoosesALineToCopyOrCommentOn() {
        let app = launch()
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

        // a removed line, by its old number, opens its comment.
        let removed = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Removed line 174'")).firstMatch
        removed.tap()
        XCTAssertEqual(status.label, "Line 174")
        XCTAssertTrue(removed.isSelected && !added.isSelected, "two lines chosen at once")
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
        continueAfterFailure = false
        let app = launch(longLine: true)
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
