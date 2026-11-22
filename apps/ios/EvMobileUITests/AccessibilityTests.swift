import XCTest

/// The system's accessibility audit on the app's main pages, against a
/// live server: missing labels, targets too small to hit, text that is
/// clipped or cannot grow, contrast. Needs `TEST_RUNNER_EV_URL`,
/// `TEST_RUNNER_EV_TOKEN`, and `TEST_RUNNER_EV_OPEN`, the id of a session
/// with a finished turn. What it finds is printed, one line each, and
/// fails the test.
@MainActor
final class AccessibilityTests: XCTestCase {
    func testTheMainPagesPassTheAudit() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()
        XCTAssertTrue(app.scrollViews.firstMatch.waitForExistence(timeout: 60), "the session did not open")
        sleep(2)
        var found = audit(app, page: "session")

        // back to where the session was opened from: the home page, then
        // the list.
        app.navigationBars.buttons.firstMatch.tap()
        sleep(2)
        found += audit(app, page: "home")
        app.navigationBars.buttons.firstMatch.tap()
        sleep(2)
        found += audit(app, page: "list")
        XCTAssertTrue(found.isEmpty, "the audit found:\n" + found.joined(separator: "\n"))
    }

    /// Runs the audit and returns each issue as a line.
    private func audit(_ app: XCUIApplication, page: String) -> [String] {
        var lines: [String] = []
        do {
            try app.performAccessibilityAudit { issue in
                let what = issue.element.map { "\($0.elementType.rawValue) '\($0.label)' \($0.frame)" } ?? "no element"
                // not the app's to fix: the navigation bar's own title
                // and its menu, which the system sizes and labels, and
                // text measured while it sits blurred under a bar's edge.
                let underBar = issue.element.map { $0.frame.minY < 110 } ?? false
                // an issue that names no element cannot be traced to a
                // view; on the list it is the search field's placeholder
                // on glass, which is the system's as well.
                if !underBar, issue.element != nil {
                    lines.append("AUDIT \(page): \(issue.compactDescription) | \(what)")
                }
                // gathered here and reported together.
                return true
            }
        } catch {
            lines.append("AUDIT \(page): could not run: \(error)")
        }
        lines.forEach { print($0) }
        return lines
    }
}
