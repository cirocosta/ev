import EvKit
import Foundation
import FoundationModels

/// What turns a run of tool calls into a phrase.
protocol PhraseEngine: Sendable {
    /// Whether asking is worth it at all on this device, now.
    var ready: Bool { get }
    /// The model's words for the run, unchecked; nil when it has none.
    func phrase(for digest: ToolDigest) async -> String?
}

/// The phrases for runs of tool calls: "Fixed the pairing test" where the
/// row would say "Ran 4 commands, edited 2 files". They come from the
/// model on the device, so a session's commands and paths stay on it.
/// One run is put into words at a time, the one asked for last first: it
/// is the one on screen. A phrase is kept, in memory and on disk, so a row
/// that had one shows it at once the next time.
///
/// A kept phrase answers for a run only once it is known to be of the
/// same prompt: one made in this launch is, one read from disk is checked
/// against the run's digest once, off the row's body. A session whose log
/// started over checks its phrases again.
@MainActor
final class ToolSummaries {
    static let shared = ToolSummaries(engine: ToolSummaries.engine(), file: ToolSummaries.file)

    private let engine: any PhraseEngine
    private var known: [String: PhraseFile.Entry] = [:]
    /// The keys whose phrase is known to be of the run's prompt.
    private var checked: Set<String> = []
    /// Runs the model had no phrase for; not asked again while the app runs.
    private var silent: Set<String> = []
    /// Answers in a row that were no phrase. A model that says it is there
    /// and then fails every request, as a simulator's does, is left alone.
    private var misses = 0
    static let patience = 3
    /// One request to the model at a time, the newest row first; a row
    /// that left the screen while it waited leaves the queue at once.
    private let turns = TurnQueue()
    private var saving: Task<Void, Never>?
    private var loading: Task<Void, Never>?
    /// How long after the last phrase they are written.
    private let debounce: Duration
    private let writer: PhraseFile.Writer?

    /// The phrases kept on disk.
    static let kept = 2000

    /// `write` stands in for writing `file`, for tests.
    init(
        engine: any PhraseEngine, file: URL? = nil, debounce: Duration = .seconds(2),
        write: PhraseFile.Writer.Write? = nil
    ) {
        self.engine = engine
        self.debounce = debounce
        writer = file.map { file in write.map(PhraseFile.Writer.init(write:)) ?? PhraseFile.Writer(file: file) }
        guard let file else { return }
        // read off the main actor: the file is not worth a frame of the
        // first feed. a phrase made meanwhile is the newer one and stays.
        // a file of another revision of the prompt holds nothing to keep.
        loading = Task {
            let saved = await Task.detached(priority: .userInitiated) {
                (try? Data(contentsOf: file)).map { PhraseFile.phrases(in: $0) }
            }.value
            known.merge(saved ?? [:]) { made, _ in made }
            loading = nil
        }
    }

    /// Returns once the phrases kept on disk are in. Nothing is asked of
    /// the model before then: a history whose phrases are on disk would
    /// have them all made again.
    func loaded() async {
        await loading?.value
    }

    /// The phrase a run already has, known to be of its prompt: for a
    /// row's body, which reads no results.
    func phrase(of key: String) -> String? {
        checked.contains(key) ? known[key]?.text : nil
    }

    /// Whether a phrase is kept under `key`, of whatever prompt.
    func holds(_ key: String) -> Bool {
        known[key] != nil
    }

    /// The phrase kept for the run `digest` reads, when it was made from
    /// the same prompt. One made from another is let go: the run is
    /// another, under the same key.
    func kept(_ digest: ToolDigest) -> String? {
        guard let entry = known[digest.key] else { return nil }
        guard entry.prompt == digest.fingerprint else {
            known[digest.key] = nil
            checked.remove(digest.key)
            return nil
        }
        checked.insert(digest.key)
        return entry.text
    }

    /// The log of the session `scope` names started over: what its keys
    /// name may be other runs now, and its phrases are checked again.
    func startedOver(_ scope: String) {
        checked = checked.filter { !$0.hasPrefix(scope + " ") }
        silent = silent.filter { !$0.hasPrefix(scope + " ") }
    }

    /// Whether `key` could still get a phrase by asking.
    func mayAsk(_ key: String) -> Bool {
        misses < Self.patience && engine.ready && known[key] == nil && !silent.contains(key)
    }

