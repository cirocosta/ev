@testable import ev
import EvKit
import Foundation
import Testing

@Test func planningDraftSeparatesTheDirectiveFromTheFirstMessage() {
    let draft = Draft(text: "/plan\n  Plan a fix for #7.  ", revision: 1)
    #expect(draft.mode == .plan)
    #expect(draft.message == "Plan a fix for #7.")
    #expect(Draft(text: "/plan\n  ", revision: 1).message.isEmpty)
    #expect(Draft(text: "/plan choose a fix", revision: 1).message == "choose a fix")
    let literal = Draft(text: "/plan/notes", revision: 1)
    #expect(literal.mode == nil)
    #expect(literal.message == "/plan/notes")
    let goal = Draft(text: "/goal\nVerify the tests.", revision: 2)
    #expect(goal.mode == .goal)
    #expect(goal.message == "Verify the tests.")
    #expect(Draft(text: "/goal", revision: 1).message.isEmpty)
    #expect(Draft(text: "/goals", revision: 1).mode == nil)
}

@Test func aTypedCommandBecomesModeWithoutBecomingDraftText() {
    var field = DraftField()
    field.edit("/planner")
    #expect(field.mode == nil)
    // the command waits for its separator, which goes with it.
    field.edit("/plan")
    #expect(field.mode == nil)
    #expect(field.text == "/plan")
    field.edit("/plan ")
    #expect(field.mode == .plan)
    #expect(field.text.isEmpty)
    field.edit("Address the issue.")
    #expect(field.draft.message == "Address the issue.")
    let sent = field.draft
    field.select(.goal)
    let consumed = field.consume(sent)
    #expect(!consumed)
    #expect(field.mode == .goal)
    #expect(field.text == "Address the issue.")
    let prefilling = DraftField(text: "/goal\nVerify the result.")
    #expect(prefilling.mode == .goal)
    #expect(prefilling.text == "Verify the result.")
}

/// Typed one key at a time, `/plan Implement` keeps every letter in
/// order: the command's rewrite leaves the caret after the text, and the
/// space after a bare command is swallowed (#1914).
@Test func aTypedCommandKeepsTheCaretAfterTheText() {
    var field = DraftField()
    var shown = ""
    var caret = 0
    for key in "/plan Implement" {
        let raw = shown + String(key)
        if let (text, at) = field.rewrite(raw, caret: raw.utf16.count) {
            shown = text
            caret = at
        } else {
            shown = raw
            caret = raw.utf16.count
            field.take(shown)
        }
        #expect(caret == shown.utf16.count)
    }
    #expect(field.mode == .plan)
    #expect(field.text == "Implement")
    // a pasted command with words keeps the caret after the words.
    var pasted = DraftField()
    let raw = "/goal Verify it."
    let rewritten = pasted.rewrite(raw, caret: raw.utf16.count)
    #expect(rewritten?.0 == "Verify it." && rewritten?.1 == 10)
    #expect(pasted.mode == .goal)
    #expect(pasted.rewrite("plain", caret: 5) == nil)
}

/// A word that starts like a command stays text, typed a key at a time
/// or pasted whole: `/planner notes` is not Plan mode and `ner notes`.
@Test func aWordThatStartsLikeACommandStaysText() {
    for literal in ["/planner notes", "/goalkeeper notes", "/plan/notes"] {
        var typed = DraftField()
        var shown = ""
        for key in literal {
            let raw = shown + String(key)
            if let (text, _) = typed.rewrite(raw, caret: raw.utf16.count) {
                shown = text
            } else {
                shown = raw
                typed.take(shown)
            }
        }
        #expect(typed.mode == nil, "\(literal) typed")
        #expect(typed.draft.message == literal)
        var pasted = DraftField()
        #expect(pasted.rewrite(literal, caret: literal.utf16.count) == nil)
        pasted.edit(literal)
        #expect(pasted.mode == nil, "\(literal) pasted")
        #expect(pasted.draft.message == literal)
    }
    // what the field reports after a keystroke, composing text included,
    // is taken as it is: only the rewrite before a keystroke sets a mode.
    var composing = DraftField()
    composing.take("/plan\u{3000}にほ")
    #expect(composing.mode == nil && composing.text == "/plan\u{3000}にほ")
    composing.select(.goal)
    composing.take("/plan 日本")
    #expect(composing.mode == .goal && composing.text == "/plan 日本")
    #expect(Draft.Mode.typed("/plan") == nil)
    #expect(Draft.Mode.typed("/plan Fix issue")?.text == "Fix issue")
    #expect(Draft.Mode.typed("/goal\nVerify")?.mode == .goal)
}

