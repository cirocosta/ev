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

        func status(_ id: String) async throws -> String {
            let (data, _) = try await URLSession.shared.data(for: request("/v1/sessions/\(id)"))
            let entry = try JSONSerialization.jsonObject(with: data) as? [String: Any] ?? [:]
            return entry["status"] as? String ?? ""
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
