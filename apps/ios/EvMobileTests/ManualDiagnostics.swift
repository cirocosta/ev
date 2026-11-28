@testable import ev
import EvKit
import Foundation
import Testing

// Measurements a person runs by name and reads; they assert little or
// nothing, and are skipped unless their variable is set:
//
//   TEST_RUNNER_EV_PHRASES_EVAL=1  on a device or a Mac with Apple
//                                  Intelligence: a simulator has no model.
//   TEST_RUNNER_EV_ROWS_COST=1     anywhere.
//   TEST_RUNNER_EV_DRAFT_COST=1    anywhere.
//
// with `make test-app`, or `xcodebuild test ... -only-testing:EvMobileTests`.

/// What the device's own model says of three real runs, printed for a
/// person to judge. Asked for by name: a simulator says its model is
/// available and then has none to run.
@Test(.enabled(if: ProcessInfo.processInfo.environment["EV_PHRASES_EVAL"] != nil))
func theDeviceModelPutsRunsIntoWords() async {
    let runs = [
        [
            "Ran git status --short", "Ran git diff main...HEAD --stat", "Read SessionDetail/FeedRows.swift",
            "Read SessionDetail/FeedLines.swift", "Searched ToolSummary", "Read EvKit/ToolPresentation.swift",
        ],
        [
            "Edited src/pair.rs", "Edited src/main.rs", "Ran cargo fmt", "Ran cargo test -p ev-cli pair (exit 101)",
            "Edited src/pair.rs", "Ran cargo test -p ev-cli pair", "Ran cargo clippy -p ev-cli -- -D warnings",
        ],
        [
            "Ran gh pr view 1267 --json title,body,files", "Ran gh pr diff 1267",
            "Read SessionDetail/SessionView.swift", "Searched anchorAt", "Ran gh pr checks 1267",
        ],
    ]
    let engine = OnDevice()
    for (i, lines) in runs.enumerated() {
        let start = ContinuousClock.now
        let raw = await engine.phrase(for: ToolDigest(key: "run\(i)", lines: lines))
        let took = ContinuousClock.now - start
        print("PHRASE \(i) took \(took) raw=\(raw ?? "nil") kept=\(raw.flatMap(ToolDigest.clean) ?? "nil")")
        #expect(raw != nil)
    }
}

