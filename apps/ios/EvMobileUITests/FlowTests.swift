import XCTest

/// Drives the app against a live ev server. Pass the server and a session
/// at rest through the test runner's environment:
///
///     TEST_RUNNER_EV_URL=http://127.0.0.1:7448 TEST_RUNNER_EV_TOKEN=... \
///     TEST_RUNNER_EV_OPEN=<session id> xcodebuild test ...
///
/// The test skips without them. It spends model tokens: it asks for one
/// command and sends one short follow-up.
@MainActor
final class FlowTests: XCTestCase {
    func testRunACommandThenFollowUp() async throws {
        let env = ProcessInfo.processInfo.environment
        guard let url = env["EV_URL"], let session = env["EV_OPEN"] else {
            throw XCTSkip("set TEST_RUNNER_EV_URL and TEST_RUNNER_EV_OPEN to run against a server")
        }
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": url, "EV_TOKEN": env["EV_TOKEN"] ?? "", "EV_OPEN": session]
        app.launch()

        // The feed for an existing session only appears after replay.
        guard app.scrollViews.firstMatch.waitForExistence(timeout: 60) else {
            XCTFail("the session did not replay")
            return
        }
        guard wait(app, timeout: 20, { $0.hasPrefix("idle") }) else {
            XCTFail("the session is not at rest; state \(state(app))")
            return
        }
        let before = turns(app)
        let journal = CommandJournal(url: url, token: env["EV_TOKEN"] ?? "")
        let cursor = try await journal.cursor(session)
        send("Run the shell command date and tell me what it printed.", in: app)

        // the session says what it does and how many turns ended; feed
        // rows are lazy and their wording changes.
        XCTAssertTrue(wait(app) { $0 == "idle \(before + 1)" }, "the turn did not end; state \(state(app))")
        let ran = try await journal.sawCommand("date", in: session, after: cursor, requireExit: true)
        XCTAssertTrue(ran, "date did not start and exit successfully in the new turn")
        keep("1-answer", of: app)

        send("Thanks. Reply with exactly one word.", in: app)
        XCTAssertTrue(wait(app) { $0 == "idle \(before + 2)" }, "the follow-up did not end; state \(state(app))")
        keep("2-follow-up", of: app)
    }

    private func send(_ text: String, in app: XCUIApplication) {
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        composer.tap()
        composer.typeText(text)
        app.buttons["Send"].firstMatch.tap()
    }

    /// `session-state`'s value: `idle`, `running`, or `question`, then
    /// the number of ended turns.
    private func state(_ app: XCUIApplication) -> String {
        app.descendants(matching: .any)["session-state"].firstMatch.value as? String ?? ""
    }

    private func turns(_ app: XCUIApplication) -> Int {
        Int(state(app).split(separator: " ").last ?? "") ?? 0
    }

    private func wait(_ app: XCUIApplication, timeout: TimeInterval = 180, _ done: (String) -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if done(state(app)) {
                return true
            }
            sleep(1)
        }
        return false
    }
}

/// Test-only evidence from the server, independent of lazy feed rows.
@MainActor
struct CommandJournal {
    let url: String
    let token: String

    func sessions() async throws -> Set<String> {
        let (data, response) = try await URLSession.shared.data(for: request("/v1/sessions"))
        try check(response)
        let rows = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [[String: Any]])
        return Set(rows.compactMap { $0["id"] as? String })
    }

    func cursor(_ session: String) async throws -> UInt64 {
        var last: UInt64 = 0
        let replayed = try await read(session, after: 0) { record in
            if record["type"] as? String == "live" {
                return true
            }
            last = max(last, record["seq"] as? UInt64 ?? 0)
            return false
        }
        _ = try XCTUnwrap(replayed ? last : nil, "the journal did not replay")
        return last
    }

    func sawCommand(
        _ command: String,
        in session: String,
        after cursor: UInt64,
        requireExit: Bool
    ) async throws -> Bool {
        var started: Set<String> = []
        return try await read(session, after: cursor) { record in
            guard record["type"] as? String == "shell.lifecycle",
                  let life = record["shell_lifecycle"] as? [String: Any], let id = life["id"] as? String
            else { return false }
            switch life["phase"] as? String {
            case "started" where life["command"] as? String == command:
                started.insert(id)
                return !requireExit
            case "exited":
                return started.contains(id) && life["exit_code"] as? Int == 0
            default:
                return false
            }
        }
    }

    private func read(
        _ session: String,
        after cursor: UInt64,
        until match: ([String: Any]) -> Bool
    ) async throws -> Bool {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForResource = 180
        let client = URLSession(configuration: config)
        defer { client.invalidateAndCancel() }
        let (bytes, response) = try await client.bytes(for: request("/v1/sessions/\(session)/events?after=\(cursor)"))
        try check(response)
        for try await line in bytes.lines {
            if let record = try JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any], match(record) {
                return true
            }
        }
        return false
    }

    private func request(_ path: String) throws -> URLRequest {
        var request = try URLRequest(url: XCTUnwrap(URL(string: url + path)))
        request.setValue("Bearer \(token.prefix { $0 != "," })", forHTTPHeaderField: "Authorization")
        request.setValue("command-journal-test", forHTTPHeaderField: "X-Ev-Client")
        return request
    }

    private func check(_ response: URLResponse) throws {
        let status = (response as? HTTPURLResponse)?.statusCode
        guard status == 200 else { throw URLError(.badServerResponse) }
    }
}
