import Network
import XCTest

/// Lets a person or an agent operate the app step by step from outside
/// the simulator. Each command is a file `in/<n>.cmd` in
/// `TEST_RUNNER_EV_DRIVE` holding `<op> <argument>`; the driver runs them
/// in order and writes `out/<n>.txt`. Ops:
///
///     send TEXT      type into the composer and tap Send
///     type TEXT      type into the composer without sending
///     approve, deny  decide the waiting call
///     at X Y         tap that point of the screen, as fractions of it
///     pressat X Y    hold that point of the screen, as fractions of it
///     tap LABEL      tap the first button whose label contains LABEL
///     button NAME    tap the button named exactly NAME, such as Start
///     id ID          tap the element with that accessibility identifier
///     press LABEL    long-press the first element whose label contains
///                    LABEL, as for a context menu
///     back           go back in the navigation stack
///     option TITLE   tap a question option whose label contains TITLE
///     field TEXT     replace the text of the focused sheet's text field
///     keys TEXT      type into whatever holds the keyboard now
///     swipe up|down  scroll the feed
///     pinch SCALE    pinch the first scroll view, as to zoom
///     wait STATES    wait until session-state starts with one of the
///                    `|`-separated STATES (up to 10 minutes)
///     texts          the visible static texts, one per line
///     tree           the whole accessibility tree, as XCUITest sees it
///     frames TEXT    the composer's and keyboard's tops, the feed's last
///                    text bottom and its gap to the composer, and the top
///                    of the first text containing TEXT
///     drag Y1 Y2     drag a finger down the middle from Y1 to Y2, as
///                    fractions of the screen's height
///     state          the session-state value
///     shot NAME      save a screenshot as NAME.png
///     app BUNDLE     turn to another app by bundle id; `app` comes back
///     value ID       the accessibility value of the element with that id
///     quit           end the test
///
/// On a real phone the test cannot read the Mac's files. With
/// `TEST_RUNNER_EV_DRIVE_HOST` set to `address:port` of a bridge on the
/// Mac, commands, results and screenshots go over that connection instead,
/// under the same names.
@MainActor
final class DriverTests: XCTestCase {
    func testDrive() throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], env["EV_DRIVE"] != nil || env["EV_DRIVE_HOST"] != nil else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_DRIVE or TEST_RUNNER_EV_DRIVE_HOST")
        }
        let bridge = env["EV_DRIVE_HOST"].flatMap(Bridge.init)
        // with a bridge, files are written here first and then sent.
        let root = env["EV_DRIVE"].map { URL(fileURLWithPath: $0) } ?? FileManager.default.temporaryDirectory
        let fm = FileManager.default
        try fm.createDirectory(at: root.appendingPathComponent("out"), withIntermediateDirectories: true)
        var app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? ""]
        // passed through when set: a session to open, and a spoken file
        // for dictation to hear in place of the microphone, and EV_HANG
        // for the layout notes `make hang-report` reads.
        for name in [
            "EV_OPEN", "EV_DICTATE_FILE", "EV_DICTATE_NETWORK", "EV_FRAMES", "EV_PHRASES", "EV_ROOM_DEMO", "EV_HANG",
        ] {
            if let value = env[name] {
                app.launchEnvironment[name] = value
            }
        }
        app.launch()
        bridge?.greet()
        try "ready\n".write(to: root.appendingPathComponent("out/0.txt"), atomically: true, encoding: .utf8)

        var n = 1
        let deadline = Date().addingTimeInterval(4 * 3600)
        while Date() < deadline {
            let input = root.appendingPathComponent("in/\(n).cmd")
            let sent = bridge.map { $0.text("in/\(n).cmd") } ?? (try? String(contentsOf: input, encoding: .utf8))
            guard let line = sent else {
                usleep(300_000)
                continue
            }
            let trimmed = line.trimmingCharacters(in: .newlines)
            let op = String(trimmed.prefix { $0 != " " })
            let arg = trimmed.count > op.count ? String(trimmed.dropFirst(op.count + 1)) : ""
            // `app BUNDLE` turns the driver to another app, such as one of
            // the system's, to see how it does something; `app` alone
            // comes back to this one.
            if op == "app" {
                app = arg.isEmpty ? XCUIApplication() : XCUIApplication(bundleIdentifier: arg)
                app.activate()
            }
            let result = op == "app" ? "switched\n" : run(app, op, arg, root)
            bridge?.answer(n, op: op, arg: arg, result: result)
            try result.write(to: root.appendingPathComponent("out/\(n).txt"), atomically: true, encoding: .utf8)
            if op == "quit" {
                return
            }
            n += 1
        }
    }

    private func run(_ app: XCUIApplication, _ op: String, _ arg: String, _ root: URL) -> String {
        switch op {
        case "send": send(app, arg)
        case "type": compose(app, arg)
        case "approve": decide(app, "Approve")
        case "deny": decide(app, "Deny")
        case "tap", "option":
            // a button first; else any element, such as a title with a menu.
            tap(
                app.buttons.containing(label(arg)).firstMatch.exists ? app.buttons.containing(label(arg)).firstMatch
                    : app.descendants(matching: .any).matching(label(arg)).firstMatch,
                arg
            )
        case "button": button(app, arg)
        // `at X Y`: a tap at that point of the screen, as fractions of its
        // width and height: a finger, which knows nothing of elements.
        case "at": at(app, arg)
        case "pressat": at(app, arg, hold: true)
        // the accessibility value of the element with this identifier, such
        // as the frame meter's totals.
        case "value": (app.descendants(matching: .any)[arg].firstMatch.value as? String ?? "") + "\n"
        // by accessibility identifier, such as `session-<id>`: titles change
        // as the server relabels a session, an id does not.
        case "id": tap(app.descendants(matching: .any).matching(identifier: arg).firstMatch, arg)
        // a button of a system alert, such as a permission prompt, which
        // belongs to the system and not to the app.
        case "system": tap(XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons[arg].firstMatch, arg)
        case "swipeleft": swipeLeft(app.descendants(matching: .any).matching(label(arg)).firstMatch, arg)
        case "press": press(app.descendants(matching: .any).matching(label(arg)).firstMatch, arg)
        case "back": tap(app.navigationBars.buttons.firstMatch, "back")
        case "field": type(app, arg)
        // `keys TEXT`: types into whatever holds the keyboard now, as a
        // sheet's field does when it opens focused.
        case "keys": keys(app, arg)
        case "fill": fill(app, arg)
        case "swipe": swipe(app, arg)
        case "pinch": pinch(app, Double(arg) ?? 2)
        case "wait": wait(app, for: arg)
        case "texts": texts(app)
        case "tree": app.debugDescription + "\n"
        case "frames": frames(app, arg)
        case "drag": drag(app, arg)
        case "state": state(app) + "\n"
        case "shot": shot(arg, in: root)
        case "quit": "bye\n"
        default: "error: unknown op \(op)\n"
        }
    }

    private func label(_ text: String) -> NSPredicate {
        NSPredicate(format: "label CONTAINS %@", text)
    }

    private func compose(_ app: XCUIApplication, _ text: String) -> String {
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        guard composer.waitForExistence(timeout: 10) else { return "error: no composer\n" }
        composer.tap()
        composer.typeText(text)
        return "typed\n"
    }

    private func send(_ app: XCUIApplication, _ text: String) -> String {
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        guard composer.waitForExistence(timeout: 10) else { return "error: no composer\n" }
        composer.tap()
        composer.typeText(text)
        app.buttons["Send"].firstMatch.tap()
        return "sent\n"
    }

    private func decide(_ app: XCUIApplication, _ title: String) -> String {
        let button = app.buttons[title]
        for _ in 0 ..< 5 where button.exists && !button.isHittable {
            app.swipeUp()
        }
        guard button.exists else { return "error: no \(title) button\n" }
        button.tap()
        return "done\n"
    }

    private func tap(_ element: XCUIElement, _ name: String) -> String {
        guard element.waitForExistence(timeout: 10) else { return "error: no \(name)\n" }
        element.tap()
        return "tapped\n"
    }

    private func keys(_ app: XCUIApplication, _ text: String) -> String {
        app.typeText(text)
        return "typed\n"
    }

    private func at(_ app: XCUIApplication, _ arg: String, hold: Bool = false) -> String {
        let parts = arg.split(separator: " ").compactMap { Double($0) }
        guard parts.count == 2 else { return "error: at X Y\n" }
        let point = app.coordinate(withNormalizedOffset: CGVector(dx: parts[0], dy: parts[1]))
        if hold {
            point.press(forDuration: 1)
            return "pressed\n"
        }
        point.tap()
        return "tapped\n"
    }

    /// Taps exactly a button with this label, and says where it is: `tap`
    /// takes the first element that carries the label, which may be a
    /// container around the button.
    private func button(_ app: XCUIApplication, _ name: String) -> String {
        let button = app.buttons[name].firstMatch
        guard button.waitForExistence(timeout: 10) else { return "error: no button \(name)\n" }
        let before = "\(button.frame) hittable=\(button.isHittable) value=\(button.value ?? "")\n"
        let result = tap(button, name)
        sleep(1)
        // the tap may have taken the button away with its page: asking a
        // button that is gone for its value fails the whole run.
        let after = app.buttons[name].firstMatch
        return before + result + "after: value=\(after.exists ? after.value ?? "" : "(gone)")\n"
    }

    /// Reveals a row's trailing swipe actions.
    private func swipeLeft(_ element: XCUIElement, _ name: String) -> String {
        guard element.waitForExistence(timeout: 10) else { return "error: nothing labelled \(name)\n" }
        element.swipeLeft(velocity: .slow)
        return "swiped\n"
    }

    private func press(_ element: XCUIElement, _ name: String) -> String {
        guard element.waitForExistence(timeout: 10) else { return "error: nothing labelled \(name)\n" }
        element.press(forDuration: 1.0)
        return "pressed\n"
    }

    private func type(_ app: XCUIApplication, _ text: String) -> String {
        let field = app.textFields.firstMatch
        guard field.waitForExistence(timeout: 10) else { return "error: no field\n" }
        if app.buttons["Clear directory"].exists {
            app.buttons["Clear directory"].tap()
        }
        field.tap()
        field.typeText(text)
        return "typed\n"
    }

    /// `fill IDENTIFIER TEXT` replaces the text of the field with that
    /// accessibility identifier, as a form with several fields needs.
    private func fill(_ app: XCUIApplication, _ arg: String) -> String {
        let id = String(arg.prefix { $0 != " " })
        let text = String(arg.dropFirst(id.count + 1))
        let field = app.textFields[id]
        guard field.waitForExistence(timeout: 10) else { return "error: no field \(id)\n" }
        field.tap()
        if let old = field.value as? String, !old.isEmpty, old != field.placeholderValue {
            field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: old.count))
        }
        field.typeText(text)
        return "filled\n"
    }

    /// A scale above 1 spreads two fingers, below 1 brings them together.
    private func pinch(_ app: XCUIApplication, _ scale: Double) -> String {
        app.scrollViews.firstMatch.pinch(withScale: scale, velocity: scale > 1 ? 1 : -1)
        return "pinched\n"
    }

    private func swipe(_ app: XCUIApplication, _ direction: String) -> String {
        if direction == "down" {
            app.swipeDown()
        } else {
            app.swipeUp()
        }
        return "swiped\n"
    }

    private func wait(_ app: XCUIApplication, for states: String) -> String {
        let wanted = states.split(separator: "|").map(String.init)
        let until = Date().addingTimeInterval(600)
        var current = state(app)
        while Date() < until {
            current = state(app)
            if wanted.contains(where: { current.hasPrefix($0) }) {
                return current + "\n"
            }
            sleep(1)
        }
        return "timeout: \(current)\n"
    }

    private func texts(_ app: XCUIApplication) -> String {
        // one snapshot of the tree: resolving element by element races a
        // live feed, and a text gone between the count and the read fails
        // the whole drive.
        guard let root = try? app.snapshot() else { return "error: no snapshot\n" }
        var labels: [String] = []
        var stack = [root]
        while let node = stack.popLast() {
            if node.elementType == .staticText, !node.label.isEmpty {
                labels.append(node.label)
            }
            stack.append(contentsOf: node.children.reversed())
        }
        return labels.joined(separator: "\n") + "\n"
    }

    /// Where the feed ends against the composer, in points, from one
    /// snapshot: the composer's top, the keyboard's top, the lowest feed
    /// text's bottom and the gap between them, and the top of the first
    /// text containing TEXT, the row being read.
    private func frames(_ app: XCUIApplication, _ text: String) -> String {
        guard let root = try? app.snapshot() else { return "error: no snapshot\n" }
        var composer: CGRect?
        var keyboard: CGRect?
        var feed: XCUIElementSnapshot?
        var stack = [root]
        while let node = stack.popLast() {
            if node.identifier == "composer" {
                composer = node.frame
            }
            if node.elementType == .keyboard {
                keyboard = node.frame
            }
            if node.elementType == .scrollView, feed == nil {
                feed = node
            }
            stack.append(contentsOf: node.children.reversed())
        }
        guard let composer, let feed else { return "error: no composer or feed\n" }
        var last: CGFloat = -.infinity
        var reading: CGFloat?
        var rows = [feed]
        while let node = rows.popLast() {
            // on screen only: a lazy feed keeps some rows laid out past its ends.
            if node.elementType == .staticText, !node.frame.isEmpty, node.frame.minY < root.frame.maxY,
               node.frame.maxY > 0
            {
                last = max(last, node.frame.maxY)
                if reading == nil, !text.isEmpty, node.label.contains(text) {
                    reading = node.frame.minY
                }
            }
            rows.append(contentsOf: node.children)
        }
        func points(_ value: CGFloat?) -> String {
            value.map { String(format: "%.1f", $0) } ?? "-"
        }
        return "composer=\(points(composer.minY)) keyboard=\(points(keyboard?.minY)) last=\(points(last)) "
            + "gap=\(points(composer.minY - last)) reading=\(points(reading))\n"
    }

    /// `drag Y1 Y2`: a finger down at the middle of the screen at height
    /// Y1, dragged to Y2, as fractions of it, and lifted.
    private func drag(_ app: XCUIApplication, _ arg: String) -> String {
        let parts = arg.split(separator: " ").compactMap { Double($0) }
        guard parts.count == 2 else { return "error: drag Y1 Y2\n" }
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: parts[0]))
        let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: parts[1]))
        from.press(forDuration: 0.05, thenDragTo: to, withVelocity: .slow, thenHoldForDuration: 0.1)
        return "dragged\n"
    }

    private func shot(_ name: String, in root: URL) -> String {
        let path = root.appendingPathComponent("\(name.isEmpty ? "shot" : name).png")
        do {
            try XCUIScreen.main.screenshot().pngRepresentation.write(to: path)
            return path.path + "\n"
        } catch {
            return "error: \(error)\n"
        }
    }

    private func state(_ app: XCUIApplication) -> String {
        // asked on a screen without a session, the query would fail the
        // whole run: the driver answers that there is none.
        let element = app.descendants(matching: .any)["session-state"].firstMatch
        return element.exists ? element.value as? String ?? "" : "(no session open)"
    }
}

