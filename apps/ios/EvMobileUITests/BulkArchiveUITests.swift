import XCTest

/// Several idle sessions archived together from the Sessions list
/// (#1484): Select, Select All, Archive, one confirmation, and the server
/// closes each. Runs against a throwaway server only, as it archives
/// sessions there: TEST_RUNNER_EV_BULK=url,token.
@MainActor
final class BulkArchiveUITests: XCTestCase {
    private struct Server {
        var url: String
        var token: String

        func request(_ path: String, method: String = "GET", body: String? = nil) -> URLRequest {
            var r = URLRequest(url: URL(string: url + path)!)
            r.httpMethod = method
            r.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
            r.setValue("bulk-archive-test", forHTTPHeaderField: "X-Ev-Client")
            if let body {
                r.httpBody = Data(body.utf8)
                r.setValue("application/json", forHTTPHeaderField: "Content-Type")
            }
            return r
        }

        func create(_ id: String, cwd: String) async throws {
            _ = try await URLSession.shared.data(for: request(
                "/v1/sessions", method: "POST", body: #"{"id":"\#(id)","cwd":"\#(cwd)"}"#
            ))
        }

        /// Archives `id`, deletes it, and makes a new session under the same
        /// id: another life of it, as another client might.
        func replace(_ id: String, cwd: String) async throws {
            _ = try await URLSession.shared.data(for: request("/v1/sessions/\(id)/archive", method: "PUT", body: "{}"))
            _ = try await URLSession.shared.data(for: request("/v1/sessions/\(id)", method: "DELETE"))
            try await create(id, cwd: cwd)
        }

        func status(_ id: String) async throws -> String {
            let (data, _) = try await URLSession.shared.data(for: request("/v1/sessions/\(id)"))
            let entry = try JSONSerialization.jsonObject(with: data) as? [String: Any] ?? [:]
            return entry["status"] as? String ?? ""
        }
    }

    private func server(_ key: String) throws -> Server {
        guard let spec = ProcessInfo.processInfo.environment[key] else {
            throw XCTSkip("set TEST_RUNNER_\(key)=url,token of a throwaway server")
        }
        let parts = spec.split(separator: ",", maxSplits: 1).map(String.init)
        return Server(url: parts[0], token: parts.count > 1 ? parts[1] : "")
    }

    /// Makes `count` idle sessions, opens the list, selects all; their ids.
    private func selectAll(_ count: Int, on server: Server, app: XCUIApplication) async throws -> [String] {
        let ids = (0 ..< count).map { _ in UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased() }
        for id in ids {
            try await server.create(id, cwd: Self.cwd(id))
        }
        app.launchEnvironment = ["EV_URL": "\(server.url)#throwaway", "EV_TOKEN": server.token]
        app.launch()
        let back = app.navigationBars.buttons.element(boundBy: 0)
        XCTAssertTrue(back.waitForExistence(timeout: 20))
        back.tap()
        let select = app.buttons["bulk-select"].firstMatch
        XCTAssertTrue(select.waitForExistence(timeout: 20), "no Select on the list")
        for id in ids {
            XCTAssertTrue(app.descendants(matching: .any)["session-\(id)"].firstMatch.waitForExistence(timeout: 10))
        }
        select.tap()
        app.buttons["Select All"].firstMatch.tap()
        return ids
    }

    private static func cwd(_ id: String) -> String {
        let cwd = NSTemporaryDirectory() + "ev-bulk-\(id.prefix(8))"
        try? FileManager.default.createDirectory(atPath: cwd, withIntermediateDirectories: true)
        return cwd
    }

    private func confirm(_ app: XCUIApplication) {
        app.buttons["bulk-archive"].firstMatch.tap()
        let confirm = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Archive '")).firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "one confirmation for all")
        confirm.tap()
    }

