import XCTest

extension GalleryTests {
    func testLinkedSessionsShowObservedGroupsAndNavigate() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("linked-sessions")
        app.buttons["Open Session Details"].tap()
        XCTAssertTrue(app.staticTexts["1 observed running"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["Waiting"].exists)
        XCTAssertTrue(app.staticTexts["Status unknown"].exists)
        let finished = app.buttons["Finished (1)"]
        XCTAssertTrue(finished.exists)
        let done = app.descendants(matching: .any)["linked-00000000000000000000000000000004"].firstMatch
        XCTAssertFalse(done.exists)
        let unavailable = app.descendants(matching: .any)["linked-00000000000000000000000000000003"].firstMatch
        XCTAssertTrue(unavailable.label.contains("Status unknown"))
        XCTAssertTrue(unavailable.label.contains("remote-machine"))
        XCTAssertFalse(app.buttons["linked-00000000000000000000000000000003"].exists)
        finished.tap()
        XCTAssertTrue(done.waitForExistence(timeout: 5))
        app.buttons["Finish running child"].tap()
        XCTAssertTrue(app.staticTexts["0 observed running"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Finished (2)"].exists)
        let reachable = app.buttons["linked-00000000000000000000000000000002"]
        XCTAssertTrue(reachable.waitForExistence(timeout: 10))
        XCTAssertTrue(reachable.label.contains("Check replay behavior"))
        XCTAssertTrue(reachable.label.contains("Waiting for answer"))
        reachable.tap()
        XCTAssertTrue(app.staticTexts["Opened child 2"].waitForExistence(timeout: 5))
    }

    func testLinkedSessionsAtLargestType() {
        XCUIDevice.shared.orientation = .portrait
        let app = open("linked-sessions", size: "UICTContentSizeCategoryAccessibilityXXXL", appearance: "light")
        app.buttons["Open Session Details"].tap()
        let sheet = app.scrollViews.firstMatch
        XCTAssertTrue(sheet.waitForExistence(timeout: 5))

        func reveal(_ row: XCUIElement, scrollingBack: Bool = false) {
            for _ in 0 ..< 10 {
                if row.exists, row.isHittable, sheet.frame.contains(row.frame) {
                    return
                }
                if scrollingBack {
                    sheet.swipeDown(velocity: .slow)
                } else {
                    sheet.swipeUp(velocity: .slow)
                }
            }
            XCTAssertTrue(row.exists && row.isHittable && sheet.frame.contains(row.frame), "could not reveal \(row)")
        }

        let rows = sheet.descendants(matching: .any)
        let remoteID = "linked-00000000000000000000000000000003"
        let remote = rows[remoteID].firstMatch
        reveal(remote)
        XCTAssertEqual(remote.label, "Unreachable worker, Status unknown, remote-machine")
        XCTAssertFalse(sheet.buttons[remoteID].exists)

        let finished = sheet.buttons["Finished (1)"]
        reveal(finished)
        let done = rows["linked-00000000000000000000000000000004"].firstMatch
        XCTAssertFalse(done.exists)
        finished.tap()
        reveal(done)
        XCTAssertTrue(done.label.contains("Finished review, Done"))

        let localID = "linked-00000000000000000000000000000002"
        reveal(rows[localID].firstMatch, scrollingBack: true)
        let local = sheet.buttons[localID]
        XCTAssertTrue(local.waitForExistence(timeout: 10))
        XCTAssertTrue(local.label.contains("Check replay behavior, Waiting for answer"))
        local.tap()
        XCTAssertTrue(app.staticTexts["Opened child 2"].waitForExistence(timeout: 5))
    }
}