private let ev = EvClient.Repository(url: "https://github.com/cirocosta/ev", branch: "main")
private let a = URL(string: "http://a:7448")!
private let b = URL(string: "http://b:7448")!

private let router = StartSettings(provider: "", model: "shared", effort: "medium")
private let claude = StartSettings(provider: "claude", model: "shared", effort: "high")

private func next(
    after last: Attempt?, _ repositories: [EvClient.Repository], project: String? = nil, chosen: URL? = nil,
    target: URL
) -> Attempt {
    Attempt.next(after: last, repositories: repositories, project: project, chosen: chosen, target: target)
}

@Test
func aRetryOfTheSameStartResumesIt() {
    // the stream dropped before its last frame: the server may hold the session.
    let first = next(after: nil, [ev], target: a)
    #expect(first.machine == a)
    // "any machine" now ranks another machine first; the retry still goes
    // where the first try went, under the same id, which the server resumes.
    let retry = next(after: first, [ev], target: b)
    #expect(retry == first)
}

/// The retry goes with the model it first went with: machine b ranks
/// first now and offers the same model name on another provider, at
/// another effort, but the server resumes the session a made (#1387).
@Test
func aResumedStartKeepsTheModelItWasSentWith() {
    var first = next(after: nil, [ev], target: a)
    // a new attempt goes with what the menu says, and keeps it.
    let sent = first.confirms(router)
    #expect(sent && first.settings == router)
    var retry = next(after: first, [ev], target: b)
    #expect(retry.machine == a && retry.id == first.id && retry.settings == router)
    // the menu changed meanwhile: said once, then it resumes as it was.
    let told = retry.confirms(claude)
    let resumed = retry.confirms(claude)
    #expect(!told && resumed)
    #expect(retry.settings == router)
    // with the menu as it was, there is nothing to say.
    var same = next(after: first, [ev], target: b)
    let quiet = same.confirms(router)
    #expect(quiet && same.settings == router)
}

@Test func aRetryKeepsPlanningWithTheOriginalDraft() {
    var attempt = next(after: nil, [ev], target: a)
    let plan = Draft(text: "/plan\nPlan a fix.", revision: 0)
    let edit = Draft(text: "Fix it now.", revision: 1)
    let sent = attempt.confirms(router, projectID: nil, permissions: nil, prompt: plan)
    let warned = !attempt.confirms(router, projectID: nil, permissions: nil, prompt: edit)
    #expect(attempt.sentAs.contains("Plan mode"))
    let resumed = attempt.confirms(router, projectID: nil, permissions: nil, prompt: edit)
    #expect(sent && warned && resumed)
    #expect(attempt.prompt == plan)
}

@Test(arguments: [true, false]) func aRetryWarnsWhenTheGoalModeChanges(sentGoal: Bool) {
    var attempt = next(after: nil, [ev], target: a)
    let goal = Draft(text: "/goal Verify the entire workflow.", revision: 0)
    let ordinary = Draft(text: "Check the first step.", revision: 1)
    let sent = sentGoal ? goal : ordinary
    let edited = sentGoal ? ordinary : goal
    let first = attempt.confirms(router, projectID: nil, permissions: nil, prompt: sent)
    let warned = !attempt.confirms(router, projectID: nil, permissions: nil, prompt: edited)
    let resumed = attempt.confirms(router, projectID: nil, permissions: nil, prompt: edited)
    #expect(first && warned && resumed)
    #expect(attempt.sentAs.contains("Goal mode") == sentGoal)
    #expect(attempt.prompt == sent)
}

@Test func recentCheckoutsKeepBranchChoicesAndSkipPullRequests() {
    let main = EvClient.Repository(url: "https://github.com/o/r", branch: "main")
    let next = EvClient.Repository(url: main.url, branch: "next")
    let original = RecentRepositories("https://github.com/o/r#next\nhttps://github.com/o/r#main")
    let recent = RecentRepositories(original.recording(main))
    #expect(recent.entries == [main, next])
    let pull = EvClient.Repository(pullRequest: "https://github.com/o/r/pull/7")
    #expect(RecentRepositories(recent.recording(pull)).entries == [main, next])
}