/// A connection per request to the bridge on the Mac. Plain TCP, which a
/// test runner may open to a local address without changes to its
/// Info.plist.
private struct Bridge {
    let host: NWEndpoint.Host
    let port: NWEndpoint.Port

    init?(_ address: String) {
        let parts = address.split(separator: ":")
        guard parts.count == 2, let port = NWEndpoint.Port(String(parts[1])) else { return nil }
        host = NWEndpoint.Host(String(parts[0]))
        self.port = port
    }

    /// The first connection asks the person for the local network, once;
    /// the prompt is the system's. Then says the driver is ready.
    @MainActor
    func greet() {
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Allow"]
        // until the Mac answers: the first tries are refused while the
        // prompt is up.
        let board = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        for _ in 0 ..< 30 where exchange(Data("GET in/0.cmd\n".utf8)) == nil {
            // said in the test's log, which the Mac has: without the
            // network this is the only word from the phone.
            print(
                "DRIVER no answer from the bridge; alerts:",
                board.alerts.allElementsBoundByIndex.map(\.label),
                "buttons:",
                board.alerts.buttons.allElementsBoundByIndex.map(\.label)
            )
            if allow.waitForExistence(timeout: 2) {
                allow.tap()
            }
        }
        put("out/0.txt", Data("ready\n".utf8))
    }