    /// Puts the run into words. `began` is called when its turn comes,
    /// which may be after other runs. Nil when the model has no phrase, or
    /// the asking task was cancelled while it waited.
    func phrase(for digest: ToolDigest, began: () -> Void = {}) async -> String? {
        await loaded()
        if let hit = kept(digest) {
            return hit
        }
        guard mayAsk(digest.key) else { return nil }
        // a cancelled asker gets no turn, and holds no place in the line.
        guard await turns.turn() else { return nil }
        defer { turns.pass() }
        if let hit = kept(digest) {
            return hit
        }
        // asked again now that its turn came: the model may have been
        // given up on while this run waited.
        guard !Task.isCancelled, mayAsk(digest.key) else { return nil }
        began()
        let raw = await engine.phrase(for: digest)
        // kept only if it is a phrase and says something of this run.
        guard let phrase = raw.flatMap(ToolDigest.clean), digest.names(phrase) else {
            // a cancelled request says nothing about the run.
            if !Task.isCancelled {
                silent.insert(digest.key)
                // only a model that gave no answer at all counts against
                // it: one that answered, with words not worth keeping, is
                // there and working, and the next run may fare better.
                misses = raw == nil ? misses + 1 : 0
            }
            return nil
        }
        misses = 0
        known[digest.key] = PhraseFile.Entry(text: phrase, prompt: digest.fingerprint)
        checked.insert(digest.key)
        save()
        return phrase
    }

    /// Writes the phrases a little after the last one arrived.
    private func save() {
        guard let writer else { return }
        saving?.cancel()
        saving = Task { [debounce] in
            try? await Task.sleep(for: debounce)
            guard !Task.isCancelled else { return }
            if known.count > Self.kept {
                // which half goes does not matter: a phrase can be made again.
                known = Dictionary(uniqueKeysWithValues: known.prefix(Self.kept / 2).map { ($0.key, $0.value) })
            }
            writer.commit(known)
        }
    }

    /// Returns once the phrases made so far are on disk, for tests.
    func saved() async {
        await saving?.value
        await writer?.written()
    }

    private static var file: URL? {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first?
            .appending(path: "tool-phrases.json")
    }

    private static func engine() -> any PhraseEngine {
        // for driving the row where the device has no model: a stand-in
        // phrase after a model's kind of wait. Never set in a release.
        let environment = ProcessInfo.processInfo.environment
        if environment["EV_PHRASES"] == "standin" {
            return StandIn()
        }
        // unit tests host the app; each run on each simulator would load
        // the system's model, which holds gigabytes of the Mac's memory.
        if environment["EV_PHRASES"] == "off" || environment["XCTestConfigurationFilePath"] != nil {
            return Off()
        }
        return OnDevice()
    }
}

/// No model: rows keep their plain lines.
struct Off: PhraseEngine {
    var ready: Bool {
        false
    }

    func phrase(for _: ToolDigest) async -> String? {
        nil
    }
}

/// Apple's model on the device. Each run gets a session of its own, so one
/// run's lines never colour the next one's phrase; the next session is
/// made ready while the phrase is shown.
actor OnDevice: PhraseEngine {
    private var next: LanguageModelSession?

    /// Asked once, when the engine is made: the answer costs a first call
    /// into the system, which is not for a row to pay while it scrolls.
    nonisolated let ready = SystemLanguageModel.default.availability == .available

    func phrase(for digest: ToolDigest) async -> String? {
        let session = next ?? Self.fresh()
        next = nil
        defer {
            // a run given up on leaves nothing to make ready for.
            if !Task.isCancelled {
                let spare = Self.fresh()
                spare.prewarm()
                next = spare
            }
        }
        // a phrase is short and the same run should read the same.
        let options = GenerationOptions(samplingMode: .greedy, maximumResponseTokens: 32)
        return try? await session.respond(to: digest.prompt, options: options).content
    }

    private static func fresh() -> LanguageModelSession {
        LanguageModelSession(instructions: ToolDigest.instructions)
    }
}

/// Stands in for the model where there is none. Its phrase is made from
/// the run's first line, and says so by being plainly mechanical.
struct StandIn: PhraseEngine {
    var ready: Bool {
        true
    }

    func phrase(for digest: ToolDigest) async -> String? {
        try? await Task.sleep(for: .milliseconds(900))
        guard !Task.isCancelled, let first = digest.lines.first else { return nil }
        return "Began with: \(first.prefix(40))"
    }
}
