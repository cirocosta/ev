@testable import ev
import EvKit
import Foundation
import Testing

private let ev = EvClient.Repository(url: "https://github.com/cirocosta/ev", branch: "main")
private let a = URL(string: "http://a:7448")!
private let b = URL(string: "http://b:7448")!

@Test
func aRetryOfTheSameStartResumesIt() {
    // the stream dropped before its last frame: the server may hold the session.
    let first = Attempt.next(after: nil, repositories: [ev], project: nil, chosen: nil, target: a)
    #expect(first.machine == a)
    // "any machine" now ranks another machine first; the retry still goes
    // where the first try went, under the same id, which the server resumes.
    let retry = Attempt.next(after: first, repositories: [ev], project: nil, chosen: nil, target: b)
    #expect(retry == first)
}

@Test
func aDifferentStartIsANewSession() {
    let first = Attempt.next(after: nil, repositories: [ev], project: nil, chosen: nil, target: a)
    let branch = EvClient.Repository(url: ev.url, branch: "next")
    #expect(Attempt.next(after: first, repositories: [branch], project: nil, chosen: nil, target: a).id != first.id)
    #expect(Attempt.next(after: first, repositories: [ev], project: "p", chosen: nil, target: a).id != first.id)
    // one more repository is another session.
    #expect(Attempt.next(after: first, repositories: [ev, branch], project: nil, chosen: nil, target: a).id != first.id)
    // the person picked another machine: that is where they want it.
    let moved = Attempt.next(after: first, repositories: [ev], project: nil, chosen: b, target: b)
    #expect(moved.id != first.id)
    #expect(moved.machine == b)
    // picking the machine it already went to keeps it.
    #expect(Attempt.next(after: first, repositories: [ev], project: nil, chosen: a, target: a) == first)
}

@Test
func dictationAddsToWhatWasTyped() {
    #expect(Dictation.merge(before: "", heard: "Fix the test") == "Fix the test")
    #expect(Dictation.merge(before: "Also", heard: "run it") == "Also run it")
    // a line the person ended keeps its break.
    #expect(Dictation.merge(before: "First.\n", heard: "Second") == "First.\nSecond")
    #expect(Dictation.merge(before: "Typed ", heard: "") == "Typed")
}

@Test
func anAnswerIsSpokenAsProse() {
    let fence = String(repeating: "`", count: 3)
    let answer = "## Done\n\nI fixed **two** tests in `store`.\n\n- one\n- two\n\n\(fence)sh\ncargo test\n\(fence)\n"
    #expect(LiveVoice.spoken(answer) == "Done\nI fixed two tests in store.\none\ntwo\nThere is code on screen.")
}
