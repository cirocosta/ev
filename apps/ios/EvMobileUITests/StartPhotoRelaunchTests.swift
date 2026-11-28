import XCTest

/// A photo start across a real end of the app (#1568). A synthetic photo
/// starts a session from a repository; the app is held before the create
/// request, or after the session exists and before the upload, then
/// terminated and launched again. Either way the photo is offered, never
/// sent on its own, and once the person sends it the session holds
/// exactly one input: no words, one image.
///
/// TEST_RUNNER_EV_START_PHOTOS=url,token names the server. It starts
/// real turns with the model named by TEST_RUNNER_EV_START_MODEL, from
/// TEST_RUNNER_EV_START_REPOSITORY (an address the repository sheet
/// takes); the sessions are archived at the end.
@MainActor
final class StartPhotoRelaunchTests: XCTestCase {
    func testAStartEndedDuringCreateResumesTheSameAttempt() async throws {
        let (app, server) = try setUp(hold: "create")
        let base = app.base
        let before = try await server.sessions()
        startWithPhoto(app)
        try await Task.sleep(for: .seconds(3))
        keep("1-held-create", of: app)
        app.terminate()

        // the same address paired again, under another token: nothing of
        // the start is offered there, and nothing is created or uploaded.
        app.launchEnvironment = base.merging(["EV_TOKEN": "another-pairing"]) { $1 }
        app.launch()
        try await Task.sleep(for: .seconds(8))
        XCTAssertFalse(app.buttons["saved-start-resume"].exists, "not offered to another pairing")
        keep("2-other-pairing", of: app)
        let afterOther = try await server.sessions().subtracting(before)
        for id in afterOther {
            let inputs = try await server.inputs(id)
            XCTAssertEqual(inputs.count, 0, "nothing sent on another pairing")
        }
        app.terminate()

        app.launchEnvironment = base
        app.launch()
        let resume = app.buttons["saved-start-resume"].firstMatch
        XCTAssertTrue(resume.waitForExistence(timeout: 20), "the unfinished start is offered")
        keep("2-offered-create", of: app)
        try await Task.sleep(for: .seconds(2))
        let made = try await server.sessions().subtracting(before)
        for id in made {
            let inputs = try await server.inputs(id)
            XCTAssertEqual(inputs.count, 0, "nothing sent on its own")
        }
        resume.tap()
        let session = try await newSession(server, since: before)
        try await expectOneImageInput(server, session)
        keep("3-resumed-create", of: app)
        app.terminate()
        try await server.archive(session)
    }