@Test func recentCheckoutsCoalesceTrailingSlashAliases() {
    let original = RecentRepositories("""
        https://github.com/o/r/#main
        https://github.com/o/r#main
        https://github.com/o/r/#next
        https://git.example/o/r/#main
        """)
    let remembered = EvClient.Repository(url: "https://github.com/o/r/", branch: "main")
    let next = EvClient.Repository(url: remembered.url, branch: "next")
    let other = EvClient.Repository(url: "https://git.example/o/r/", branch: "main")
    let typed = EvClient.Repository(url: "https://github.com/o/r", branch: "main")
    #expect(original.entries == [remembered, next, other])
    #expect(RecentRepositories.distinct(original.entries + [typed]) == [remembered, next, other])
    #expect(RecentRepositories(original.recording(typed)).entries == [typed, next, other])
    #expect(RecentRepositories.selecting(typed, in: [other, remembered, next]) == [other, typed, next])
    #expect(RecentRepositories.selecting(typed, in: [other, next]) == [other, next, typed])
}

/// What goes on the wire names the provider, except the server's usual.
@Test
func aStartNamesTheProviderOfItsModel() {
    let pick = ModelSelection(choice: ModelChoice(provider: "claude", model: "shared"), effort: "high")
    #expect(StartSettings(pick, usual: "router") == claude)
    let usual = ModelSelection(choice: ModelChoice(provider: "router", model: "shared"), effort: "medium")
    #expect(StartSettings(usual, usual: "router") == router)
}

@Test
func aDifferentStartIsANewSession() {
    let first = next(after: nil, [ev], target: a)
    let branch = EvClient.Repository(url: ev.url, branch: "next")
    #expect(next(after: first, [branch], target: a).id != first.id)
    #expect(next(after: first, [ev], project: "p", target: a).id != first.id)
    // one more repository is another session.
    #expect(next(after: first, [ev, branch], target: a).id != first.id)
    // the person picked another machine: that is where they want it.
    let moved = next(after: first, [ev], chosen: b, target: b)
    #expect(moved.id != first.id)
    #expect(moved.machine == b)
    // picking the machine it already went to keeps it.
    #expect(next(after: first, [ev], chosen: a, target: a) == first)
}

@Test
func dictationAddsToWhatWasTyped() {
    #expect(Dictation.merge(before: "", heard: "Fix the test") == "Fix the test")
    #expect(Dictation.merge(before: "Also", heard: "run it") == "Also run it")
    // a line the person ended keeps its break.
    #expect(Dictation.merge(before: "First.\n", heard: "Second") == "First.\nSecond")
    #expect(Dictation.merge(before: "Typed ", heard: "") == "Typed")
}

/// A start into its own folder keeps one identity
/// across a lost reply, as a repository start does: the retry goes to the
/// same machine under the same id, though another machine now ranks
/// first. Another place or project is another start (#1499).
@Test
func aPlainStartKeepsOneIdentityAcrossALostReply() {
    var first = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: a)
    #expect(first.confirms(router) && first.settings == router)
    let retry = Attempt.next(after: first, place: .ownFolder, project: nil, chosen: nil, target: b)
    #expect(retry == first && retry.machine == a)
    #expect(Attempt.next(after: first, place: .ownFolder, project: "p", chosen: nil, target: a).id != first.id)
    // picking another machine by hand is a new start, not a failover.
    #expect(Attempt.next(after: first, place: .ownFolder, project: nil, chosen: b, target: b).id != first.id)
    #expect(Attempt.next(after: first, place: .repositories([ev]), project: nil, chosen: nil, target: a).id != first.id)
}

/// A started session takes only the revision of the draft it sent,
/// recorded at the edit: typing since, even back to the same words, keeps
/// the field, and a voice start takes nothing (#1499).
@Test
func aStartTakesOnlyTheDraftItSent() {
    var field = DraftField()
    field.edit("A")
    let sent = field.draft
    let taken = field.consume(sent)
    #expect(taken && field.text.isEmpty, "unedited: taken")

    field.edit("A")
    let held = field.draft
    field.edit("A and B")
    let edited = field.consume(held)
    #expect(!edited && field.text == "A and B", "edited since: kept")
    // A, then B, then A again while the start was held: newer typing.
    field.edit("A")
    let again = field.draft
    field.edit("B")
    field.edit("A")
    let aba = field.consume(again)
    #expect(!aba && field.text == "A", "A to B to A: kept")
    let voice = field.consume(nil)
    #expect(!voice && field.text == "A", "a voice start takes none")
}

