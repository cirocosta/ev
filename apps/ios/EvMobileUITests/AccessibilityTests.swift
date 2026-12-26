import XCTest

/// The system's accessibility audit on the app's main pages, against a
/// live server: missing labels, targets too small to hit, text that is
/// clipped or cannot grow, contrast. Needs `TEST_RUNNER_EV_URL`,
/// `TEST_RUNNER_EV_TOKEN`, and `TEST_RUNNER_EV_OPEN`, the id of a session
/// with a finished turn. Each page is recognised by something only it has
/// before it is audited. What the audit finds is printed, one line each.
/// Findings about structure fail the test: targets, labels, traits, clipped
/// text. Findings about contrast and text size are printed and not
/// asserted: they are read off a screenshot, and they misfire here in ways
/// that repeat (body text with a code span in it, which is ink on a pale
/// wash; text the larger sizes do show, as the AX5 run of this test's
/// pages does; a node of the list with no element to look at).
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

        // the session: its state probe, and the end of a turn on screen.
        let state = app.descendants(matching: .any)["session-state"].firstMatch
        XCTAssertTrue(state.waitForExistence(timeout: 60), "the session did not open")
        let turnEnd = app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH 'turn-end-'"))
        XCTAssertTrue(turnEnd.firstMatch.waitForExistence(timeout: 30), "the session shows no finished turn")
        var found = audit(app, page: "session")

        // the home page under it: its composer and its question.
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.staticTexts["What would you like to do?"].waitForExistence(timeout: 10), "not the home page")
        XCTAssertFalse(state.exists, "still on the session")
        found += audit(app, page: "home")

        // the list under that: its title.
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.navigationBars["All Sessions"].waitForExistence(timeout: 10), "not the session list")
        found += audit(app, page: "list")
        XCTAssertTrue(found.isEmpty, "the audit found:\n" + found.joined(separator: "\n"))
    }

    /// What the composer turns into: setting a goal, and a live room. The
    /// room is the app's rehearsed one, which needs no microphone.
    func testTheComposersModesPassTheAudit() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        let app = XCUIApplication()
        app.launchEnvironment = [
            "EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session, "EV_ROOM_DEMO": "1",
        ]
        app.launch()
        let state = app.descendants(matching: .any)["session-state"].firstMatch
        XCTAssertTrue(state.waitForExistence(timeout: 60), "the session did not open")

        app.buttons["Add"].firstMatch.tap()
        app.buttons["Goal"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Set Goal"].waitForExistence(timeout: 5), "not setting a goal")
        var found = audit(app, page: "goal")
        app.buttons["Add"].firstMatch.tap()
        app.buttons["Goal"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Set Goal"].firstMatch.waitForNonExistence(timeout: 5))

        app.buttons["Add"].firstMatch.tap()
        app.buttons["Live Voice"].firstMatch.tap()
        XCTAssertTrue(app.buttons["live-voice"].waitForExistence(timeout: 10), "no live room")
        found += audit(app, page: "room")
        app.buttons["live-voice"].firstMatch.tap()
        XCTAssertTrue(found.isEmpty, "the audit found:\n" + found.joined(separator: "\n"))
    }

    #if DEBUG
        /// The audit's own control: with a small, unnamed button put on the home
        /// page, away from the bar, and another in its bar, the same audit and
        /// the same exemptions have to report both. A green audit means
        /// something only if this is red: the bar's exemption is for the
        /// system's title menu, not for a button of the app's (#1542).
        func testTheAuditCatchesABrokenControl() throws {
            let env = ProcessInfo.processInfo.environment
            guard let url = env["EV_URL"] else {
                throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_TOKEN")
            }
            let app = XCUIApplication()
            app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_AUDIT_BROKEN": "1"]
            app.launch()
            XCTAssertTrue(
                app.staticTexts["What would you like to do?"].waitForExistence(timeout: 30),
                "not the home page"
            )
            let found = audit(app, page: "home")
            XCTAssertTrue(found.contains { !$0.hasSuffix(" (in bar)") }, "the audit let a 12-point unnamed button pass")
            XCTAssertTrue(found.contains { $0.hasSuffix(" (in bar)") }, "the audit let a broken button of the bar pass")
        }

    #endif

    /// Findings that are the system's own and not the app's to fix, each
    /// named by page, kind and element.
    private func isTheSystems(_ issue: XCUIAccessibilityAuditIssue, page: String, in app: XCUIApplication) -> Bool {
        guard let element = issue.element else { return false }
        let bar = app.navigationBars.firstMatch
        // the system labels a title's menu with the bar title followed by
        // "Actions Menu". the app's own buttons are still audited (#1542).
        let title = bar.identifier
        let isTitle = bar.frame.contains(element.frame) && !title.isEmpty
            && (element.label == title || element.label.hasPrefix(title + ","))
        switch issue.auditType {
        // the navigation bar's title with its menu, which the system
        // sizes and labels. a session's title opens its details.
        case .hitRegion, .sufficientElementDescription:
            return page != "list" && isTitle && element.elementType == .button
        default:
            return false
        }
    }

    /// Runs the audit and returns each issue as a line.
    private func audit(_ app: XCUIApplication, page: String) -> [String] {
        var lines: [String] = []
        do {
            try app.performAccessibilityAudit { issue in
                let what = issue.element.map { "\($0.elementType.rawValue) '\($0.label)' \($0.frame)" }
                    ?? "no element: \(issue.detailedDescription)"
                let inBar = issue.element.map { app.navigationBars.firstMatch.frame.contains($0.frame) } ?? false
                let line = "AUDIT \(page): \(issue.compactDescription) | \(what)" + (inBar ? " (in bar)" : "")
                // a row of the list shows two lines of what a session did
                // and cuts the rest, as a row of Mail does: by design.
                // and on a session it is said of message bubbles, which
                // grow with their words: seen whole at the largest size.
                let preview = issue.auditType == .textClipped
                    && (page == "list" || issue.element?.elementType == .staticText)
                // what a session said is the model's words, not a label
                // of the app's: "notes/moss.md:" reads as it was written.
                let said = issue.auditType == .sufficientElementDescription
                    && page != "home" && page != "list" && issue.element?.elementType == .staticText
                if issue.auditType == .contrast || issue.auditType == .dynamicType || preview || said {
                    print("REPORTED, not asserted. \(line)")
                } else if !self.isTheSystems(issue, page: page, in: app) {
                    lines.append(line)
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