    /// One picked life is replaced by another client before the archive:
    /// the others are archived, the replacement is not, and one line says
    /// so, with the list still selecting.
    func testAMixedBatchSaysWhatHappened() async throws {
        let server = try server("EV_BULK")
        let app = XCUIApplication()
        let ids = try await selectAll(3, on: server, app: app)
        try await server.replace(ids[0], cwd: Self.cwd(ids[0]))
        confirm(app)
        let summary = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'replaced'")).firstMatch
        XCTAssertTrue(summary.waitForExistence(timeout: 20), "one line for the batch")
        XCTAssertTrue(summary.label.contains("2 archived"), summary.label)
        XCTAssertTrue(app.buttons["bulk-archive"].exists, "still selecting after a mixed batch")
        keep("4-mixed", of: app)
        let replaced = try await server.status(ids[0])
        XCTAssertEqual(replaced, "idle", "the replacement is not archived")
    }

    /// A machine that cannot guard an archive by both turn and life gets
    /// nothing sent: the rows are said to need archiving one at a time.
    func testAnOlderServerArchivesNothingTogether() async throws {
        let server = try server("EV_BULK_LEGACY")
        let app = XCUIApplication()
        let ids = try await selectAll(2, on: server, app: app)
        confirm(app)
        let summary = app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'one at a time'")).firstMatch
        XCTAssertTrue(summary.waitForExistence(timeout: 20), "said, not sent")
        keep("5-older-server", of: app)
        for id in ids {
            let status = try await server.status(id)
            XCTAssertEqual(status, "idle", "nothing was archived")
        }
    }

    func testIdleSessionsAreArchivedTogether() async throws {
        guard let spec = ProcessInfo.processInfo.environment["EV_BULK"] else {
            throw XCTSkip("set TEST_RUNNER_EV_BULK=url,token of a throwaway server")
        }
        let parts = spec.split(separator: ",", maxSplits: 1).map(String.init)
        let server = Server(url: parts[0], token: parts.count > 1 ? parts[1] : "")
        let ids = (0 ..< 3).map { _ in UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased() }
        for id in ids {
            let cwd = NSTemporaryDirectory() + "ev-bulk-\(id.prefix(8))"
            try FileManager.default.createDirectory(atPath: cwd, withIntermediateDirectories: true)
            try await server.create(id, cwd: cwd)
        }

        let app = XCUIApplication()
        app.launchEnvironment = ["EV_URL": "\(server.url)#throwaway", "EV_TOKEN": server.token]
        app.launch()
        // from the new session page, back to all sessions.
        let back = app.navigationBars.buttons.element(boundBy: 0)
        XCTAssertTrue(back.waitForExistence(timeout: 20))
        back.tap()
        let select = app.buttons["bulk-select"].firstMatch
        XCTAssertTrue(select.waitForExistence(timeout: 20), "no Select on the list")
        for id in ids {
            XCTAssertTrue(app.descendants(matching: .any)["session-\(id)"].firstMatch.waitForExistence(timeout: 10))
        }
        select.tap()
        // a tap on a row selects it, with the list's own mark.
        let first = app.descendants(matching: .any)["session-\(ids[0])"].firstMatch
        first.tap()
        XCTAssertTrue(app.staticTexts["1 Selected"].waitForExistence(timeout: 5), "a tapped row is selected")
        let cell = app.cells.containing(.any, identifier: "session-\(ids[0])").firstMatch
        XCTAssertTrue(cell.isSelected, "marked selected")
        keep("0-one-selected", of: app)
        app.buttons["Select All"].firstMatch.tap()
        let count = app.staticTexts["bulk-count"].firstMatch
        XCTAssertTrue(count.waitForExistence(timeout: 5))
        XCTAssertTrue(count.label.hasSuffix("Selected"), "picked: \(count.label)")
        keep("1-selected", of: app)
        app.buttons["bulk-archive"].firstMatch.tap()
        let confirm = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Archive '")).firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "one confirmation for all")
        keep("2-confirm", of: app)
        confirm.tap()
        // a full success leaves selecting: its Archive bar goes.
        let bar = app.buttons["bulk-archive"]
        XCTAssertTrue(bar.waitForNonExistence(timeout: 20), "back to browsing after a full success")
        for id in ids {
            var status = ""
            for _ in 0 ..< 40 where status != "closed" {
                status = try await server.status(id)
                try await Task.sleep(for: .milliseconds(250))
            }
            XCTAssertEqual(status, "closed", "\(id) archived on the server")
        }
        keep("3-after", of: app)
    }
}
