import XCTest

/// A start's first message across a real end of the app (#1566). The app
/// is held at the first send, or after the server took it but before the
/// receipt, then terminated and launched again on the session. The
/// server must end up with exactly one input of that text.
///
/// Runs against a throwaway server, never one holding real sessions:
/// TEST_RUNNER_EV_FIRST_INPUT=url,token. The fixture server in the README
/// (`scripts/github-fixture.py` behind an ev server with its own
/// EV_STATE) does; the turn the input starts may fail without a model
/// login, which this test does not need.
@MainActor
final class FirstInputRelaunchTests: XCTestCase {
    func testAStartEndedBeforeItsSendSendsItOnce() async throws {
        try await relaunch(at: "send")
    }

    func testAStartEndedBeforeItsReceiptSendsItOnce() async throws {
        try await relaunch(at: "receipt")
    }

    private struct Server {
        var url: URL
        var token: String

        func request(_ path: String) -> URLRequest {
            var r = URLRequest(url: URL(string: url.absoluteString + path)!)
            r.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
            r.setValue("first-input-test", forHTTPHeaderField: "X-Ev-Client")
            return r
        }

        func sessions() async throws -> Set<String> {
            let (data, _) = try await URLSession.shared.data(for: request("/v1/sessions"))
            let list = try JSONSerialization.jsonObject(with: data) as? [[String: Any]] ?? []
            return Set(list.compactMap { $0["id"] as? String })
        }

        /// The texts of the session's journaled inputs: its stream, read
        /// for a moment, then let go.
        func inputs(_ id: String) async throws -> [String] {
            let (bytes, _) = try await URLSession.shared.bytes(for: request("/v1/sessions/\(id)/events?after=0"))
            let box = Box()
            let reader = Task {
                for try await line in bytes.lines {
                    guard let object = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                          object["type"] as? String == "input",
                          let input = object["input"] as? [String: Any], let text = input["text"] as? String
                    else { continue }
                    box.append(text)
                }
            }
            try await Task.sleep(for: .seconds(2))
            reader.cancel()
            return box.texts
        }
    }

    private final class Box: @unchecked Sendable {
        private let lock = NSLock()
        private var all: [String] = []
        func append(_ text: String) {
            lock.withLock { all.append(text) }
        }

        var texts: [String] {
            lock.withLock { all }
        }
    }

    private func relaunch(at point: String) async throws {
        guard let spec = ProcessInfo.processInfo.environment["EV_FIRST_INPUT"] else {
            throw XCTSkip("set TEST_RUNNER_EV_FIRST_INPUT=url,token of a throwaway server")
        }
        let parts = spec.split(separator: ",", maxSplits: 1).map(String.init)
        let server = try Server(url: XCTUnwrap(URL(string: parts[0])), token: parts.count > 1 ? parts[1] : "")
        let prompt = "relaunch check \(point) \(UUID().uuidString.prefix(8))"
        let before = try await server.sessions()

        let app = XCUIApplication()
        let base = ["EV_URL": "\(parts[0])#throwaway", "EV_TOKEN": server.token]
        app.launchEnvironment = base.merging(["EV_FIRST_INPUT_HOLD": point]) { $1 }
        app.launch()
        let composer = app.textViews["composer"].exists ? app.textViews["composer"] : app.textFields["composer"]
        XCTAssertTrue(composer.waitForExistence(timeout: 20), "no composer")
        composer.tap()
        composer.typeText(prompt)
        app.buttons["Start"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts[prompt].firstMatch.waitForExistence(timeout: 20), "the session did not open")

        var id: String?
        for _ in 0 ..< 40 where id == nil {
            id = try await server.sessions().subtracting(before).first
            try await Task.sleep(for: .milliseconds(250))
        }
        let session = try XCTUnwrap(id, "no session was made")
        if point == "receipt" {
            var recorded: [String] = []
            for _ in 0 ..< 10 where recorded.isEmpty {
                recorded = try await server.inputs(session)
            }
            XCTAssertEqual(recorded, [prompt], "the server took the first send")
        } else {
            let recorded = try await server.inputs(session)
            XCTAssertEqual(recorded, [], "held before it went")
        }
        keep("1-held-\(point)", of: app)
        app.terminate()

        app.launchEnvironment = base.merging(["EV_OPEN": session]) { $1 }
        app.launch()
        XCTAssertTrue(app.staticTexts[prompt].firstMatch.waitForExistence(timeout: 20), "the reopened session")
        var recorded: [String] = []
        for _ in 0 ..< 10 where recorded.isEmpty {
            recorded = try await server.inputs(session)
        }
        // a moment more: a second send, if one were made, lands too.
        try await Task.sleep(for: .seconds(2))
        recorded = try await server.inputs(session)
        XCTAssertEqual(recorded, [prompt], "exactly one input, of that text")
        keep("2-relaunched-\(point)", of: app)
        app.terminate()
    }
}
