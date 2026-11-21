import XCTest

/// Lets a person or an agent operate the app step by step from outside
/// the simulator. Each command is a file `in/<n>.cmd` in
/// `TEST_RUNNER_EV_DRIVE` holding `<op> <argument>`; the driver runs them
/// in order and writes `out/<n>.txt`. Ops:
///
///     send TEXT      type into the composer and tap Send
///     approve, deny  decide the waiting call
///     tap LABEL      tap the first button whose label contains LABEL
///     press LABEL    long-press the first element whose label contains
///                    LABEL, as for a context menu
///     back           go back in the navigation stack
///     option TITLE   tap a question option whose label contains TITLE
///     field TEXT     replace the text of the focused sheet's text field
///     swipe up|down  scroll the feed
///     wait STATES    wait until session-state starts with one of the
///                    `|`-separated STATES (up to 10 minutes)
///     texts          the visible static texts, one per line
///     state          the session-state value
///     shot NAME      save a screenshot as NAME.png
///     quit           end the test
final class DriverTests: XCTestCase {
    func testDrive() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let dir = env["EV_DRIVE"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_DRIVE")
        }
        let root = URL(fileURLWithPath: dir)
        let fm = FileManager.default
        try fm.createDirectory(at: root.appendingPathComponent("out"), withIntermediateDirectories: true)
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? ""]
        if let open = env["EV_OPEN"] {
            app.launchEnvironment["EV_OPEN"] = open
        }
        app.launch()
        try "ready\n".write(to: root.appendingPathComponent("out/0.txt"), atomically: true, encoding: .utf8)

        var n = 1
        let deadline = Date().addingTimeInterval(4 * 3600)
        while Date() < deadline {
            let input = root.appendingPathComponent("in/\(n).cmd")
            guard let line = try? String(contentsOf: input, encoding: .utf8) else {
                usleep(300_000)
                continue
            }
            let trimmed = line.trimmingCharacters(in: .newlines)
            let op = String(trimmed.prefix { $0 != " " })
            let arg = trimmed.count > op.count ? String(trimmed.dropFirst(op.count + 1)) : ""
            let result = run(app, op, arg, root)
            try result.write(to: root.appendingPathComponent("out/\(n).txt"), atomically: true, encoding: .utf8)
            if op == "quit" {
                return
            }
            n += 1
        }
    }

    private func run(_ app: XCUIApplication, _ op: String, _ arg: String, _ root: URL) -> String {
        switch op {
        case "send":
            let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
            guard composer.waitForExistence(timeout: 10) else { return "error: no composer\n" }
            composer.tap()
            composer.typeText(arg)
            app.buttons["Send"].firstMatch.tap()
            return "sent\n"
        case "approve", "deny":
            let button = app.buttons[op == "approve" ? "Approve" : "Deny"]
            for _ in 0 ..< 5 where button.exists && !button.isHittable {
                app.swipeUp()
            }
            guard button.exists else { return "error: nothing to \(op)\n" }
            button.tap()
            return "\(op)d\n"
        case "tap":
            let match = app.buttons.containing(NSPredicate(format: "label CONTAINS %@", arg)).firstMatch
            guard match.waitForExistence(timeout: 10) else { return "error: no button \(arg)\n" }
            match.tap()
            return "tapped\n"
        case "press":
            let match = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", arg)).firstMatch
            guard match.waitForExistence(timeout: 10) else { return "error: nothing labelled \(arg)\n" }
            match.press(forDuration: 1.0)
            return "pressed\n"
        case "back":
            let back = app.navigationBars.buttons.firstMatch
            guard back.exists else { return "error: no back button\n" }
            back.tap()
            return "back\n"
        case "option":
            let match = app.buttons.containing(NSPredicate(format: "label CONTAINS %@", arg)).firstMatch
            guard match.waitForExistence(timeout: 10) else { return "error: no option \(arg)\n" }
            match.tap()
            return "chosen\n"
        case "field":
            let field = app.textFields.firstMatch
            guard field.waitForExistence(timeout: 10) else { return "error: no field\n" }
            if app.buttons["Clear directory"].exists {
                app.buttons["Clear directory"].tap()
            }
            field.tap()
            field.typeText(arg)
            return "typed\n"
        case "swipe":
            if arg == "down" {
                app.swipeDown()
            } else {
                app.swipeUp()
            }
            return "swiped\n"
        case "wait":
            let wanted = arg.split(separator: "|").map(String.init)
            let until = Date().addingTimeInterval(600)
            var st = state(app)
            while Date() < until {
                st = state(app)
                if wanted.contains(where: { st.hasPrefix($0) }) {
                    return st + "\n"
                }
                sleep(1)
            }
            return "timeout: \(st)\n"
        case "texts":
            let labels = app.staticTexts.allElementsBoundByIndex.compactMap { e -> String? in
                e.label.isEmpty ? nil : e.label
            }
            return labels.joined(separator: "\n") + "\n"
        case "state":
            return state(app) + "\n"
        case "shot":
            let png = XCUIScreen.main.screenshot().pngRepresentation
            let path = root.appendingPathComponent("\(arg.isEmpty ? "shot" : arg).png")
            do {
                try png.write(to: path)
                return path.path + "\n"
            } catch {
                return "error: \(error)\n"
            }
        case "quit":
            return "bye\n"
        default:
            return "error: unknown op \(op)\n"
        }
    }

    private func state(_ app: XCUIApplication) -> String {
        app.descendants(matching: .any)["session-state"].firstMatch.value as? String ?? "(no session open)"
    }
}
