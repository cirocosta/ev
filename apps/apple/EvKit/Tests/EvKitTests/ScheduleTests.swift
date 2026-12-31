@testable import EvKit
import Foundation
import Testing

private let scheduleID = String(repeating: "a", count: 32)
private let sessionID = String(repeating: "c", count: 32)
private let unreadableID = String(repeating: "b", count: 32)

/// The shape emitted by status_row and interval_history; IDs and times are fixtures.
private let statusFields = #"""
"id":"\#(scheduleID)","state":"active","instruction":"check the build",
"session":"cccccccccccccccccccccccccccccccc","expires":1900000000,
"interval":{"interval":600,"next_due":1800000600,"pending":{"due":1800000000,"expires":1800000600},
"revision":2,"paused":false},"bound":false,"budget":{"admitted":2,"limit":256},
"next_run":1800000000,"put_off":{"at":1800000001,"reason":"assistant busy"}
"""#

@Test func scheduleListAcceptsPagedResponsesWithoutHistory() async throws {
    let client = ServerStub.client { index, request in
        #expect(request.httpMethod == "GET")
        #expect(request.url?.path() == "/v1/schedules")
        if index == 0 {
            #expect(request.url?.query() == "session=\(sessionID)")
            return .init(body: Data(#"{"schedules":[{\#(statusFields)}],"next_after":"\#(scheduleID)"}"#.utf8))
        }
        #expect(request.url?.query() == "session=\(sessionID)&after=\(scheduleID)")
        let page = #"""
        {"schedules":[{"id":"\#(unreadableID)","state":"unreadable",
         "error":"this schedule cannot be read: invalid JSON"},
        {"id":"dddddddddddddddddddddddddddddddd","state":"future-state"}],"next_after":null}
        """#
        return .init(body: Data(page.utf8))
    }
    let rows = try #require(await client.schedules(of: sessionID))
    #expect(rows.map(\.state) == ["active", "unreadable", "future-state"])
    let active = try #require(rows.first)
    #expect(active.instruction == "check the build")
    #expect(active.interval?.seconds == 600)
    #expect(active.interval?.revision == 2)
    #expect(active.interval?.pending?.due == 1_800_000_000)
    #expect(active.nextRun == 1_800_000_000)
    #expect(active.putOff?.reason == "assistant busy")
    #expect(active.history == nil)
    let unreadable = try #require(rows.first { $0.id == unreadableID })
    #expect(unreadable.interval == nil)
    #expect(unreadable.error == "this schedule cannot be read: invalid JSON")
    #expect(ServerStub.requests(of: client).count == 2)
}

@Test func scheduleListReadsTimerAndTickerHistoryInOneResponse() async throws {
    let timerID = String(repeating: "0", count: 32)
    let page = #"""
    {"schedules":[
      {"id":"\#(timerID)","kind":"timer","state":"done","instruction":"check once",
       "session":"\#(sessionID)","expires":1900000000,
       "interval":{"interval":0,"next_due":null,"pending":null,"revision":1,"paused":false},
       "bound":false,"budget":{"admitted":1,"limit":1},"next_run":null,"put_off":null,
       "history":[{"run":{"session":"\#(sessionID)","incarnation":"dddddddddddddddddddddddddddddddd",
         "input_id":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee","revision":1,"admission":{"seq":9},
         "occurrence":{"due":1800000000,"expires":null}},
         "observation":{"delivery":"delivered","delivery_seq":11,"turn":"turn-1",
         "outcome":{"status":"done","seq":12}}}]},
      {"id":"\#(scheduleID)","kind":"ticker","state":"active","instruction":"check again",
       "session":"\#(sessionID)","expires":1900000000,
       "interval":{"interval":600,"next_due":1800000600,"pending":null,"revision":1,"paused":false},
       "bound":false,"budget":{"admitted":0,"limit":256},"next_run":1800000600,"put_off":null,"history":[]}
    ],"next_after":null}
    """#
    let client = ServerStub.client { _, request in
        #expect(request.httpMethod == "GET")
        #expect(request.url?.path() == "/v1/schedules")
        #expect(request.url?.query() == "session=\(sessionID)")
        return .init(body: Data(page.utf8))
    }
    let rows = try #require(await client.schedules(of: sessionID))
    #expect(ServerStub.requests(of: client).count == 1)
    try #require(rows.map(\.id) == [timerID, scheduleID])
    #expect(rows.map(\.kind) == ["timer", "ticker"])
    let timer = rows[0]
    #expect(timer.state == "done")
    #expect(timer.interval?.seconds == 0)
    #expect(timer.interval?.nextDue == nil)
    #expect(timer.nextRun == nil)
    let history = try #require(timer.history)
    try #require(history.count == 1)
    let entry = history[0]
    #expect(entry.run.occurrence.due == 1_800_000_000)
    #expect(entry.run.occurrence.expires == nil)
    #expect(entry.observation.outcome?.status == "done")
    let ticker = rows[1]
    #expect(ticker.interval?.seconds == 600)
    #expect(ticker.history == [])
}

@Test func scheduleDetailSeparatesAdmissionDeliveryAndOutcome() async throws {
    let run = #"""
    "session":"cccccccccccccccccccccccccccccccc","incarnation":"dddddddddddddddddddddddddddddddd",
    "occurrence":{"due":1799999400,"expires":1800000000},"revision":1
    """#
    let detail = #"""
    {\#(statusFields),"history":[
      {"run":{\#(run),"input_id":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee","admission":{"seq":9,"lineage":"fence"}},
       "observation":{"delivery":"delivered","delivery_seq":11,"turn":"turn-1","outcome":{"status":"done","seq":12}}},
      {"run":{\#(run),"input_id":"ffffffffffffffffffffffffffffffff","admission":{"seq":13}},
       "observation":{"delivery":"unknown"}}
    ]}
    """#
    let client = ServerStub.client { _, request in
        #expect(request.httpMethod == "GET")
        #expect(request.url?.path() == "/v1/schedules/\(scheduleID)")
        return .init(body: Data(detail.utf8))
    }
    let schedule = try await client.schedule(scheduleID)
    let history = try #require(schedule.history)
    try #require(history.count == 2)
    #expect(schedule.budget?.admitted == 2)
    #expect(history[0].run.admission.seq == 9)
    #expect(history[0].observation.deliverySeq == 11)
    #expect(history[0].observation.outcome?.status == "done")
    #expect(history[1].run.admission.lineage == nil)
    #expect(history[1].observation.delivery == "unknown")
    #expect(history[1].observation.outcome == nil)
}

@Test func scheduleListDistinguishesAnUnsupportedServerFromAnEmptyList() async throws {
    let client = ServerStub.client { index, _ in
        switch index {
        case 0: .init(status: 404)
        case 1: .init(body: Data(#"{"schedules":[],"next_after":null}"#.utf8))
        case 2: .init(body: Data(#"{"schedules":[],"next_after":"\#(scheduleID)"}"#.utf8))
        default: .init(status: 404)
        }
    }
    #expect(try await client.schedules(of: sessionID) == nil)
    #expect(try await client.schedules(of: sessionID) == [])
    let error = await #expect(throws: EvError.self) { try await client.schedules(of: sessionID) }
    #expect(error?.status == 404, "a later page failure must not masquerade as an unsupported server")
}

@Test func scheduleListRejectsACursorThatDoesNotAdvance() async throws {
    let client = ServerStub.client { index, request in
        switch index {
        case 0:
            #expect(request.url?.query() == "session=\(sessionID)")
        case 1:
            #expect(request.url?.query() == "session=\(sessionID)&after=\(scheduleID)")
        default:
            // Keep the fixture finite even if the client repeats a request.
            return .init(body: Data(#"{"schedules":[],"next_after":null}"#.utf8))
        }
        return .init(body: Data(#"{"schedules":[],"next_after":"\#(scheduleID)"}"#.utf8))
    }
    let error = await #expect(throws: EvError.self) { try await client.schedules(of: sessionID) }
    #expect(error?.status == 502)
    #expect(error?.code == "invalid_result")
    #expect(ServerStub.requests(of: client).count == 2)
}

@Test func scheduleChangesSendObservedRevisionAndSurfaceConflicts() async throws {
    let client = ServerStub.client { index, request in
        let path = "/v1/schedules/\(scheduleID)"
        if index < 3 {
            #expect(request.httpMethod == "POST")
            #expect(request.url?.path() == path + "/" + ["pause", "resume", "cancel"][index])
            let body = request.httpBody ?? bodyData(request)
            let revision = try? JSONDecoder().decode([String: UInt64].self, from: body)
            #expect(revision == ["revision": UInt64(index + 3)])
        } else {
            #expect(request.httpMethod == "DELETE")
            #expect(request.url?.path() == path)
            #expect((request.httpBody ?? bodyData(request)).isEmpty)
        }
        if index == 2 {
            return .init(status: 409, body: Data(#"{"error":"schedule revision changed"}"#.utf8))
        }
        return .init(body: Data(#"{"id":"\#(scheduleID)"}"#.utf8))
    }
    try await client.pauseSchedule(scheduleID, revision: 3)
    try await client.resumeSchedule(scheduleID, revision: 4)
    let error = await #expect(throws: EvError.self) { try await client.cancelSchedule(scheduleID, revision: 5) }
    #expect(error?.status == 409)
    try await client.deleteSchedule(scheduleID)
    #expect(ServerStub.requests(of: client).count == 4)
}
