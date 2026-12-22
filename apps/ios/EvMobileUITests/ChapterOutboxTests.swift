import XCTest

/// The fixture answers as two chapters of the same assistant. No provider
/// is called: it loses A's submit reply and exposes B in place of closed A.
@MainActor
final class ChapterOutboxTests: XCTestCase {
    func testNewerChapterDoesNotReplaceUnsettledOriginal() async throws {
        guard let address = ProcessInfo.processInfo.environment["EV_CHAPTER_FIXTURE"] else {
            throw XCTSkip("Run scripts/ios-chapter-outbox-fixture.py and set TEST_RUNNER_EV_CHAPTER_FIXTURE")
        }
        let endpoint = try XCTUnwrap(URL(string: address))
        XCTAssertEqual(endpoint.scheme, "http")
        XCTAssertEqual(endpoint.host, "127.0.0.1")
        guard endpoint.scheme == "http", endpoint.host == "127.0.0.1" else { return }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": address, "EV_FRAMES": "list", "EV_PHRASES": "off"]
        app.launch()
        let assistant = app.descendants(matching: .any)["assistant-chapter-fixture"].firstMatch
        guard assistant.waitForExistence(timeout: 15) else {
            XCTFail("No Board assistant row")
            return
        }
        assistant.tap()
        let composer = app.textViews["composer"].firstMatch
        XCTAssertTrue(composer.waitForExistence(timeout: 10))
        composer.tap()
        composer.typeText("keep this on chapter A")
        app.buttons["Send"].firstMatch.tap()
        let retry = app.buttons["Retry"].firstMatch
        XCTAssertTrue(retry.waitForExistence(timeout: 10))
        let initialPosts = try await posts(address)
        XCTAssertEqual(initialPosts.count, 1)
        let original = try XCTUnwrap(initialPosts.first)
        XCTAssertEqual(original.first, "/v1/sessions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/commands")
        XCTAssertEqual(original.last?.count, 32)
        let newer = app.buttons["View newer chapter"].firstMatch
        guard newer.waitForExistence(timeout: 10) else {
            XCTFail("Uncertainty in A must not block looking at B")
            return
        }
        newer.tap()
        let b = app.navigationBars["Chapter B"]
        XCTAssertTrue(b.waitForExistence(timeout: 10))
        XCTAssertFalse(retry.exists, "B inherits no outbox from A")
        keep("chapter-b", of: app)
        b.buttons.firstMatch.tap()
        XCTAssertTrue(retry.waitForExistence(timeout: 10), "Back returns to A's original recovery")
        XCTAssertTrue(app.staticTexts["keep this on chapter A"].exists)
        keep("chapter-a-back", of: app)

        newer.tap()
        XCTAssertTrue(b.waitForExistence(timeout: 10))
        let earlier = app.buttons["Show earlier messages"].firstMatch
        XCTAssertTrue(earlier.waitForExistence(timeout: 10))
        earlier.tap()
        XCTAssertTrue(retry.waitForExistence(timeout: 10), "Earlier messages returns to A, not a duplicate page")
        XCTAssertTrue(app.staticTexts["keep this on chapter A"].exists)

        let finalPosts = try await posts(address)
        XCTAssertEqual(finalPosts, initialPosts, "navigation must neither retry A nor send to B")
    }

    private func posts(_ address: String) async throws -> [[String]] {
        let url = try XCTUnwrap(URL(string: address + "/fixture/posts"))
        let (data, _) = try await URLSession.shared.data(from: url)
        return try JSONDecoder().decode([[String]].self, from: data)
    }
}
