import EvKit
import SwiftUI

/// Builds one of each thing a session shows, once, as the app starts and
/// where no one can see it: an answer's Markdown, streamed text, the
/// shimmer, and every kind of feed row. The first time SwiftUI builds a
/// kind of view it sets that kind up, which takes a few frames. Paid here,
/// at launch, those frames are not dropped when the first answer begins to
/// stream or when older rows first scroll into view.
struct FirstUse: View {
    @State private var done = false
    @State private var model = SessionModel(
        client: EvClient(endpoint: Endpoint(baseURL: URL(fileURLWithPath: "/"), token: "")),
        id: "first-use", info: nil
    )

    private static let markdown =
        "# Title\n\nSome **bold** and `code` text.\n\n- one\n- two\n\n> quote\n\n```sh\necho\n```"

    var body: some View {
        if !done {
            VStack {
                MarkdownText(source: Self.markdown, streaming: true)
                MarkdownText(source: Self.markdown)
                Text("Working").shimmering()
                // by place: the logs are several sessions' and repeat ids.
                ForEach(Array(FeedLine.lines(of: Self.blocks).enumerated()), id: \.offset) { _, line in
                    FeedLineRow(line: line, model: model)
                }
            }
            .frame(width: 320)
            // drawn, so the setup happens, but too faint to see, and
            // clipped to a point.
            .opacity(0.02)
            .frame(width: 1, height: 1)
            .clipped()
            .allowsHitTesting(false)
            .accessibilityHidden(true)
            .task {
                // the phrases kept on disk and the first word with the
                // device's model: here, not under the first row that asks.
                _ = ToolSummaries.shared
                try? await Task.sleep(for: .seconds(1.5))
                done = true
            }
        }
    }

    /// The rows of two short recorded sessions: a message, a tool call with
    /// its approval and result, an answer, a question and its reply, and
    /// the lines that end a turn.
    private static let blocks: [FeedBlock] = [approval, question].flatMap { log in
        var transcript = Transcript()
        for line in log.split(separator: "\n") {
            if let event = try? JSONDecoder().decode(Event.self, from: Data(line.utf8)) {
                transcript.apply(event)
            }
        }
        return transcript.blocks
    }