/// What one projection of a long history costs, printed for #1294: the
/// rows of 5,000 and 20,000 records, each made again as a real append
/// would make them. Run by name; it measures, it asserts nothing.
@Test(.enabled(if: ProcessInfo.processInfo.environment["EV_ROWS_COST"] != nil), arguments: [5000, 20000])
func whatProjectingALongHistoryCosts(records: Int) throws {
    var history = try LongHistory(records)
    func apply(_ body: String) throws {
        try history.apply(body)
    }
    var t: Transcript {
        history.transcript
    }
    var seq: Int {
        history.seq
    }
    let clock = ContinuousClock()
    // the first pass parses every answer; the ones after find them kept.
    let cold = clock.measure { _ = FeedLine.lines(of: t.blocks) }
    var lines = 0
    let warm = clock.measure {
        for _ in 0 ..< 10 {
            lines = FeedLine.lines(of: t.blocks).count
        }
    }
    // which half costs what: the blocks of the items, then their lines.
    let blocks = t.blocks
    let folding = clock.measure {
        for _ in 0 ..< 10 {
            _ = t.blocks
        }
    }
    let lining = clock.measure {
        for _ in 0 ..< 10 {
            _ = FeedLine.lines(of: blocks)
        }
    }
    print("ROWS \(seq) records, \(lines) lines: cold \(cold), warm \(warm / 10) per projection")
    print("ROWS \(seq) split: blocks \(folding / 10), lines \(lining / 10)")
    // what a real append costs now: one more answer on a history whose
    // lines are kept.
    var kept = FeedProjection()
    kept.update(t.blocks, touched: nil)
    var appends = Duration.zero
    for n in 0 ..< 10 {
        try apply(#""type":"message","message":{"role":"assistant","text":"One more answer, number \#(n)."}"#)
        let now = t.blocks
        appends += clock.measure { kept.update(now, touched: t.touched) }
    }
    print("ROWS \(seq) kept lines: \(appends / 10) per append")
}

/// A history of `records` records: turns of a message, a few calls with
/// results, and an answer.
private struct LongHistory {
    var transcript = Transcript()
    var seq = 0

    init(_ records: Int) throws {
        while seq < records {
            let n = seq
            try apply(#""type":"input","input":{"id":"i\#(n)","text":"Look at file \#(n)","mode":"queue"}"#)
            try apply(#""type":"turn.start","turn_start":{"id":"t\#(n)"}"#)
            for c in 0 ..< 3 {
                let call = #"{"id":"c\#(n)-\#(c)","name":"read_file","arguments":{"path":"/a/f\#(n)-\#(c).swift"}}"#
                try apply(#""type":"message","message":{"role":"assistant","text":"","tool_calls":[\#(call)]}"#)
                try apply(#""type":"message","message":{"role":"tool","tool_call_id":"c\#(n)-\#(c)","text":"ok"}"#)
            }
            let answer = "File \(n) holds **three** types and a `main`.\\n\\n- one\\n- two\\n\\nThat is all of it."
            try apply(#""type":"message","message":{"role":"assistant","text":"\#(answer)"}"#)
            try apply(#""type":"turn.end","turn_end":{"id":"t\#(n)","status":"done"}"#)
        }
    }

    mutating func apply(_ body: String) throws {
        seq += 1
        let time = String(format: "2026-11-22T%02d:%02d:%02dZ", seq / 3600 % 24, seq / 60 % 60, seq % 60)
        let json = #"{"seq":\#(seq),"time":"\#(time)",\#(body)}"#
        try transcript.apply(JSONDecoder().decode(Event.self, from: Data(json.utf8)))
    }
}

/// What `SessionModel.publish` costs for each streamed record of a turn
/// on a long history, both ways on the same records: the blocks, then the
/// lines made anew or kept. The published lines are held between records
/// as the model holds them, so a kept remake pays for any copy of the
/// shared buffer (#1892). Run by name; it measures, it asserts little.
@Test(.enabled(if: ProcessInfo.processInfo.environment["EV_ROWS_COST"] != nil), arguments: [5000, 20000])
func whatPublishingAStreamedTurnCosts(records: Int) throws {
    var history = try LongHistory(records)
    var kept = FeedProjection()
    kept.update(history.transcript.blocks, touched: nil)
    var published = kept.lines
    var shown = published
    let clock = ContinuousClock()
    var (anew, keeping): ([Duration], [Duration]) = ([], [])
    var stream = [
        #""type":"input","input":{"id":"s","text":"One more look","mode":"queue"}"#,
        #""type":"turn.start","turn_start":{"id":"s"}"#,
    ]
    for c in 0 ..< 20 {
        let call = #"{"id":"s-\#(c)","name":"read_file","arguments":{"path":"/a/s\#(c).swift"}}"#
        stream.append(#""type":"message","message":{"role":"assistant","text":"","tool_calls":[\#(call)]}"#)
        stream.append(#""type":"message","message":{"role":"tool","tool_call_id":"s-\#(c)","text":"ok"}"#)
    }
    stream.append(#""type":"message","message":{"role":"assistant","text":"Read them all."}"#)
    stream.append(#""type":"turn.end","turn_end":{"id":"s","status":"done"}"#)
    for record in stream {
        try history.apply(record)
        let (t, touched) = (history.transcript, history.transcript.touched)
        anew.append(clock.measure { shown = FeedLine.lines(of: t.blocks) })
        keeping.append(clock.measure {
            kept.update(t.blocks, touched: touched)
            published = kept.lines
        })
    }
    func say(_ name: String, _ took: [Duration]) {
        let sorted = took.sorted()
        let p95 = sorted[min(sorted.count - 1, sorted.count * 95 / 100)]
        print("ROWS \(records) publish \(name): p50 \(sorted[sorted.count / 2]) p95 \(p95) max \(sorted.last ?? .zero)")
    }
    say("anew", anew)
    say("kept", keeping)
    #expect(published.map(\.id) == shown.map(\.id))
}

/// What a keystroke in a long GitHub draft costs the main actor, printed
/// for #1680: a save per keystroke (`put`) against typing written once it
/// rests (`type`, then one `flush`). A 20 KB draft beside 20 others of
/// 2 KB, 200 keystrokes each. Run by name; it measures, it asserts nothing.
@MainActor @Test(.enabled(if: ProcessInfo.processInfo.environment["EV_DRAFT_COST"] != nil))
func whatAKeystrokeInALongDraftCosts() {
    func target(_ number: Int) -> GitHub.DraftTarget {
        GitHub.DraftTarget(
            server: URL(string: "http://127.0.0.1:7448")!, repository: GitHub.Repository(owner: "o", name: "r"),
            purpose: "comment", kind: .issue, number: number
        )
    }
    let line = "A review comment that goes on about one line of the diff, and then another. "
    func measure(_ keystroke: (Drafts, GitHub.Draft) -> Void, finish: (Drafts) -> Void) -> [Duration] {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("cost-\(UUID().uuidString).json")
        let drafts = Drafts(shelf: GitHub.DraftShelf(url: url), rest: .seconds(60))
        for n in 1 ... 20 {
            var other = drafts.draft(target(n), base: nil)
            other.edit(body: String(repeating: line, count: 26))
            drafts.put(other)
        }
        var draft = drafts.draft(target(0), base: nil)
        draft.edit(body: String(repeating: line, count: 260))
        drafts.put(draft)
        let clock = ContinuousClock()
        var took: [Duration] = []
        for n in 0 ..< 200 {
            draft.edit(body: draft.body + String(n % 10))
            took.append(clock.measure { keystroke(drafts, draft) })
        }
        took.append(clock.measure { finish(drafts) })
        return took
    }
    func say(_ name: String, _ took: [Duration]) {
        let sorted = took.sorted()
        let total = took.reduce(Duration.zero, +)
        print("DRAFT_COST \(name): total \(total) mean \(total / took.count) median \(sorted[sorted.count / 2]) " +
            "p95 \(sorted[sorted.count * 95 / 100]) max \(sorted.last ?? .zero)")
    }
    let put: (Drafts, GitHub.Draft) -> Void = { drafts, draft in drafts.put(draft) }
    let type: (Drafts, GitHub.Draft) -> Void = { drafts, draft in drafts.type(draft) }
    say("before (put per keystroke)", measure(put, finish: { _ in }))
    say("after (type, one flush)", measure(type, finish: { drafts in drafts.flush() }))
}

/// What typing in a large drafts shelf costs the main actor, for #1680's
/// review: 50 drafts of about 20 KB. Each keystroke (`type`), then each
/// pause (`flush`, which the rest and a dismissal both run), with time to
/// finish a write between pauses. Main-actor time only: it does not see a
/// frame. Run by name; it measures, it asserts nothing.
@MainActor @Test(.enabled(if: ProcessInfo.processInfo.environment["EV_DRAFT_COST"] != nil))
func whatTypingInALargeShelfCostsTheMainActor() async throws {
    func target(_ number: Int) -> GitHub.DraftTarget {
        GitHub.DraftTarget(
            server: URL(string: "http://127.0.0.1:7448")!, repository: GitHub.Repository(owner: "o", name: "r"),
            purpose: "comment", kind: .issue, number: number
        )
    }
    let line = "A review comment that goes on about one line of the diff, and then another. "
    let body = String(repeating: line, count: 260)
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("large-\(UUID().uuidString).json")
    try GitHub.DraftShelf(url: url).save((0 ..< 50).map {
        GitHub.Draft(target: target($0), title: "", body: body, base: nil)
    })
    let drafts = Drafts(shelf: GitHub.DraftShelf(url: url), rest: .seconds(600))
    var draft = drafts.draft(target(0), base: nil)
    let clock = ContinuousClock()
    var keys: [Duration] = []
    for n in 0 ..< 300 {
        draft.edit(body: draft.body + String(n % 10))
        keys.append(clock.measure { drafts.type(draft) })
    }
    var pauses: [Duration] = []
    for _ in 0 ..< 40 {
        draft.edit(body: draft.body + "x")
        drafts.type(draft)
        pauses.append(clock.measure { drafts.flush() })
        try await Task.sleep(for: .milliseconds(150))
    }
    func say(_ name: String, _ took: [Duration]) {
        let sorted = took.sorted()
        print("LARGE_SHELF \(name): n \(took.count) median \(sorted[sorted.count / 2]) " +
            "p95 \(sorted[sorted.count * 95 / 100]) max \(sorted.last ?? .zero)")
    }
    say("keystroke", keys)
    say("pause or dismissal", pauses)
}
