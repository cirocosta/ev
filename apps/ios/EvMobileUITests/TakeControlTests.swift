import XCTest

/// A decision refused because another client holds control (#1500): the
/// page offers Take Control, taking it sends no decision, and the person
/// decides again themselves. The test stands in for Desk by claiming the
/// session over HTTP. Runs against a throwaway server only, as it starts
/// sessions that run a model there: TEST_RUNNER_EV_TAKE_CONTROL=url,token.
@MainActor
final class TakeControlTests: XCTestCase {
    private struct Server {
        var url: String
        var token: String

        func request(_ path: String, body: String? = nil) -> URLRequest {
            var r = URLRequest(url: URL(string: url + path)!)
            r.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
            r.setValue("desk-stand-in", forHTTPHeaderField: "X-Ev-Client")
            if let body {
                r.httpMethod = "POST"
                r.httpBody = Data(body.utf8)
                r.setValue("application/json", forHTTPHeaderField: "Content-Type")
            }
            return r
        }

        func sessions() async throws -> Set<String> {
            let (data, _) = try await URLSession.shared.data(for: request("/v1/sessions"))
            let list = try JSONSerialization.jsonObject(with: data) as? [[String: Any]] ?? []
            return Set(list.compactMap { $0["id"] as? String })
        }

        func command(_ id: String, _ body: String) async throws {
            _ = try await URLSession.shared.data(for: request("/v1/sessions/\(id)/commands", body: body))
        }

        func claim(_ id: String) async throws {
            try await command(id, #"{"type":"control.claim"}"#)
        }

        /// How many records of `type` the session's journal holds: its
        /// stream, read for a moment.
        func count(_ type: String, in id: String) async throws -> Int {
            let events = request("/v1/sessions/\(id)/events?after=0")
            let (bytes, _) = try await URLSession.shared.bytes(for: events)
            let box = Counter()
            let reader = Task {
                let record = #""type":"\#(type)""#
                for try await line in bytes.lines where line.contains(record) && line.contains(#""seq""#) {
                    box.add()
                }
            }
            try await Task.sleep(for: .seconds(2))
            reader.cancel()
            return box.value
        }
    }

    private final class Counter: @unchecked Sendable {
        private let lock = NSLock()
        private var n = 0
        func add() {
            lock.withLock { n += 1 }
        }

        var value: Int {
            lock.withLock { n }
        }
    }

    private func server() throws -> Server {
        guard let spec = ProcessInfo.processInfo.environment["EV_TAKE_CONTROL"] else {
            throw XCTSkip("set TEST_RUNNER_EV_TAKE_CONTROL=url,token of a throwaway server")
        }
        let parts = spec.split(separator: ",", maxSplits: 1).map(String.init)
        return Server(url: parts[0], token: parts.count > 1 ? parts[1] : "")
    }

    /// Starts a session with `prompt` and returns the app and its id.
    private func start(_ prompt: String, on server: Server) async throws -> (XCUIApplication, String) {
        let before = try await server.sessions()
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": "\(server.url)#throwaway", "EV_TOKEN": server.token, "EV_PHRASES": "off"]
        app.launch()
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 20))
        composer.tap()
        composer.typeText(prompt)
        app.buttons["Start"].firstMatch.tap()
        var id: String?
        for _ in 0 ..< 40 where id == nil {
            id = try await server.sessions().subtracting(before).first
            try await Task.sleep(for: .milliseconds(250))
        }
        return try (app, XCTUnwrap(id, "no session was made"))
    }

    func testAQuestionRefusedForControlOffersTakeControl() async throws {
        let server = try server()
        let (app, id) = try await start(
            "Use your ask tool to ask me one multiple-choice question: red or blue? Then wait.", on: server
        )
        let answer = app.staticTexts["Answer"].firstMatch
        XCTAssertTrue(answer.waitForExistence(timeout: 90), "no question was asked")
        try await server.claim(id) // Desk takes control.
        answer.tap()
        app.buttons["Red"].firstMatch.tap()
        app.buttons["Send Answer"].firstMatch.tap()
        let take = app.buttons["take-control"].firstMatch
        XCTAssertTrue(take.waitForExistence(timeout: 10), "the refusal offers Take Control")
        keep("1-question-refused", of: app)
        let refusedAnswers = try await server.count("answer", in: id)
        XCTAssertEqual(refusedAnswers, 0, "the refused answer was not recorded")
        take.tap()
        XCTAssertTrue(app.buttons["Send Answer"].waitForExistence(timeout: 10))
        XCTAssertFalse(take.waitForExistence(timeout: 2), "control taken: the offer goes")
        keep("2-question-after-take-control", of: app)
        let tookAnswers = try await server.count("answer", in: id)
        XCTAssertEqual(tookAnswers, 0, "taking control sent no answer")
        app.buttons["Send Answer"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Answer: Red"].waitForExistence(timeout: 15), "answered once, by the person")
        let answers = try await server.count("answer", in: id)
        XCTAssertEqual(answers, 1)
    }

    func testAnApprovalRefusedForControlOffersTakeControl() async throws {
        let server = try server()
        // a session that asks before it runs a command, made here, as the
        // phone starts its own with the server's usual permissions.
        let id = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        let cwd = NSTemporaryDirectory() + "ev-take-control-\(id.prefix(8))"
        try FileManager.default.createDirectory(atPath: cwd, withIntermediateDirectories: true)
        _ = try await URLSession.shared.data(for: server.request(
            "/v1/sessions", body: #"{"id":"\#(id)","cwd":"\#(cwd)","permissions":"ask"}"#
        ))
        try await server.command(id, #"{"type":"control.claim"}"#)
        let input = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        let ask = "Run the shell command date and tell me what it printed."
        try await server.command(id, #"{"type":"input.submit","id":"\#(input)","mode":"queue","text":"\#(ask)"}"#)
        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": "\(server.url)#throwaway", "EV_TOKEN": server.token, "EV_OPEN": id]
        app.launch()
        let approve = app.buttons["Approve"].firstMatch
        XCTAssertTrue(approve.waitForExistence(timeout: 90), "no approval was asked for")
        // Desk holds control: the test claimed it before the phone opened.
        approve.tap()
        let take = app.buttons["take-control"].firstMatch
        XCTAssertTrue(take.waitForExistence(timeout: 10), "the refusal offers Take Control")
        keep("3-approval-refused", of: app)
        let refused = try await server.count("decision", in: id)
        XCTAssertEqual(refused, 0, "the refused decision was not recorded")
        take.tap()
        XCTAssertFalse(take.waitForExistence(timeout: 3), "control taken: the offer goes")
        keep("4-approval-after-take-control", of: app)
        let took = try await server.count("decision", in: id)
        XCTAssertEqual(took, 0, "taking control sent no decision")
        approve.tap()
        let decided = try await server.count("decision", in: id)
        XCTAssertEqual(decided, 1, "approved once, by the person")
    }
}