    func testAStartEndedBeforeItsUploadOffersThePhoto() async throws {
        let (app, server) = try setUp(hold: "upload")
        let base = app.base
        let before = try await server.sessions()
        startWithPhoto(app)
        let session = try await newSession(server, since: before)
        // held only once the session is ready and its message kept.
        try await server.waitReady(session)
        try await Task.sleep(for: .seconds(3))
        keep("1-held-upload", of: app)
        app.terminate()

        app.launchEnvironment = base.merging(["EV_OPEN": session]) { $1 }
        app.launch()
        let offer = app.buttons["recovered-review"].firstMatch
        XCTAssertTrue(offer.waitForExistence(timeout: 30), "the photo is offered")
        keep("2-offered-upload", of: app)
        try await Task.sleep(for: .seconds(2))
        let alone = try await server.inputs(session)
        XCTAssertEqual(alone.count, 0, "nothing sent on its own")
        offer.tap()
        let send = app.buttons["recovered-send"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        let photo = app.descendants(matching: .any)["recovered-photo-1"].firstMatch
        XCTAssertTrue(photo.waitForExistence(timeout: 5), "Review shows the photo Send will upload")
        XCTAssertEqual(photo.label, "Saved photo")
        keep("3-review-upload", of: app)
        send.tap()
        try await expectOneImageInput(server, session)
        keep("4-sent-upload", of: app)
        app.terminate()
        try await server.archive(session)
    }

    /// Ended after the first message was kept and before the pending start
    /// went: New Session does not offer the start again, and the session's
    /// own recovery sends the message once; afterwards New Session still
    /// offers nothing.
    func testAStartEndedDuringItsHandoffIsSentOnce() async throws {
        let (app, server) = try setUp(hold: "handoff")
        let base = app.base
        let before = try await server.sessions()
        startWithPhoto(app)
        let session = try await newSession(server, since: before)
        try await server.waitReady(session)
        try await Task.sleep(for: .seconds(3))
        keep("1-held-handoff", of: app)
        app.terminate()

        // entry point one: New Session, at launch.
        app.launchEnvironment = base
        app.launch()
        try await Task.sleep(for: .seconds(8))
        XCTAssertFalse(app.buttons["saved-start-resume"].exists, "handed off: not offered as a start")
        keep("2-new-session-handoff", of: app)
        app.terminate()

        // entry point two: the session, which offers its kept message.
        app.launchEnvironment = base.merging(["EV_OPEN": session]) { $1 }
        app.launch()
        let offer = app.buttons["recovered-review"].firstMatch
        XCTAssertTrue(offer.waitForExistence(timeout: 30), "the session offers the kept message")
        let alone = try await server.inputs(session)
        XCTAssertEqual(alone.count, 0, "nothing sent on its own")
        offer.tap()
        let send = app.buttons["recovered-send"].firstMatch
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        send.tap()
        try await expectOneImageInput(server, session)
        // back on New Session: still nothing to resume.
        app.navigationBars.buttons.firstMatch.tap()
        try await Task.sleep(for: .seconds(3))
        XCTAssertFalse(app.buttons["saved-start-resume"].exists, "settled: nothing to resume")
        keep("3-after-handoff", of: app)
        try await expectOneImageInput(server, session)
        app.terminate()
        try await server.archive(session)
    }

    private func setUp(hold: String) throws -> (XCUIApplication, Server) {
        let env = ProcessInfo.processInfo.environment
        guard let spec = env["EV_START_PHOTOS"] else {
            throw XCTSkip("set TEST_RUNNER_EV_START_PHOTOS=url,token")
        }
        let parts = spec.split(separator: ",", maxSplits: 1, omittingEmptySubsequences: false).map(String.init)
        let server = try Server(url: XCTUnwrap(URL(string: parts[0])), token: parts.count > 1 ? parts[1] : "")
        let base = ["EV_URL": "\(parts[0])#photos", "EV_TOKEN": server.token]
        let app = XCUIApplication()
        app.launchEnvironment = base.merging(["EV_START_HOLD": hold, "EV_START_PHOTO_FIXTURE": "1"]) { $1 }
        app.launch()
        return (app, server)
    }

    /// The fixture's photo, a repository, the model, and Start.
    private func startWithPhoto(_ app: XCUIApplication) {
        let env = ProcessInfo.processInfo.environment
        XCTAssertTrue(app.buttons["start-photo-1"].firstMatch.waitForExistence(timeout: 20), "no fixture photo")
        let chip = app.buttons["repository-chip"].firstMatch
        XCTAssertTrue(chip.waitForExistence(timeout: 10))
        chip.tap()
        let done = app.buttons["repository-done"].firstMatch
        XCTAssertTrue(done.waitForExistence(timeout: 10), "no repository sheet")
        // the address field sits below the recents: the sheet opens fully.
        app.collectionViews.firstMatch.swipeUp()
        let url = app.textFields["repository-url"].firstMatch
        XCTAssertTrue(url.waitForExistence(timeout: 10), "no address field")
        url.tap()
        url.typeText(env["EV_START_REPOSITORY"] ?? "github.com/cirocosta/ev")
        app.buttons["repository-add"].firstMatch.tap()
        done.tap()
        if let model = env["EV_START_MODEL"] {
            app.buttons["model-picker"].firstMatch.tap()
            let pick = app.buttons[model].firstMatch
            XCTAssertTrue(pick.waitForExistence(timeout: 10), "no model \(model)")
            pick.tap()
        }
        app.buttons["Start"].firstMatch.tap()
    }

    private func newSession(_ server: Server, since before: Set<String>) async throws -> String {
        var id: String?
        for _ in 0 ..< 240 where id == nil {
            id = try await server.sessions().subtracting(before).first
            try await Task.sleep(for: .milliseconds(250))
        }
        return try XCTUnwrap(id, "no session was made")
    }

    private func expectOneImageInput(_ server: Server, _ session: String) async throws {
        var recorded: [Server.Input] = []
        for _ in 0 ..< 20 where recorded.isEmpty {
            recorded = try await server.inputs(session)
        }
        // a moment more: a second send, if one were made, lands too.
        try await Task.sleep(for: .seconds(2))
        recorded = try await server.inputs(session)
        XCTAssertEqual(recorded.count, 1, "exactly one input")
        XCTAssertEqual(recorded.first?.text, "", "no words")
        XCTAssertEqual(recorded.first?.images, 1, "one image")
    }

    private struct Server {
        var url: URL
        var token: String

        struct Input {
            var text: String
            var images: Int
        }

        func request(_ path: String, method: String = "GET") -> URLRequest {
            var r = URLRequest(url: URL(string: url.absoluteString + path)!)
            r.httpMethod = method
            if !token.isEmpty {
                r.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
            }
            r.setValue("start-photo-test", forHTTPHeaderField: "X-Ev-Client")
            return r
        }

        func sessions() async throws -> Set<String> {
            let (data, _) = try await URLSession.shared.data(for: request("/v1/sessions"))
            let list = try JSONSerialization.jsonObject(with: data) as? [[String: Any]] ?? []
            return Set(list.compactMap { $0["id"] as? String })
        }

        /// Until the server has prepared the session's volume.
        func waitReady(_ id: String) async throws {
            for _ in 0 ..< 240 {
                let (data, _) = try await URLSession.shared.data(for: request("/v1/sessions/\(id)"))
                let info = try JSONSerialization.jsonObject(with: data) as? [String: Any]
                if (info?["provisioning"] as? [String: Any])?["ready"] as? Bool == true {
                    return
                }
                try await Task.sleep(for: .milliseconds(500))
            }
        }

        func archive(_ id: String) async throws {
            var r = request("/v1/sessions/\(id)/archive", method: "PUT")
            r.setValue("application/json", forHTTPHeaderField: "Content-Type")
            r.httpBody = Data("{}".utf8)
            _ = try await URLSession.shared.data(for: r)
        }

        /// The session's journaled inputs: its stream, read for a moment.
        func inputs(_ id: String) async throws -> [Input] {
            let (bytes, _) = try await URLSession.shared.bytes(for: request("/v1/sessions/\(id)/events?after=0"))
            let box = Box()
            let reader = Task {
                for try await line in bytes.lines {
                    guard let object = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                          object["type"] as? String == "input",
                          let input = object["input"] as? [String: Any]
                    else { continue }
                    let images = (input["attachments"] as? [Any])?.count ?? 0
                    box.append(Input(text: input["text"] as? String ?? "", images: images))
                }
            }
            try await Task.sleep(for: .seconds(2))
            reader.cancel()
            return box.all
        }
    }

    private final class Box: @unchecked Sendable {
        private let lock = NSLock()
        private var inputs: [Server.Input] = []
        func append(_ input: Server.Input) {
            lock.withLock { inputs.append(input) }
        }

        var all: [Server.Input] {
            lock.withLock { inputs }
        }
    }
}

private extension XCUIApplication {
    /// The launch environment without the hold and the fixture.
    var base: [String: String] {
        launchEnvironment.filter { $0.key == "EV_URL" || $0.key == "EV_TOKEN" }
    }
}