/// The project is the person's intent, by name; the request pins the id
/// the first machine gave it. A retry while another machine ranks first,
/// whose project of that name has another id, resumes the same attempt
/// with the first request, permissions and words included (#1499).
@Test
func aRetryResumesTheRequestItFirstSent() {
    var first = Attempt.next(after: nil, place: .ownFolder, project: "App", chosen: nil, target: a)
    let words = Draft(text: "A", revision: 1)
    let sentFirst = first.confirms(router, projectID: "pA", permissions: "ask", prompt: words)
    #expect(sentFirst)
    var retry = Attempt.next(after: first, place: .ownFolder, project: "App", chosen: nil, target: b)
    // the page now shows other words and project id: the retry sends its own.
    let sentRetry = retry.confirms(
        router,
        projectID: "pB",
        permissions: "ask",
        prompt: Draft(text: "B", revision: 2)
    )
    #expect(sentRetry)
    #expect(retry.id == first.id && retry.machine == a)
    #expect(retry.projectID == "pA" && retry.permissions == "ask" && retry.prompt == words)
    // a voice start is another intent, not this one again.
    #expect(Attempt.next(after: first, place: .ownFolder, project: "App", live: true, chosen: nil, target: a)
        .id != first.id)
}

/// A retry keeps the labels it first sent, even when resolving the
/// original selection on the machine changed their IDs (#2112).
@Test func aRetryKeepsItsLabels() {
    let chosen = [SessionLabel(named: "release")]
    var first = Attempt.next(after: nil, place: .ownFolder, project: nil, labels: chosen, chosen: nil, target: a)
    #expect(first.labels == chosen)
    first.labels = [SessionLabel(id: "project:" + String(repeating: "a", count: 32), name: "release")]
    let retry = Attempt.next(after: first, place: .ownFolder, project: nil, labels: chosen, chosen: nil, target: b)
    #expect(retry == first)
    let bare = Attempt.next(after: first, place: .ownFolder, project: nil, chosen: nil, target: a)
    #expect(bare.id != first.id && bare.labels == nil, "none is no field, not an empty list")
}

/// A refreshed Any Machine picker can replace its representative without
/// changing the labels resolved on the owner of the uncertain start.
@Test func aReplacementFleetRepresentativeResumesOnTheOriginalOwner() {
    let chosen = SessionLabel(id: "project:" + String(repeating: "a", count: 32), name: "release")
    let sent = SessionLabel(id: "project:" + String(repeating: "b", count: 32), name: "release")
    let replacement = SessionLabel(id: "project:" + String(repeating: "c", count: 32), name: "release")
    var first = Attempt.next(after: nil, place: .ownFolder, project: nil, labels: [chosen], chosen: nil, target: b)
    first.labels = [sent]
    first.uncertain = true
    let exact = Attempt.next(after: first, place: .ownFolder, project: nil, labels: [sent], chosen: nil, target: a)
    #expect(exact == first)
    let mapped = Attempt.next(
        after: first, place: .ownFolder, project: nil, labels: [replacement], chosen: nil, target: a
    ) { owner in
        #expect(owner.machine == b)
        return [sent]
    }
    #expect(mapped == first)
    let another = Attempt.next(
        after: first, place: .ownFolder, project: nil, labels: [replacement], chosen: nil, target: a
    ) { owner in
        #expect(owner.machine == b)
        return [replacement]
    }
    #expect(another.id != first.id)
    #expect(first.match(
        place: .ownFolder, project: nil, labels: [replacement], live: false, chosen: nil, resolveLabels: { _ in nil }
    ) == .unresolved)
    let unavailable = Attempt.next(
        after: first, place: .ownFolder, project: nil, labels: [replacement], chosen: nil, target: a
    ) { _ in nil }
    #expect(unavailable == first, "owner loss must not allocate a fresh create ID")
}

/// Two labels can have the same display name while identifying distinct
/// migrated projects. The picker toggles them by ID, not by name.
@Test func changingToAnotherLabelWithTheSameNameIsAnotherStart() {
    let left = SessionLabel(id: "project:" + String(repeating: "a", count: 32), name: "release")
    let right = SessionLabel(id: "project:" + String(repeating: "b", count: 32), name: "release")
    let first = Attempt.next(after: nil, place: .ownFolder, project: nil, labels: [left], chosen: a, target: a)
    let changed = Attempt.next(after: first, place: .ownFolder, project: nil, labels: [right], chosen: a, target: a)
    #expect(changed.id != first.id)
    #expect(changed.labels == [right])
    let added = Attempt.next(after: first, place: .ownFolder, project: nil, labels: [left, right], chosen: a, target: a)
    #expect(added.id != first.id)
    #expect(added.labels == [left, right])
    #expect(added.matches(place: .ownFolder, project: nil, labels: [right, left], live: false, chosen: a))
}

