import EvKit
import Foundation
import Observation
import os

/// The drafts of GitHub writes, kept on disk with the id of the write in
/// flight, so a relaunch observes that write instead of sending another.
/// A save after Send that fails keeps the change in memory and says so;
/// the next save that succeeds writes it, or a relaunch before that finds
/// only what was last saved.
///
/// Typing is written within 400 ms of the first edit not yet written,
/// when the sheet closes, or when the app leaves the screen, and off the
/// main actor: the main actor copies the drafts, and one ordered writer
/// encodes and writes them (`DraftWriter`). Every other save, Send's
/// first of all, writes through the same writer and waits for it, so the
/// write's id is on disk before it leaves.
///
/// The loss window, on purpose: a process killed with no chance to close
/// the sheet or leave the screen, such as a crash, loses the typing of
/// at most the last 400 ms, and of a write still on its way.
@MainActor @Observable
final class Drafts {
    static let shared = Drafts()
    private(set) var all: [GitHub.DraftTarget: GitHub.Draft] = [:]
    @ObservationIgnored private let writer: DraftWriter
    /// Drafts changed in memory since the last save that succeeded; each
    /// save writes them all, so one that succeeds clears every one.
    private(set) var unsaved: Set<GitHub.DraftTarget> = []
    /// Why the last save failed.
    private(set) var saveError: ErrorText?
    /// Drafts removed because GitHub applied their write. Only these can
    /// show as posted while their removal is not on disk; an untouched
    /// draft whose removal failed was never sent.
    private(set) var posted: Set<GitHub.DraftTarget> = []
    /// Drafts whose latest typing is in memory and not yet on disk: neither
    /// saved nor failed. Changed only when a draft joins or leaves, not on
    /// every keystroke.
    private(set) var saving: Set<GitHub.DraftTarget> = []

    /// Edits are counted; each draft keeps the count of its last one, and
    /// a write covers every edit up to the count it was asked at.
    @ObservationIgnored private var edits = 0
    @ObservationIgnored private var editedAt: [GitHub.DraftTarget: Int] = [:]
    /// The count of the newest write asked for, and of the newest one that
    /// answered.
    @ObservationIgnored private var asked = 0
    @ObservationIgnored private var answered = 0
    /// How long an edit waits in memory at most before it is written.
    @ObservationIgnored private let rest: Duration
    @ObservationIgnored private var resting: Task<Void, Never>?

    init(shelf: GitHub.DraftShelf = .standard, rest: Duration = .milliseconds(400)) {
        writer = DraftWriter(shelf: shelf)
        self.rest = rest
        for draft in shelf.load() {
            all[draft.target] = draft
        }
    }

    func draft(_ target: GitHub.DraftTarget, base: GitHub.Expect?) -> GitHub.Draft {
        if let kept = all[target] {
            return kept
        }
        return GitHub.Draft(target: target, title: base?.title ?? "", body: base?.body ?? "", base: base)
    }

    func put(_ draft: GitHub.Draft) {
        all[draft.target] = draft
        // a draft again: whatever was posted for it is no longer shown.
        if posted.contains(draft.target) {
            posted.remove(draft.target)
        }
        keep(draft.target)
    }

    /// What a person types: in memory at once, on disk within `rest` of the
    /// first edit not yet written, or when the sheet closes or the app
    /// leaves the screen. Not a debounce: steady typing is written too.
    func type(_ draft: GitHub.Draft) {
        all[draft.target] = draft
        if posted.contains(draft.target) {
            posted.remove(draft.target)
        }
        edits += 1
        editedAt[draft.target] = edits
        if !saving.contains(draft.target) {
            saving.insert(draft.target)
        }
        guard resting == nil else { return }
        resting = Task { [weak self, rest] in
            guard await (try? Task.sleep(for: rest)) != nil else { return }
            self?.flush()
        }
    }

    /// Whether any typing is not yet on disk.
    var pending: Bool {
        !saving.isEmpty
    }

    /// Writes typing now rather than when it rests, without waiting: the
    /// main actor copies the drafts, and the writer does the rest.
    func flush() {
        resting?.cancel()
        resting = nil
        guard asked < edits else { return }
        asked = edits
        writer.later(upTo: edits, Array(all.values)) { [weak self] upTo, error in
            Task { @MainActor in self?.wrote(upTo, error) }
        }
    }

    /// Writes typing now and waits for it: the app is leaving the screen,
    /// and may not be back to finish a write.
    func flushNow() {
        guard let target = saving.first else { return }
        keep(target)
    }

    /// Writes what is in memory again; true when it is now on disk.
    @discardableResult
    func saveAgain() -> Bool {
        guard let target = unsaved.first ?? saving.first else { return true }
        keep(target)
        return unsaved.isEmpty
    }

    /// Stops the writer until the returned call, for tests.
    func holdWriter() -> @Sendable () -> Void {
        writer.hold()
    }

    /// Waits until every write asked for has answered.
    func settled() async {
        while answered < asked {
            try? await Task.sleep(for: .milliseconds(2))
        }
    }

    /// The answer to a write asked by `flush`. One older than a write that
    /// answered since says nothing: that one wrote all it held.
    private func wrote(_ upTo: Int, _ error: (any Error)?) {
        guard upTo > answered else { return }
        answered = upTo
        let covered = saving.filter { (editedAt[$0] ?? 0) <= upTo }
        if let error {
            unsaved.formUnion(covered)
            saveError = ErrorText(error) ?? "The save was cancelled."
        } else {
            cleared()
        }
        if !covered.isEmpty {
            saving.subtract(covered)
        }
    }