    // the same logs the protocol's tests fold (crates/ev-protocol/tests/fixtures),
    // as recorded: lines as long as they are on the wire.
    // swiftlint:disable line_length
    private static let approval = #"""
    {"seq":1,"time":"2026-10-18T17:54:42.832414+02:00","type":"session","session":{"id":"21df190f70c233c7560ce9e5e2c9aa22","cwd":"/private/tmp/ev-live","created":"2026-10-18T17:54:42.832385+02:00","settings":{"model":"gpt-6.1-sol","effort":"low","permissions":"ask"}}}
    {"seq":2,"time":"2026-10-18T17:54:42.845917+02:00","type":"input","input":{"id":"4607bf92c53822d7c0459dc5d76740ca","text":"Use the subagent tool on machine xps with the task: write the file /tmp/ev-relay-ok.txt containing the word relayed using write_file, then reply DONE.","mode":"queue"}}
    {"seq":3,"time":"2026-10-18T17:54:42.848747+02:00","type":"turn.start","turn_start":{"id":"4a0b953e352a640d494dd9fca58a620a"}}
    {"seq":4,"time":"2026-10-18T17:54:42.848773+02:00","type":"message","message":{"role":"user","text":"Use the subagent tool on machine xps with the task: write the file /tmp/ev-relay-ok.txt containing the word relayed using write_file, then reply DONE.","input":"4607bf92c53822d7c0459dc5d76740ca"}}
    {"seq":5,"time":"2026-10-18T17:54:45.17252+02:00","type":"message","message":{"role":"assistant","tool_calls":[{"id":"call_c49a4cf2b6254af385dc90c205db296e","name":"subagent","arguments":{"machine":"xps","task":"Write the file /tmp/ev-relay-ok.txt containing the word relayed using write_file, then reply DONE."}}]}}
    {"seq":6,"time":"2026-10-18T17:54:48.116031+02:00","type":"approval","approval":{"id":"0d752670d4fbf76a0d2eb0b41ba4e394","call_id":"call_c49a4cf2b6254af385dc90c205db296e","tool":"subagent","effect":"subagent on xps c3a1ab72: write /tmp/ev-relay-ok.txt"}}
    {"seq":7,"time":"2026-10-18T17:54:48.131098+02:00","type":"decision","decision":{"approval":"0d752670d4fbf76a0d2eb0b41ba4e394","approved":true}}
    {"seq":8,"time":"2026-10-18T17:54:50.871903+02:00","type":"message","message":{"role":"tool","text":"subagent c3a1ab727d78 on xps: done in 5s (ev resume c3a1ab727d78)\n\nDONE","tool_call_id":"call_c49a4cf2b6254af385dc90c205db296e"}}
    {"seq":9,"time":"2026-10-18T17:54:52.711825+02:00","type":"message","message":{"role":"assistant","text":"DONE"}}
    {"seq":10,"time":"2026-10-18T17:54:52.711866+02:00","type":"turn.end","turn_end":{"id":"4a0b953e352a640d494dd9fca58a620a","status":"done","usage":{"input_tokens":2093,"output_tokens":51}}}
    """#

    private static let question = #"""
    {"seq":1,"time":"2026-10-18T18:00:00.000000+02:00","type":"session","session":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","cwd":"/w","settings":{"model":"m","permissions":"full-access"}}}
    {"seq":2,"time":"2026-10-18T18:00:01.000000+02:00","type":"input","input":{"id":"i1","text":"add a settings page","mode":"queue"}}
    {"seq":3,"time":"2026-10-18T18:00:02.000000+02:00","type":"turn.start","turn_start":{"id":"t1"}}
    {"seq":4,"time":"2026-10-18T18:00:03.000000+02:00","type":"message","message":{"role":"user","text":"add a settings page","input":"i1"}}
    {"seq":5,"time":"2026-10-18T18:00:04.000000+02:00","type":"message","message":{"role":"assistant","tool_calls":[{"id":"c1","name":"ask","arguments":{"questions":[{"question":"Which framework?","hint":"The app has no front end yet.","options":[{"title":"React","description":"hooks and a router"},{"title":"Vue"}]},{"question":"Which settings?","multiple":true,"options":[{"title":"Theme"},{"title":"Account"},{"title":"Notifications"}]}]}}]}}
    {"seq":6,"time":"2026-10-18T18:00:05.000000+02:00","type":"question","question":{"id":"q1","call_id":"c1","questions":[{"question":"Which framework?","hint":"The app has no front end yet.","options":[{"title":"React","description":"hooks and a router"},{"title":"Vue"}]},{"question":"Which settings?","multiple":true,"options":[{"title":"Theme"},{"title":"Account"},{"title":"Notifications"}]}]}}
    {"seq":7,"time":"2026-10-18T18:00:06.000000+02:00","type":"answer","answer":{"question":"q1","answers":[{"options":[0]},{"options":[0,2],"text":"keep it small"}]}}
    {"seq":8,"time":"2026-10-18T18:00:07.000000+02:00","type":"message","message":{"role":"tool","tool_call_id":"c1","text":"The user answered:\n\n1. Which framework?\n   Chose: React (hooks and a router)\n\n2. Which settings?\n   Chose: Theme\n   Chose: Notifications\n   Wrote: keep it small"}}
    {"seq":9,"time":"2026-10-18T18:00:08.000000+02:00","type":"message","message":{"role":"assistant","text":"Adding a React settings page."}}
    {"seq":10,"time":"2026-10-18T18:00:09.000000+02:00","type":"turn.end","turn_end":{"id":"t1","status":"done","usage":{"input_tokens":10,"output_tokens":5}}}
    {"seq":11,"time":"2026-10-18T18:00:10.000000+02:00","type":"input","input":{"id":"i2","text":"and a profile page","mode":"queue"}}
    {"seq":12,"time":"2026-10-18T18:00:11.000000+02:00","type":"turn.start","turn_start":{"id":"t2"}}
    {"seq":13,"time":"2026-10-18T18:00:12.000000+02:00","type":"message","message":{"role":"user","text":"and a profile page","input":"i2"}}
    {"seq":14,"time":"2026-10-18T18:00:13.000000+02:00","type":"message","message":{"role":"assistant","tool_calls":[{"id":"c2","name":"ask","arguments":{"questions":[{"question":"Which framework?","hint":"The app has no front end yet.","options":[{"title":"React","description":"hooks and a router"},{"title":"Vue"}]}]}}]}}
    {"seq":15,"time":"2026-10-18T18:00:14.000000+02:00","type":"question","question":{"id":"q2","call_id":"c2","questions":[{"question":"Which framework?","hint":"The app has no front end yet.","options":[{"title":"React","description":"hooks and a router"},{"title":"Vue"}]}]}}
    {"seq":16,"time":"2026-10-18T18:00:15.000000+02:00","type":"answer","answer":{"question":"q2","reason":"withdrawn"}}
    {"seq":17,"time":"2026-10-18T18:00:16.000000+02:00","type":"message","message":{"role":"tool","tool_call_id":"c2","text":"the turn ended before the user answered","failed":true}}
    {"seq":18,"time":"2026-10-18T18:00:17.000000+02:00","type":"turn.end","turn_end":{"id":"t2","status":"interrupted","usage":{"input_tokens":0,"output_tokens":0}}}
    """#
    // swiftlint:enable line_length
}
