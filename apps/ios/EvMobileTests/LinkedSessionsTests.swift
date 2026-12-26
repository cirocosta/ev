@testable import ev
import EvKit
import Foundation
import Testing

@MainActor struct LinkedSessionsTests {
    @Test func linkedObservationsExpireFromRequestStartAndCannotCrossABinding() throws {
        let parent = String(repeating: "a", count: 32)
        let life = String(repeating: "b", count: 32)
        let lineage = String(repeating: "c", count: 32)
        let id = String(repeating: "d", count: 32)
        let endpoint = try Endpoint(baseURL: #require(URL(string: "http://fixture.test")), token: "", pairing: "one")
        let scope = LinkedScope(endpoint: endpoint, parent: parent, incarnation: life, lineage: lineage, epoch: 1)
        let request = try #require(scope.request([id]))
        let data = Data(
            #"""
            {"parent":"\#(parent)","incarnation":"\#(life)","lineage":"\#(lineage)",
             "children":[{"session":"\#(id)","status":"observed_running"}]}
            """#.utf8
        )
        let reply = try JSONDecoder().decode(LinkedStatusResponse.self, from: data)
        var transcript = Transcript()
        let start = try JSONDecoder().decode(
            Event.self,
            from: Data(
                #"""
                {"seq":1,"type":"delegation","delegation":{"action":"start","child":"\#(id)",
                 "call":"c","machine":"","status":"starting","task":"Check"}}
                """#.utf8
            )
        )
        transcript.apply(start)
        let child = try #require(transcript.linked.rows.first)
        let began = ContinuousClock.now
        var receipts = LinkedObservations()
        receipts.receive(
            reply,
            request: request,
            scope: scope,
            currentScope: scope,
            bindings: [child],
            current: [child],
            started: began,
            now: began.advanced(by: .seconds(4))
        )
        #expect(receipts.status(child, scope: scope, now: began.advanced(by: .seconds(4))) == .running)
        #expect(receipts.status(child, scope: scope, now: began.advanced(by: .seconds(5))) == .unknown)
        #expect(receipts.status(child, scope: nil, now: began) == .unknown)
        let newScope = LinkedScope(endpoint: endpoint, parent: parent, incarnation: life, lineage: lineage, epoch: 2)
        #expect(receipts.status(child, scope: newScope, now: began) == .unknown)
        var resumedScope = scope
        resumedScope.visibilityEpoch = 2
        #expect(receipts.status(child, scope: resumedScope, now: began) == .unknown)
        var resumed = LinkedObservations()
        resumed.receive(
            reply,
            request: request,
            scope: scope,
            currentScope: resumedScope,
            bindings: [child],
            current: [child],
            started: began,
            now: began
        )
        #expect(resumed.receipts.isEmpty) // old response held across scene inactive/active

        var changed = child
        changed.revision = 2
        #expect(receipts.status(changed, scope: scope, now: began) == .unknown)
        receipts.receive(
            reply,
            request: request,
            scope: scope,
            currentScope: newScope,
            bindings: [child],
            current: [changed],
            started: began,
            now: began
        )
        #expect(receipts.status(changed, scope: newScope, now: began) == .unknown)
        receipts.expire(began.advanced(by: .seconds(5)))
        #expect(receipts.receipts.isEmpty)
        receipts.receive(
            reply,
            request: request,
            scope: scope,
            currentScope: scope,
            bindings: [child],
            current: [child],
            started: began,
            now: began.advanced(by: .seconds(5))
        )
        #expect(receipts.receipts.isEmpty)

        let info = try JSONDecoder().decode(
            SessionInfo.self,
            from: Data(
                #"{"id":"\#(id)","incarnation":"\#(life)","parent":{"session":"\#(parent)","machine":"","call":"c"}}"#
                    .utf8
            )
        )
        #expect(LinkedNavigation.verified(info, scope: scope, binding: child, started: began, now: began) != nil)
        let wrong = try JSONDecoder().decode(
            SessionInfo.self,
            from: Data(
                #"""
                {"id":"\#(id)","incarnation":"\#(life)",
                 "parent":{"session":"\#(parent)","machine":"","call":"other"}}
                """#.utf8
            )
        )
        #expect(LinkedNavigation.verified(wrong, scope: scope, binding: child, started: began, now: began) == nil)
        let malformed = try JSONDecoder().decode(
            SessionInfo.self,
            from: Data(#"{"id":"\#(id)","incarnation":" ","parent":{"session":"\#(parent)","machine":"","call":"c"}}"#
                .utf8)
        )
        #expect(LinkedNavigation.verified(malformed, scope: scope, binding: child, started: began, now: began) == nil)
        var selection = LinkedOpenSelection()
        selection.queue(child)
        let held = selection.pending
        #expect(held == child)
        let firstOpen = selection.consume() // another verified tap wins the sheet
        #expect(firstOpen)
        #expect(selection.pending == nil)
        #expect(held != selection.pending) // held validation cannot dispatch now
        selection.queue(child)
        #expect(selection.pending == nil)
        let secondOpen = selection.consume()
        #expect(!secondOpen)
    }

    @Test func linkedReplayPublishesOnlyAtCatchUpAndNeverRebuildsFeed() throws {
        let parent = String(repeating: "a", count: 32)
        let child = String(repeating: "b", count: 32)
        let life = String(repeating: "c", count: 32)
        let model = try SessionModel(
            client: EvClient(endpoint: Endpoint(baseURL: #require(URL(string: "http://fixture.test")), token: "")),
            id: parent, info: nil, submit: { _ in }
        )
        let decode: (String) throws -> Event = { try JSONDecoder().decode(Event.self, from: Data($0.utf8)) }
        _ = model.beginFollowing()
        try model
            .receive(
                .event(
                    decode(#"{"seq":1,"type":"session","session":{"id":"\#(parent)","incarnation":"\#(life)"}}"#)
                )
            )
        try model
            .receive(
                .event(
                    decode(
                        #"{"seq":2,"type":"delegation","delegation":{"action":"start","child":"\#(child)","#
                            + #""call":"c","machine":"","status":"starting"}}"#
                    )
                )
            )
        #expect(model.linkedChildren.isEmpty)
        try model.receive(.event(decode(#"{"type":"live"}"#))) // no typed live payload
        #expect(model.linkedChildren.isEmpty && !model.caughtUp)
        try model.receive(.event(decode(#"{"type":"live","live":{"status":{}}}"#)))
        #expect(model.linkedChildren.count == 1)
        let projections = model.projections
        let binding = model.linkedChildren
        for seq in 3 ... 1000 {
            try model.receive(.event(decode(#"{"seq":\#(seq),"type":"unrelated"}"#)))
        }
        #expect(model.linkedChildren == binding && model.projections == projections)
        try model
            .receive(
                .event(
                    decode(
                        #"{"seq":1001,"type":"delegation","delegation":{"action":"update","child":"\#(child)","#
                            + #""status":"done"}}"#
                    )
                )
            )
        #expect(model.linkedChildren[0].finished && model.projections == projections)
        let epoch = model.linkedEpoch
        model.receive(.reset)
        #expect(model.linkedChildren.isEmpty && model.linkedEpoch > epoch)
    }

    @Test func batchesAreBoundedAndWalkEveryCurrentLocalNonterminalChild() throws {
        var transcript = Transcript()
        for index in 1 ... 45 {
            let child = String(format: "%032x", index)
            let machine = index == 44 ? "remote" : ""
            let status = index == 45 ? "done" : "starting"
            let record = try JSONDecoder().decode(
                Event.self,
                from: Data(
                    #"""
                    {"seq":\#(index),"type":"delegation","delegation":{"action":"start","child":"\#(child)",
                     "machine":"\#(machine)","call":"call","status":"\#(status)"}}
                    """#.utf8
                )
            )
            transcript.apply(record)
        }
        var batches = LinkedBatches()
        let first = batches.take(transcript.linked.rows)
        let second = batches.take(transcript.linked.rows)
        let third = batches.take(transcript.linked.rows)
        #expect(first.count == 20 && second.count == 20 && third.count == 3)
        #expect(Set((first + second + third).map(\.id)).count == 43)
        #expect((first + second + third).allSatisfy { $0.local && !$0.finished })
        #expect(batches.take(transcript.linked.rows) == first)

        let scope = try LinkedScope(
            endpoint: Endpoint(baseURL: #require(URL(string: "http://fixture.test")), token: ""),
            parent: String(repeating: "a", count: 32), incarnation: String(repeating: "b", count: 32),
            lineage: String(repeating: "c", count: 32), epoch: 1
        )
        let children = transcript.linked.rows
        let unresolved = children.filter { !$0.finished }
        let began = ContinuousClock.now
        var observations = LinkedObservations()
        func reply(
            _ batch: [LinkedChild],
            override: Bool = false
        ) throws -> (LinkedStatusRequest, LinkedStatusResponse) {
            let request = try #require(scope.request(batch.map(\.id)))
            let rows = batch.enumerated().map { index, child in
                [
                    "session": child.id,
                    "status": override && index == 0 ? "unknown" : override && index == 1 ? "waiting_approval" :
                        "observed_running",
                ]
            }
            let payload: [String: Any] = [
                "parent": request.parent, "incarnation": request.incarnation, "lineage": request.lineage,
                "children": rows,
            ]
            let data = try JSONSerialization.data(withJSONObject: payload)
            return try (request, JSONDecoder().decode(LinkedStatusResponse.self, from: data))
        }
        func counts(at seconds: Int) -> (running: Int, waiting: Int, unknown: Int) {
            let current = unresolved.map { observations.status(
                $0,
                scope: scope,
                now: began.advanced(by: .seconds(seconds))
            ) }
            return (
                current.filter { $0 == .running }.count,
                current.filter { $0 == .approval || $0 == .question }.count,
                current.filter { $0 == .unknown }.count
            )
        }
        for (batch, elapsed, expected) in [(first, 0, 20), (second, 2, 40), (third, 4, 43)] {
            let (request, response) = try reply(batch)
            let start = began.advanced(by: .seconds(elapsed))
            observations.receive(
                response,
                request: request,
                scope: scope,
                currentScope: scope,
                bindings: batch,
                current: children,
                started: start,
                now: start
            )
            #expect(counts(at: elapsed).running == expected)
            #expect(counts(at: elapsed).unknown == unresolved.count - expected)
        }
        // Before the next page arrives, its expired workers become unknown.
        let expired = counts(at: 5)
        #expect(expired.running == 23 && expired.unknown == 21)
        let (request, response) = try reply(first, override: true)
        let renewed = began.advanced(by: .seconds(6))
        observations.receive(
            response,
            request: request,
            scope: scope,
            currentScope: scope,
            bindings: first,
            current: children,
            started: renewed,
            now: renewed
        )
        let refreshed = counts(at: 6)
        #expect(refreshed.running == 41 && refreshed.waiting == 1 && refreshed.unknown == 2)
        let nextExpired = counts(at: 7)
        #expect(nextExpired.running == 21 && nextExpired.waiting == 1 && nextExpired.unknown == 22)
    }
}