/// A refusal ends an attempt only when no try of it had an unknown
/// outcome: once a reply was lost, the server may hold the session, and a
/// later refusal does not prove otherwise, so the same id is kept (#1499).
@MainActor @Test
func aRefusalAfterALostReplyKeepsTheAttempt() async {
    let unused: @MainActor (String) async throws -> Void = { _ in
        Issue.record("a plain create should not require a lookup")
    }
    let refused = EvError(status: 403, code: "forbidden", message: "no")
    var fresh = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: a)
    let freshOver = await fresh.settle(after: refused, lookup: unused)
    #expect(freshOver, "refused at once: nothing was made")

    var lost = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: a)
    let lostOver = await lost.settle(after: URLError(.networkConnectionLost), lookup: unused)
    #expect(!lostOver && lost.uncertain)
    let refusedOver = await lost.settle(after: refused, lookup: unused)
    #expect(!refusedOver, "refused after a lost reply: kept")
    let unavailableOver = await lost.settle(
        after: EvError(status: 502, code: "unavailable", message: ""),
        lookup: unused
    )
    #expect(!unavailableOver)
}

/// Resume is offered only while the page asks for the kept attempt: the
/// same place, project and kind. With another place or project picked,
/// the field's own words start a new attempt, and an empty field starts
/// nothing (#1499).
@Test
func resumeIsOnlyForTheIntentKept() {
    var kept = Attempt.next(after: nil, place: .ownFolder, project: "App", chosen: nil, target: a)
    _ = kept.confirms(router, projectID: "pA", permissions: "ask", prompt: Draft(text: "A", revision: 1))
    #expect(kept.matches(place: .ownFolder, project: "App", live: false, chosen: nil), "same intent: Resume")
    #expect(!kept.matches(place: .ownFolder, project: "Other", live: false, chosen: nil), "another project")
    #expect(!kept.matches(place: .repositories([ev]), project: "App", live: false, chosen: nil), "another place")
    #expect(!kept.matches(place: .ownFolder, project: "App", live: true, chosen: nil), "a voice start")
    // changed intent with new words: a new attempt, which sends those words.
    var fresh = Attempt.next(after: kept, place: .repositories([ev]), project: "App", chosen: nil, target: a)
    _ = fresh.confirms(router, projectID: "pA", permissions: "ask", prompt: Draft(text: "B", revision: 4))
    #expect(fresh.id != kept.id && fresh.prompt?.text == "B")
}

/// A full-access start loses its reply, then the person lowers the
/// permissions and leaves model and effort as they were: the resume is not
/// sent at once with the broader access. It is said once, naming what it
/// was sent with, and only a second Start resumes it as it was (#1499).
@Test
func lowerPermissionsAreConfirmedBeforeAResume() {
    var first = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: a)
    _ = first.confirms(router, projectID: nil, permissions: "full-access", prompt: Draft(text: "A", revision: 1))
    var retry = Attempt.next(after: first, place: .ownFolder, project: nil, chosen: nil, target: a)
    let atOnce = retry.confirms(router, projectID: nil, permissions: "read-only", prompt: nil)
    #expect(!atOnce, "sent with broader permissions than the page asks, unsaid")
    #expect(retry.sentAs.contains("full-access"))
    let again = retry.confirms(router, projectID: nil, permissions: "read-only", prompt: nil)
    #expect(again && retry.permissions == "full-access", "the second Start resumes it as it was")
}

/// A warning answers only for what the page showed when it appeared: a
/// permission change after it is warned of again, and once a warned
/// resume was sent, a later change after another lost reply is too (#1499).
@Test
func aWarningCoversOnlyWhatItWasShownOver() {
    var attempt = Attempt.next(after: nil, place: .ownFolder, project: nil, chosen: nil, target: a)
    _ = attempt.confirms(router, projectID: nil, permissions: "full-access", prompt: Draft(text: "A", revision: 1))
    // the model changed: warned.
    let first = attempt.confirms(claude, projectID: nil, permissions: "full-access", prompt: nil)
    #expect(!first)
    // permissions lowered after the warning: warned again, not sent.
    let afterEdit = attempt.confirms(claude, projectID: nil, permissions: "read-only", prompt: nil)
    #expect(!afterEdit, "a change after the warning")
    // the same page again: sent, as first sent.
    let sent = attempt.confirms(claude, projectID: nil, permissions: "read-only", prompt: nil)
    #expect(sent && attempt.permissions == "full-access" && attempt.settings == router)
    // that try's reply is lost too; a later edit is warned of afresh.
    let later = attempt.confirms(claude, projectID: nil, permissions: "ask", prompt: nil)
    #expect(!later, "a warning is spent once its resume was sent")
}
