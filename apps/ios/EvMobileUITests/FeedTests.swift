import XCTest

/// The feed's own controls, against a live server. Needs
/// `TEST_RUNNER_EV_URL`, `TEST_RUNNER_EV_TOKEN`, and `TEST_RUNNER_EV_OPEN`,
/// the id of a session longer than a screen.
@MainActor
final class FeedTests: XCTestCase {
    /// Scrolling away shows the control that returns to the end; tapping it
    /// brings the end back and the control goes. The control can be hit
    /// only while the feed is away from its end, so its going is the feed
    /// arriving: a tap that scrolls nothing leaves it there.
    ///
    /// Every tap, not every other one: with the glass button style the
    /// first tap after one that hid the control never reached its action
    /// (#1891 qa). So three swipes and taps per launch, over fresh
    /// launches, with the keyboard down and up; each tap must also bring
    /// the last line back above the composer. Up needs the simulator's
    /// software keyboard.
    func testScrollToEndReturnsToTheEnd() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        for launch in 1 ... 4 {
            let app = XCUIApplication()
            app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
            app.launch()
            try returns(in: app, launch: launch, keyboard: launch.isMultiple(of: 2))
        }
    }

    private func returns(in app: XCUIApplication, launch: Int, keyboard: Bool) throws {
        let at = "launch \(launch), keyboard \(keyboard ? "up" : "down")"
        XCTAssertTrue(app.scrollViews.firstMatch.waitForExistence(timeout: 60), "\(at): the session did not open")
        if keyboard {
            let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
            composer.tap()
            XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5), "\(at): no software keyboard")
        }
        // the control stays mounted as it fades, but accessibility can
        // remove it from the query before XCTest reads its hit target.
        let toEnd = app.buttons["Scroll to the end"]
        let hittable = NSPredicate(format: "isHittable == true")
        let unhittable = NSPredicate { _, _ in !toEnd.exists || !toEnd.isHittable }
        XCTAssertFalse(toEnd.exists && toEnd.isHittable, "\(at): the control shows at the end of the feed")

        var place = CGRect.zero
        for round in 1 ... 3 {
            // a finger's swipe in the feed's upper half, clear of the
            // keyboard, which a swipe through it would put away.
            let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.25))
            let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.55))
            from.press(forDuration: 0.05, thenDragTo: to, withVelocity: .fast, thenHoldForDuration: 0)
            wait(for: [expectation(for: hittable, evaluatedWith: toEnd)], timeout: 5)
            place = toEnd.frame
            toEnd.tap()
            let back = XCTWaiter.wait(for: [expectation(for: unhittable, evaluatedWith: toEnd)], timeout: 5)
            XCTAssertEqual(back, .completed, "\(at): tap \(round) did not return the feed to its end")
            let gap = try XCTUnwrap(lastLineGap(app), "\(at): no composer or feed")
            XCTAssertGreaterThanOrEqual(gap, 0, "\(at): after tap \(round) the last line is under the composer")
        }

        // where the control was does nothing while it is hidden.
        let before = try XCTUnwrap(lastLineGap(app), "\(at): no composer or feed")
        app.coordinate(withNormalizedOffset: .zero)
            .withOffset(CGVector(dx: place.midX, dy: place.midY)).tap()
        sleep(1)
        XCTAssertFalse(toEnd.exists && toEnd.isHittable, "\(at): a tap where the control was showed it")
        let after = try XCTUnwrap(lastLineGap(app), "\(at): no composer or feed")
        XCTAssertEqual(after, before, accuracy: 1, "\(at): a tap where the control was moved the feed")
    }

    /// From one snapshot: the composer's top less the bottom of the
    /// lowest feed text on screen. At the feed's end that is the last
    /// line, above the composer; nil without a composer or feed.
    private func lastLineGap(_ app: XCUIApplication) -> CGFloat? {
        guard let root = try? app.snapshot() else { return nil }
        var composer: CGRect?
        var feed: XCUIElementSnapshot?
        var stack = [root]
        while let node = stack.popLast() {
            if node.identifier == "composer" {
                composer = node.frame
            }
            if node.elementType == .scrollView, feed == nil {
                feed = node
            }
            stack.append(contentsOf: node.children.reversed())
        }
        guard let composer, let feed else { return nil }
        var last = -CGFloat.infinity
        var rows = [feed]
        while let node = rows.popLast() {
            // on screen only: a lazy feed keeps some rows laid out past its ends.
            if node.elementType == .staticText, !node.frame.isEmpty, node.frame.minY < root.frame.maxY,
               node.frame.maxY > 0
            {
                last = max(last, node.frame.maxY)
            }
            rows.append(contentsOf: node.children)
        }
        return last.isFinite ? composer.minY - last : nil
    }

    /// A long session opens at its end: the line that closes its last turn
    /// can be hit before any gesture. A feed that merely exists proves
    /// nothing, and neither does some turn's end: one that opened past its
    /// last row is a blank page, and one that opened short of it shows an
    /// earlier turn. The session is opened from the list, the way that
    /// failed. `EV_OPEN` names a session of several long turns that is at
    /// rest and whose last turn ended with an answer.
    func testALongSessionOpensAtItsEnd() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        let last = try lastTurn(of: session, at: url, token: env["EV_TOKEN"] ?? "")
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? ""]
        app.launch()
        // from the home page to the list, then the row of this session.
        let back = app.navigationBars.buttons.firstMatch
        XCTAssertTrue(back.waitForExistence(timeout: 30), "the app did not open")
        back.tap()
        let row = app.descendants(matching: .any).matching(identifier: "session-\(session)").firstMatch
        for _ in 0 ..< 12 where !(row.waitForExistence(timeout: 3) && row.isHittable) {
            app.swipeUp()
        }
        row.tap()

        let end = app.descendants(matching: .any).matching(identifier: "turn-end-\(last)").firstMatch
        XCTAssertTrue(shows(end, within: 30), "the feed opened without the end of its last turn on screen")

        // away and back: the end is still where the feed returns to.
        let feed = app.scrollViews.firstMatch
        feed.swipeDown()
        feed.swipeDown()
        let toEnd = app.buttons["Scroll to the end"]
        wait(for: [expectation(for: NSPredicate(format: "isHittable == true"), evaluatedWith: toEnd)], timeout: 5)
        toEnd.tap()
        XCTAssertTrue(shows(end, within: 5), "the feed did not return to the end of its last turn")
    }

    /// Waits for the session to be at rest. A message sent while a turn
    /// runs steers it or waits behind it, which is another matter; a run
    /// right after another finds the last one's turn still going, and
    /// failed for it.
    @MainActor
    private func waitForRest(_ app: XCUIApplication) {
        let state = app.descendants(matching: .any)["session-state"].firstMatch
        for _ in 0 ..< 90 where (state.value as? String ?? "").hasPrefix("running") {
            sleep(1)
        }
        XCTAssertFalse((state.value as? String ?? "").hasPrefix("running"), "the session never came to rest")
    }

    /// A sent message is held near the top of the screen and stands still
    /// while its reply is written under it: nothing a session says moves
    /// what the person is reading. `EV_OPEN` names any session at rest;
    /// the test adds one short turn to it.
    func testASentMessageHoldsStill() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL, TEST_RUNNER_EV_TOKEN and TEST_RUNNER_EV_OPEN")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()
        XCTAssertTrue(app.scrollViews.firstMatch.waitForExistence(timeout: 60), "the session did not open")

        waitForRest(app)

        // the turns that had ended before this message.
        let was = (app.descendants(matching: .any)["session-state"].firstMatch.value as? String ?? "")
        let turnsBefore = was.split(separator: " ").last.flatMap { Int($0) } ?? 0

        // unique, so the bubble is found by its words.
        let message = "Say three short sentences about ledgers, no tools. Mark \(Int(Date().timeIntervalSince1970))."
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        composer.tap()
        composer.typeText(message)
        app.buttons["Send"].firstMatch.tap()

        let bubble = app.staticTexts[message]
        XCTAssertTrue(bubble.waitForExistence(timeout: 10), "the message did not show")
        // it glides to the upper part of the screen and settles there.
        let screen = app.windows.firstMatch.frame.height
        var settled: CGFloat?
        for _ in 0 ..< 20 where settled == nil {
            let before = bubble.frame.minY
            usleep(400_000)
            if before < screen * 0.4, abs(bubble.frame.minY - before) < 0.5 {
                settled = before
            }
        }
        let top = try XCTUnwrap(settled, "the message did not come to rest near the top")

        // through the whole turn, steps and answer, it does not move.
        let state = app.descendants(matching: .any)["session-state"].firstMatch
        var samples = 0
        var finished = false
        let deadline = Date().addingTimeInterval(120)
        while Date() < deadline {
            XCTAssertEqual(bubble.frame.minY, top, accuracy: 1, "the message moved while the reply was written")
            samples += 1
            // "idle 3": at rest, with one more turn ended than before.
            let now = (state.value as? String ?? "").split(separator: " ")
            if samples > 6, now.first == "idle", let turns = now.last.flatMap({ Int($0) }), turns > turnsBefore {
                finished = true
                break
            }
            usleep(400_000)
        }
        // a turn that stalled, or a page that was idle all along, proves
        // nothing about a reply arriving under the message.
        XCTAssertTrue(finished, "no turn finished after the message was sent")
        XCTAssertEqual(bubble.frame.minY, top, accuracy: 1)
    }

    /// Whether `element` can be hit, without touching the screen to find
    /// out.
    private func shows(_ element: XCUIElement, within seconds: TimeInterval) -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        while Date() < deadline {
            if element.exists, element.isHittable {
                return true
            }
            usleep(200_000)
        }
        return false
    }

    /// The id of the last turn of `session` that ended, as the server
    /// lists it.
    private func lastTurn(of session: String, at url: String, token: String) throws -> String {
        struct Info: Decodable {
            struct Ended: Decodable { var turn: String }
            var ended: Ended
        }
        // a name after `#` in the address is the app's, not the server's.
        let base = try XCTUnwrap(URL(string: String(url.prefix { $0 != "#" })))
        var request = URLRequest(url: base.appendingPathComponent("v1/sessions/\(session)"))
        // several machines give several tokens; the session is the first's.
        request.setValue("Bearer \(token.prefix { $0 != "," })", forHTTPHeaderField: "Authorization")
        request.setValue("ev-ios-tests", forHTTPHeaderField: "X-Ev-Client")
        let done = expectation(description: "the session's entry")
        nonisolated(unsafe) var body: Data?
        URLSession.shared.dataTask(with: request) { data, _, _ in
            body = data
            done.fulfill()
        }.resume()
        wait(for: [done], timeout: 15)
        return try JSONDecoder().decode(Info.self, from: XCTUnwrap(body)).ended.turn
    }
}
