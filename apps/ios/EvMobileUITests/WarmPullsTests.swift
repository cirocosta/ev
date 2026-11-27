import XCTest

/// The warm open pull request list (#1514) in the gallery: the real page
/// on scripted answers. Each state is checked, then kept as a screenshot
/// in light and dark.
@MainActor
final class WarmPullsTests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
    }

    override func tearDown() {
        XCUIDevice.shared.appearance = .light
    }

    private func open(_ section: String, size: String? = nil) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_GALLERY": section]
        if let size {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", size]
        }
        app.launch()
        XCTAssertTrue(app.otherElements["gallery-\(section)"].waitForExistence(timeout: 10))
        return app
    }

    private func badge(_ app: XCUIApplication) -> String {
        // the line and the text in it both carry the identifier.
        let badge = app.descendants(matching: .any)
            .matching(NSPredicate(format: "identifier == 'warm-freshness' AND label != ''")).firstMatch
        XCTAssertTrue(badge.waitForExistence(timeout: 5))
        return badge.label
    }

    private func check(_ section: String, _ test: (XCUIApplication) -> Void) {
        for (look, appearance) in [("light", XCUIDevice.Appearance.light), ("dark", .dark)] {
            XCUIDevice.shared.appearance = appearance
            let app = open(section)
            test(app)
            keep("\(section)-\(look)", of: app)
            app.terminate()
        }
    }

    func testCachedRowsStayWhileGitHubIsChecked() {
        check("github-warm") { app in
            XCTAssertTrue(app.buttons["item-1660"].waitForExistence(timeout: 5))
            XCTAssertTrue(badge(app).hasPrefix("Checking GitHub, last checked"), badge(app))
        }
    }

    func testAFailedCheckKeepsTheRowsAndSaysSo() {
        check("github-warm-failed") { app in
            let retry = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Tap to try again'")).firstMatch
            XCTAssertTrue(retry.waitForExistence(timeout: 5))
            XCTAssertTrue(app.buttons["item-1660"].exists, "the rows stay")
            XCTAssertTrue(badge(app).hasPrefix("May be out of date, checked"), badge(app))
        }
    }

    func testColdLoadingIsNotEmpty() {
        check("github-warm-loading") { app in
            XCTAssertEqual(badge(app), "Loading from GitHub")
            XCTAssertFalse(app.staticTexts["No Pull Requests"].exists)
        }
    }

    func testATrulyEmptyRepositorySaysSo() {
        check("github-warm-empty") { app in
            XCTAssertTrue(app.staticTexts["No Pull Requests"].waitForExistence(timeout: 5))
        }
    }

    func testAColdReadPastItsRetriesOffersTryAgain() {
        check("github-warm-spent") { app in
            // three paced retries: 1, 2 and 4 seconds.
            XCTAssertTrue(app.buttons["Try Again"].waitForExistence(timeout: 15))
            XCTAssertFalse(app.staticTexts["No Pull Requests"].exists)
        }
    }

    /// A fresh warm list does not check GitHub because its last row
    /// shows; Load More checks page 1, then pages on.
    func testLoadMoreChecksThenPages() {
        check("github-warm-more") { app in
            XCTAssertTrue(app.buttons["load-more"].waitForExistence(timeout: 5))
            XCTAssertTrue(badge(app).hasPrefix("Checked "), badge(app))
        }
        XCUIDevice.shared.appearance = .light
        let app = open("github-warm-more")
        let more = app.buttons["load-more"]
        XCTAssertTrue(more.waitForExistence(timeout: 5))
        more.tap()
        app.collectionViews.firstMatch.swipeUp()
        XCTAssertTrue(app.buttons["item-1656"].waitForExistence(timeout: 5), "page 2 came after the check")
        keep("github-warm-more-paged-light", of: app)
        app.terminate()
    }

    /// A stale warm list is checked as soon as it shows; the check comes
    /// back unchanged fifteen seconds after it shows while the list is scrolled.
    func testAnUnchangedCheckWhileScrolledKeepsTheRowInPlace() {
        XCUIDevice.shared.appearance = .light
        let app = open("github-warm-scroll")
        let list = app.collectionViews.firstMatch
        XCTAssertTrue(app.buttons["item-1660"].waitForExistence(timeout: 5))
        XCTAssertTrue(badge(app).hasPrefix("Checking GitHub"), badge(app))
        list.swipeUp(velocity: .slow)
        let row = app.buttons["item-1650"]
        XCTAssertTrue(row.waitForExistence(timeout: 2))
        let before = row.frame
        // the check answers fifteen seconds after the list showed.
        sleep(15)
        XCTAssertEqual(row.frame, before, "an unchanged check moves nothing")
        keep("github-warm-scroll-light", of: app)
        app.terminate()
    }

    func testAnUpdatedTimeWhileScrolledKeepsTheRowInPlace() {
        let app = open("github-warm-scroll-metadata")
        let list = app.collectionViews.firstMatch
        XCTAssertTrue(app.buttons["item-1660"].waitForExistence(timeout: 5))
        list.swipeUp(velocity: .slow)
        let row = app.buttons["item-1650"]
        XCTAssertTrue(row.waitForExistence(timeout: 2) && row.isHittable)
        let position = row.frame.minY
        let previous = row.label
        XCTAssertTrue(previous.contains("Updated"), previous)
        let format = Date.RelativeFormatStyle(presentation: .numeric, unitsStyle: .abbreviated)
        let updated = Date(timeIntervalSinceNow: -180).formatted(format)
        let newer = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label CONTAINS %@", updated), object: row)
        XCTAssertEqual(XCTWaiter.wait(for: [newer], timeout: 18), .completed)
        XCTAssertTrue(row.label.contains("Updated"), row.label)
        XCTAssertEqual(row.frame.minY, position, accuracy: 1)
        keep("github-warm-scroll-metadata-light", of: app)
    }

    func testTheUpdatedTimeIsReadableAtLargestTextSize() {
        let app = open("github-warm", size: "UICTContentSizeCategoryAccessibilityXXXL")
        let row = app.buttons["item-1660"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        XCTAssertTrue(row.label.contains("Updated"), row.label)
        keep("github-warm-updated-accessibility", of: app)
    }
}