    /// Writes all that is in memory and waits for it, in order after any
    /// write still on its way.
    private func keep(_ target: GitHub.DraftTarget) {
        write(Array(all.values), for: target)
    }

    private func write(_ drafts: [GitHub.Draft], for target: GitHub.DraftTarget) {
        resting?.cancel()
        resting = nil
        asked = edits
        answered = edits
        do {
            try writer.now(drafts)
            cleared()
            if !saving.isEmpty {
                saving = []
            }
        } catch {
            unsaved.insert(target)
            unsaved.formUnion(saving)
            if !saving.isEmpty {
                saving = []
            }
            saveError = ErrorText(error) ?? "The save was cancelled."
        }
    }

    /// What a write that succeeded clears: it held all that was in memory.
    private func cleared() {
        // assigned only on a change: each assignment draws every sheet again.
        if !unsaved.isEmpty {
            unsaved = []
        }
        if saveError != nil {
            saveError = nil
        }
        if !posted.isEmpty {
            posted = []
        }
    }

    /// Sends the draft's write: the one in flight again, under its id, or
    /// a new one for what is typed now. The write leaves only once its id
    /// is on disk: a lost reply and a relaunch would otherwise send what
    /// GitHub may have under a second id. A failed save throws, sends
    /// nothing, and leaves the draft as it was.
    func submit(
        _ target: GitHub.DraftTarget,
        base: GitHub.Expect?,
        make: (String) -> GitHub.Operation,
        deliver: (GitHub.Operation) async -> Void
    ) async throws {
        var current = draft(target, base: base)
        let operation = current.send(make)
        var next = all
        next[target] = current
        // the barrier: through the writer, after any write on its way, and
        // waited for. Nothing leaves until the id is on disk.
        resting?.cancel()
        resting = nil
        // this write stands in for every write asked before it, which the
        // writer drops, and for the rest's: they answer here or never.
        (asked, answered) = (edits, edits)
        do {
            try writer.now(Array(next.values))
        } catch {
            // nothing is sent, and the draft stays as it was; typing not
            // yet on disk reads as not saved, with Save Again, rather than
            // as saving for ever with nothing on its way.
            if !saving.isEmpty {
                unsaved.formUnion(saving)
                saving = []
                saveError = ErrorText(error) ?? "The save was cancelled."
            }
            throw error
        }
        all = next
        cleared()
        if !saving.isEmpty {
            saving = []
        }
        await deliver(operation)
    }

    /// A removal that cannot be saved leaves the draft on disk: a write
    /// it holds is observed again under its id after a relaunch.
    func remove(_ target: GitHub.DraftTarget) {
        all[target] = nil
        keep(target)
    }

    /// The draft is gone from memory but its removal is not on disk: the
    /// write was posted, and only the local cleanup is left to do.
    func cleanupPending(_ target: GitHub.DraftTarget) -> Bool {
        all[target] == nil && unsaved.contains(target) && posted.contains(target)
    }

    /// Applies what the server said of a write to the draft as it is now,
    /// not to a sheet's copy of it: a sheet closed meanwhile cannot put an
    /// old copy back. True when the draft is done and gone.
    func settle(_ target: GitHub.DraftTarget, _ status: GitHub.OperationStatus) -> Bool {
        guard var draft = all[target] else { return false }
        let done = draft.settle(status)
        if done {
            posted.insert(target)
            remove(target)
        } else {
            put(draft)
        }
        return done
    }

    func failed(_ target: GitHub.DraftTarget, operation id: String, _ error: Error) {
        guard var draft = all[target] else { return }
        draft.failed(error, operation: id)
        put(draft)
    }
}

/// Writes the drafts shelf in order, on one background queue, so encoding
/// and writing every draft never runs on the main actor while a person
/// types. A write asked for while another still waits replaces it: only
/// the newest drafts matter. A write that must be on disk before the app
/// goes on, such as Send's, waits behind any write on its way.
final class DraftWriter: Sendable {
    private let shelf: GitHub.DraftShelf
    private let queue = DispatchQueue(label: "dev.cirocosta.ev.drafts", qos: .utility)
    /// The newest drafts asked for and not yet taken, with the count of
    /// edits they hold.
    private let waiting = OSAllocatedUnfairLock<(upTo: Int, drafts: [GitHub.Draft])?>(initialState: nil)

    init(shelf: GitHub.DraftShelf) {
        self.shelf = shelf
    }

    /// Writes `drafts` soon, and says how it went with `done`, on the
    /// writer's queue. A later call before this one is taken writes in its
    /// place, and only it answers.
    func later(upTo: Int, _ drafts: [GitHub.Draft], done: @escaping @Sendable (Int, (any Error)?) -> Void) {
        waiting.withLock { $0 = (upTo, drafts) }
        queue.async { [waiting, shelf] in
            guard let next = waiting.withLock({ taken -> (upTo: Int, drafts: [GitHub.Draft])? in
                defer { taken = nil }
                return taken
            }) else { return }
            do {
                try shelf.save(next.drafts)
                done(next.upTo, nil)
            } catch {
                done(next.upTo, error)
            }
        }
    }

    /// Writes `drafts` and returns once they are on disk, after any write
    /// already on its way. Drafts still waiting are older: they are dropped.
    func now(_ drafts: [GitHub.Draft]) throws {
        waiting.withLock { $0 = nil }
        try queue.sync { try shelf.save(drafts) }
    }

    /// Stops the writer until the returned call: for tests that need a
    /// write to still be waiting when another comes.
    func hold() -> @Sendable () -> Void {
        let gate = DispatchSemaphore(value: 0)
        queue.async { gate.wait() }
        return { gate.signal() }
    }
}