    /// Sends the result of command `n`; a screenshot goes first, so that
    /// it is there when the answer names it.
    func answer(_ n: Int, op: String, arg: String, result: String) {
        let path = result.trimmingCharacters(in: .newlines)
        if op == "shot", let shot = try? Data(contentsOf: URL(fileURLWithPath: path)) {
            put("\(arg.isEmpty ? "shot" : arg).png", shot)
        }
        put("out/\(n).txt", Data(result.utf8))
    }

    /// The text of the file `name` on the Mac, nil when it is not there.
    func text(_ name: String) -> String? {
        get(name).flatMap { String(bytes: $0, encoding: .utf8) }
    }

    /// The file `name` on the Mac, nil when it is not there.
    func get(_ name: String) -> Data? {
        let answer = exchange(Data("GET \(name)\n".utf8))
        guard let answer, let end = answer.firstIndex(of: 0x0A),
              String(bytes: answer[..<end], encoding: .utf8)?.hasPrefix("OK") == true
        else { return nil }
        return answer[answer.index(after: end)...]
    }

    func put(_ name: String, _ data: Data) {
        _ = exchange(Data("PUT \(name) \(data.count)\n".utf8) + data)
    }

    /// Sends `request` and returns all the other side says before it
    /// closes; nil when the connection failed.
    private func exchange(_ request: Data) -> Data? {
        let connection = NWConnection(host: host, port: port, using: .tcp)
        let done = DispatchSemaphore(value: 0)
        // what the connection's queue gathers and what this thread reads
        // are kept apart by a lock: a callback can still run after a
        // timeout, which `cancel` does not wait for.
        let state = NSLock()
        nonisolated(unsafe) var answer: Data?
        nonisolated(unsafe) var gathered = Data()
        @Sendable func read() {
            connection.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { data, _, complete, error in
                state.lock()
                if let data {
                    gathered.append(data)
                }
                let finished = complete || error != nil
                if finished {
                    answer = error == nil ? gathered : nil
                }
                state.unlock()
                if finished {
                    done.signal()
                } else {
                    read()
                }
            }
        }
        connection.stateUpdateHandler = { status in
            switch status {
            case .ready:
                connection.send(content: request, completion: .contentProcessed { _ in read() })
            // not `.waiting`: a connection waits while the phone asks
            // the person for the local network, and then goes on.
            case .failed, .cancelled:
                done.signal()
            default: break
            }
        }
        connection.start(queue: .global())
        let waited = done.wait(timeout: .now() + 8)
        connection.cancel()
        // a timeout has no answer, whatever arrives later.
        guard waited == .success else { return nil }
        state.lock()
        defer { state.unlock() }
        return answer
    }
}
