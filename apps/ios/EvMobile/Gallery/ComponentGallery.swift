#if DEBUG
    import EvKit
    import SwiftUI

    /// Component fixtures in light, dark, and large type.
    /// `EV_GALLERY` opens the gallery and `EV_GALLERY=<section>` opens one section.
    struct ComponentGallery: View {
        /// For the approval card, which holds the session's model.
        private let model = SessionModel(
            client: EvClient(endpoint: Endpoint(baseURL: URL(string: "http://gallery.test:7448")!, token: "")),
            id: "gallery", info: nil, submit: { _ in }
        )

        @State private var inspectedDiff: GitHub.PullFile?
        @State private var diffThreads: PullChangesModel.ThreadIndex = [:]

        static var isOn: Bool {
            ProcessInfo.processInfo.environment["EV_GALLERY"] != nil
        }

        static var captureScheme: ColorScheme? {
            switch ProcessInfo.processInfo.environment["EV_GALLERY_APPEARANCE"] {
            case "light": .light
            case "dark": .dark
            default: nil
            }
        }

        enum Section: String, CaseIterable, Identifiable {
            case tokens, tools, plan, agents, voice, thinking, diff, changes
            case linkedSessions = "linked-sessions"
            case browseRows = "browse-rows"
            case toolDetails = "tool-details"
            case planReview = "plan-review"
            case archiveBlocked = "archive-blocked", archiveMoved = "archive-moved", archiveLegacy = "archive-legacy"
            case jira, jiraTicket = "jira-ticket", jiraRetry = "jira-retry"
            case jiraStale = "jira-stale", jiraDenied = "jira-denied", jiraTree = "jira-tree"
            case githubStaleChecks = "github-stale-checks", githubStaleItem = "github-stale-item"
            case githubGone = "github-gone", githubDraftUnsaved = "github-draft-unsaved"
            case githubDraftCleanup = "github-draft-cleanup", githubDraftSaving = "github-draft-saving"
            case githubDraftTyping = "github-draft-typing", githubDraftPhotos = "github-draft-photos"
            case githubIssueSelection = "github-issue-selection", githubIssueReading = "github-issue-reading"
            case githubPullReading = "github-pull-reading"
            case question, questionShort = "question-short", questionCard = "question-card"
            case recovered, missedSteer = "missed-steer"
            case sessions, sessionsEmpty = "sessions-empty", sessionsUnreachable = "sessions-unreachable"
            case sessionsStale = "sessions-stale"
            case newSession = "new-session", composer, composerArriving = "composer-arriving"
            case githubWarm = "github-warm", githubWarmFailed = "github-warm-failed"
            case githubWarmLoading = "github-warm-loading", githubWarmEmpty = "github-warm-empty"
            case githubWarmSpent = "github-warm-spent", githubWarmScroll = "github-warm-scroll"
            case githubWarmMore = "github-warm-more"
            case githubWarmScrollMetadata = "github-warm-scroll-metadata"
            case errors
            var id: String {
                rawValue
            }

            var title: String {
                switch self {
                case .tokens: "Tokens"
                case .browseRows: "Browse Rows"
                case .tools: "Tool Runs"
                case .toolDetails: "Tool Details"
                case .plan: "Plans"
                case .planReview: "Plan Review"
                case .agents: "Subagents"
                case .linkedSessions: "Linked sessions"
                case .voice: "Voice"
                case .archiveBlocked: "Archive, Subagents Running"
                case .archiveMoved: "Archive, Turn Changed"
                case .archiveLegacy: "Archive, Older Session"
                case .jira: "Jira"
                case .jiraTicket: "Jira Ticket"
                case .jiraRetry: "Jira Paging"
                case .jiraStale: "Jira, Refresh Failed"
                case .jiraDenied: "Jira, Access Denied"
                case .jiraTree: "Jira, Story to Epic to Sibling"
                case .githubStaleChecks: "GitHub Checks, Refresh Failed"
                case .githubStaleItem: "GitHub Pull Request, Refresh Failed"
                case .githubGone: "GitHub Pull Request, Access Lost"
                case .githubDraftUnsaved: "GitHub Draft, Not Saved"
                case .githubDraftCleanup: "GitHub Draft, Posted but Not Cleared"
                case .githubDraftSaving: "GitHub Draft, Saving"
                case .githubDraftTyping: "GitHub Draft, Type and Close"
                case .githubDraftPhotos: "GitHub Draft, Photos"
                case .githubIssueSelection: "GitHub Issue Selection"
                case .githubIssueReading: "GitHub Issue Reading"
                case .githubPullReading: "GitHub Pull Request Reading"
                case .question: "Question, Two Parts"
                case .questionShort: "Question, Short"
                case .questionCard: "Question, Card"
                case .recovered: "Recovered Message"
                case .missedSteer: "Steer, Turn Ended"
                case .githubWarm: "Pull Requests, Warm"
                case .githubWarmFailed: "Pull Requests, Check Failed"
                case .githubWarmLoading: "Pull Requests, Loading"
                case .githubWarmEmpty: "Pull Requests, Empty"
                case .githubWarmSpent: "Pull Requests, Still Loading"
                case .githubWarmScroll: "Pull Requests, Checked While Scrolled"
                case .githubWarmScrollMetadata: "Pull Requests, Updated While Scrolled"
                case .githubWarmMore: "Pull Requests, Load More"
                case .errors: "Errors in Plain Words"
                case .thinking: "Thinking"
                case .diff: "Diff"
                case .sessions: "Sessions"
                case .sessionsEmpty: "Sessions, Machine Empty"
                case .sessionsUnreachable: "Sessions, Machine Unreachable"
                case .sessionsStale: "Sessions, Machine Stopped Answering"
                case .newSession: "New Session, Start Fails"
                case .composer: "Composer, During a Turn"
                case .composerArriving: "Composer, Question Arrives While Typing"
                case .changes: "Changes, Comment on a Line"
                }
            }
        }

        var body: some View {
            let name = ProcessInfo.processInfo.environment["EV_GALLERY"]
            let only = name.flatMap(Section.init(rawValue:))
            // a page of its own, as the app shows it: a list in a scroll
            // view would have no height, and a composer is tried with its
            // keyboard over the page.
            if let name, let page = GitHubGallery.readingPage(name) ?? only.flatMap(page) {
                page
                    .accessibilityElement(children: .contain)
                    .accessibilityIdentifier("gallery-\(name)")
            } else {
                sections(only)
            }
        }

        private func page(_ section: Section) -> AnyView? {
            if section == .linkedSessions {
                return AnyView(LinkedSessionsGallery())
            }
            if section == .changes {
                return AnyView(PullChangesGallery())
            }
            if section == .browseRows {
                return AnyView(NavigationStack { BrowseRowsGallery().navigationTitle(section.title) })
            }
            if let part = SessionsGallery.Part(rawValue: section.rawValue) {
                return AnyView(SessionsGallery(part: part))
            }
            if let part = JiraGallery.Part(rawValue: section.rawValue) {
                return AnyView(JiraGallery(part: part, framed: false))
            }
            return ComposerGallery.Part(rawValue: section.rawValue).map { AnyView(ComposerGallery(part: $0)) }
        }

        private func sections(_ only: Section?) -> some View {
            NavigationStack {
                ScrollView {
                    VStack(alignment: .leading, spacing: Space.block * 2) {
                        ForEach(only.map { [$0] } ?? Section.allCases) { section in
                            VStack(alignment: .leading, spacing: Space.block) {
                                Text(section.title)
                                    .font(.title3.weight(.semibold))
                                    .foregroundStyle(Theme.ink)
                                content(section)
                            }
                            // one element, so a test finds the section shown.
                            .accessibilityElement(children: .contain)
                            .accessibilityIdentifier("gallery-\(section.rawValue)")
                        }
                    }
                    .padding(Space.block + 4)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .background { Theme.background.ignoresSafeArea() }
                .navigationTitle("Components")
                .navigationBarTitleDisplayMode(.inline)
            }
            .sheet(item: $inspectedDiff) { DiffFileDetails(file: $0) }
            .environment(\.sessionServer, URL(string: "http://gallery.test:7448"))
            .environment(\.openSession) { _ in }
        }

        @ViewBuilder private func content(_ section: Section) -> some View {
            switch section {
            case .tokens: Tokens()
            case .browseRows: BrowseRowsGallery().frame(height: 460)
            case .archiveBlocked, .archiveMoved, .archiveLegacy:
                ArchiveGallery.Part(rawValue: section.rawValue).map(ArchiveGallery.init)
            case .tools:
                state("Narrow run with a failure") {
                    ToolGroupRow(tools: [Fixture.shell(done: true), Fixture.failed], scope: "gallery")
                        .frame(width: 205, alignment: .leading)
                }
                state("Collapsed, one call") { ToolGroupRow(tools: [Fixture.shell(done: true)], scope: "gallery") }
                state("Collapsed, a run that peeks") {
                    ToolGroupRow(tools: [Fixture.read, Fixture.grep, Fixture.shell(done: true)], scope: "gallery")
                }
                state("Running") { ToolGroupRow(tools: [Fixture.read, Fixture.shell(done: false)], scope: "gallery") }
                state("With a failure") { ToolGroupRow(tools: [Fixture.read, Fixture.failed], scope: "gallery") }
                // the same run, labelled by the working model's preamble
                // and not: the label is intent, the badge the outcome.
                state("Labelled, with a failure") { ToolGroupRow(tools: Fixture.labelled, scope: "gallery") }
                // a waiting call stands alone, and says what it is for.
                state("Waiting, labelled by the model") { ApprovalCard(tool: Fixture.waiting, model: model) }
                state("Calls, one by one") {
                    VStack(alignment: .leading, spacing: 2) {
                        ToolLine(tool: Fixture.shell(done: true))
                        ToolLine(tool: Fixture.shell(done: false))
                        ToolLine(tool: Fixture.failed)
                    }
                }
            case .plan: planStates
            case .planReview: PlanReviewGallery(client: model.client)
            case .toolDetails: toolDetailStates
            case .agents: agentStates
            case .linkedSessions: LinkedSessionsGallery()
            case .jira, .jiraTicket, .jiraRetry, .jiraStale, .jiraDenied, .jiraTree:
                JiraGallery.Part(rawValue: section.rawValue).map { JiraGallery(part: $0) }
            case .githubStaleChecks, .githubStaleItem, .githubGone, .githubDraftUnsaved, .githubDraftCleanup,
                 .githubDraftSaving, .githubDraftTyping, .githubDraftPhotos, .githubIssueSelection, .githubIssueReading,
                 .githubPullReading:
                GitHubGallery.Part(rawValue: section.rawValue).map { GitHubGallery(part: $0) }
            case .question, .questionShort, .questionCard:
                QuestionGallery.Part(rawValue: section.rawValue).map(QuestionGallery.init)
            case .recovered:
                RecoveredFirst(input: FirstInput(id: "gallery", text: Fixture.recovered)) {} discard: {}
            case .missedSteer: MissedSteerGallery()
            case .sessions, .sessionsEmpty, .sessionsUnreachable, .sessionsStale, .newSession, .composer,
                 .composerArriving:
                page(section).map { $0.frame(height: 480) }
            case .githubWarm, .githubWarmFailed, .githubWarmLoading, .githubWarmEmpty, .githubWarmSpent,
                 .githubWarmScroll, .githubWarmMore,
                 .githubWarmScrollMetadata: WarmPullsGallery(section: section.rawValue)
            case .errors: errorStates
            case .thinking: thinkingStates
            case .diff: diffStates
            case .changes: PullChangesGallery().frame(height: 560)
            case .voice: voiceStates
            }
        }

        private var toolDetailStates: some View {
            ForEach(Fixture.toolDetails, id: \.title) { sample in
                state(sample.title) { ToolLine(tool: sample.tool, expanded: true) }
            }
        }

        /// The voice's line and the person's, as they speak.
        @ViewBuilder private var voiceStates: some View {
            state("The voice") { SpokenRow(line: SpokenItem(
                mine: false,
                text: "Sure, checking with the coding session now."
            )) }
            state("The person, as they speak") {
                SpokenRow(line: SpokenItem(mine: true, text: "Question, if I ask you to delegate"))
            }
        }

        /// A plan started, half way and done.
        @ViewBuilder private var planStates: some View {
            state("Started") { ToolLine(tool: Fixture.plan([.working, .pending, .pending, .pending])) }
            state("Half way") { ToolLine(tool: Fixture.plan([.done, .done, .working, .pending])) }
            state("Done") { ToolLine(tool: Fixture.plan([.done, .done, .done, .done])) }
        }

        /// A subagent call in each state, and runs of them.
        @ViewBuilder private var agentStates: some View {
            state("Scheduled") { ToolLine(tool: Fixture.agent(scheduled: true)) }
            state("Waiting") { ToolLine(tool: Fixture.wait(done: false)) }
            state("Finished") { ToolLine(tool: Fixture.wait(done: true)) }
            state("On another machine") {
                ToolLine(tool: Fixture.agent(scheduled: true, machine: "toronto-ev-6hjf"))
            }
            state("A run of agent calls") {
                ToolGroupRow(tools: [Fixture.agent(scheduled: true), Fixture.wait(done: true)], scope: "gallery")
            }
            state("Launched elsewhere, then waited for: no links") {
                VStack(alignment: .leading, spacing: 2) {
                    ToolLine(tool: Fixture.agent(scheduled: true, machine: "toronto-ev-6hjf"))
                    ToolLine(tool: Fixture.wait(done: true))
                }
                .environment(\.subagentPlaces, [Fixture.child: "toronto-ev-6hjf"])
            }
        }

        /// The reasoning detail inside an opened work group.
        @ViewBuilder private var thinkingStates: some View {
            state("Thought, with a summary") {
                ThinkingRow(item: ThinkingItem(
                    seconds: 5.2,
                    summary: "Image optimization reruns because its cache key includes the commit."
                ))
            }
            state("Thought, without one") { ThinkingRow(item: ThinkingItem(seconds: 74, summary: nil)) }
        }

        /// A file's diff in each state it has.
        @ViewBuilder private var diffStates: some View {
            state("A file with a review thread") {
                VStack(spacing: 0) {
                    DiffFileHeader(
                        file: Fixture.file, folded: false,
                        showDetails: { inspectedDiff = Fixture.file }, toggle: {}
                    )
                    DiffFileBody(
                        file: Fixture.file, rows: Diff.rows(Fixture.patch),
                        threads: diffThreads[Fixture.file.path] ?? [:]
                    )
                }
                .padding(.horizontal, -(Space.block + 4))
                .task {
                    let prepared = await PullChangesModel.index([Fixture.thread])
                    if !Task.isCancelled {
                        diffThreads = prepared
                    }
                }
            }
            state("Folded, renamed") {
                DiffFileHeader(
                    file: Fixture.renamed, folded: true,
                    showDetails: { inspectedDiff = Fixture.renamed }, toggle: {}
                )
                .padding(.horizontal, -(Space.block + 4))
            }
            state("No diff to show") {
                DiffFileBody(file: Fixture.binary, rows: nil, threads: [:])
                    .padding(.horizontal, -(Space.block + 4))
            }
        }

        /// How failures read (#1679): a sentence that says what to do, the
        /// raw code kept for VoiceOver's hint and Copy Details.
        @ViewBuilder private var errorStates: some View {
            let failures: [(String, Error)] = [
                ("Cannot connect", URLError(.cannotConnectToHost)),
                ("Timed out", URLError(.timedOut)),
                ("Offline", URLError(.notConnectedToInternet)),
                ("Certificate", URLError(.serverCertificateUntrusted)),
                ("Server text", EvError(status: 409, code: "conflict", message: "the session is busy")),
            ]
            ForEach(failures, id: \.0) { name, error in
                if let text = ErrorText(error) {
                    state(name) { SessionErrorLine(text: text) {} }
                }
            }
        }

        private func state(_ name: String, @ViewBuilder _ row: () -> some View) -> some View {
            VStack(alignment: .leading, spacing: Space.tight) {
                Text(name.uppercased())
                    .font(.eyebrow)
                    .foregroundStyle(Theme.inkDim)
                row()
            }
        }
    }

    /// The design's tokens: colours, type and spacing.
    private struct Tokens: View {
        @ScaledMetric(relativeTo: .caption2) private var swatchWidth = 72.0

        var body: some View {
            let colors: [(String, Color)] = [
                ("background", Theme.background), ("raised", Theme.raised), ("ink", Theme.ink),
                ("inkDim", Theme.inkDim), ("faint", Theme.faint), ("border", Theme.border), ("fill", Theme.fill),
                ("fillStrong", Theme.fillStrong), ("running", Theme.running), ("waiting", Theme.waiting),
                ("failed", Theme.failed), ("accent", .accentColor),
                ("planMode", Theme.planMode), ("goalMode", Theme.goalMode), ("onAccent", Theme.onAccent),
            ]
            VStack(alignment: .leading, spacing: Space.block) {
                LazyVGrid(
                    columns: [GridItem(.adaptive(minimum: swatchWidth), spacing: Space.close)],
                    spacing: Space.close
                ) {
                    ForEach(colors, id: \.0) { name, color in
                        VStack(spacing: Space.tight) {
                            RoundedRectangle(cornerRadius: Radius.card)
                                .fill(color)
                                .frame(height: 40)
                                .overlay(RoundedRectangle(cornerRadius: Radius.card).stroke(Theme.border))
                            Text(name).font(.caption2).foregroundStyle(Theme.inkDim)
                        }
                    }
                }
                VStack(alignment: .leading, spacing: Space.tight) {
                    Text("Document title").font(.detailTitle)
                    Text("Summary row title").font(.summaryTitle)
                    Text("Body prose and composer").font(.body)
                    Text("Preview and activity summary").font(.subheadline).foregroundStyle(Theme.inkDim)
                    Text("Metadata and timestamps").font(.footnote).foregroundStyle(Theme.inkDim)
                    Text("src/layout.swift").font(.footnote.monospaced())
                    Text("Status label").font(.caption.weight(.semibold)).foregroundStyle(Theme.inkDim)
                }
                .foregroundStyle(Theme.ink)
                HStack(alignment: .bottom, spacing: Space.close) {
                    ForEach([
                        ("hair", Space.hair),
                        ("tight", Space.tight),
                        ("item", Space.item),
                        ("close", Space.close),
                        ("block", Space.block),
                    ], id: \.0) { name, size in
                        VStack(spacing: Space.tight) {
                            Rectangle().fill(.tint).frame(width: size, height: 24)
                            Text(name).font(.caption2).foregroundStyle(Theme.inkDim)
                        }
                    }
                }
            }
        }
    }

    /// Tool calls as a session's events give them.
    private enum Fixture {
        /// A prompt whose last line matters, past what the card shows.
        static let recovered = """
        Fix the flaky archive test in SessionsModel.
        Read the failing run first.
        Keep the change small.
        Do not touch the server: only the iOS client.
        """

        static func call(_ name: String, _ args: [String: Any], id: String = UUID().uuidString) -> ToolCall {
            guard let json = try? JSONSerialization.data(withJSONObject: ["id": id, "name": name, "arguments": args]),
                  let call = try? JSONDecoder().decode(ToolCall.self, from: json)
            else { fatalError("a gallery fixture that does not decode: \(name)") }
            return call
        }

        /// `tools`, labelled as a `commentary` preamble labels its run.
        static var labelled: [ToolItem] {
            label([read, failed])
        }

        static func label(_ tools: [ToolItem]) -> [ToolItem] {
            tools.enumerated().map { n, tool in
                var tool = tool
                tool.preamble = "Run the session tests after the archive change."
                tool.leads = n == 0
                return tool
            }
        }

        /// The labelled shell call, waiting for a person's decision.
        static var waiting: ToolItem {
            var tool = label([shell(done: false)])[0]
            let json = #"{"id":"ap1","call_id":"\#(tool.call.id)","tool":"shell","effect":"Runs git status"}"#
            tool.approval = try? JSONDecoder().decode(Approval.self, from: Data(json.utf8))
            return tool
        }

        static func item(_ call: ToolCall, result: String?, failed: Bool = false) -> ToolItem {
            var item = ToolItem(call: call)
            item.result = result
            item.failed = failed
            return item
        }

        static let read = item(
            call("read_file", ["path": "apps/ios/EvMobile/SessionDetail/ToolRows.swift"]),
            result: "..."
        )
        static let grep = item(call("grep_files", ["pattern": "openSession"]), result: "3 matches")
        static let failed = item(
            call("shell", ["command": "cargo test -p ev-session"]),
            result: shellResult(output: "test failed", exit: 101),
            failed: true
        )
        static let toolDetails: [(title: String, tool: ToolItem)] = [
            ("File search · directory missing", missingDirectory),
            ("Other tool · structured arguments", item(
                call("fetch_preview", ["file": "reports/summary.txt", "lines": 3]),
                result: "Three lines available."
            )),
            ("Goal · working", item(
                call("get_goal", [:]),
                result: #"{"goal":{"status":"working","objective":"Confirm the Plan handoff","used":0,"budget":8}}"#
            )),
            ("Session settings", item(
                call("session_self", [:]),
                result: #"{"session":{"machine":"Gallery Mac"},"model":"fixture-model","active_children":0}"#
            )),
            ("Shell · long command and working directory", item(call("shell", [
                "command": """
                if test -e .ev.local/plans/12be754e5b6c0b4d3fd671781a5b08a8.md; then echo EXISTS; else echo MISSING; fi
                """,
                "cwd": "/home/developer/.local/state/ev/sessions/general/12be754e5b6c0b4d3fd671781a5b08a8",
            ]), result: shellResult(output: "MISSING", exit: 0))),
            ("File search · matches", item(call("grep_files", [
                "query": "startSession", "path": "apps/ios", "include": "*.swift",
            ]), result: "SessionList/NewSessionView.swift:82: startSession()")),
            ("Read · line range", item(call("read_file", [
                "path": "apps/ios/EvMobile/SessionList/NewSessionView.swift", "start_line": 77, "line_count": 12,
            ]), result: #"77  .navigationTitle("New Session")"#)),
            ("Edit · grouped replacements", item(call("edit_file", [
                "path": "apps/ios/EvMobile/SessionList/NewSessionView.swift",
                "edits": [["old_string": "Starting", "new_string": "Preparing"]],
            ]), result: "Replaced one occurrence.")),
            ("Write · completed", item(call("write_file", [
                "path": "notes/review.md", "content": "Reviewed the session start.",
            ]), result: "Wrote 27 bytes.")),
            ("Shell · short output", shell(done: true)),
            ("Shell · nonzero exit", failed),
            ("Shell · running", shell(done: false)),
            ("Shell · interrupted", interrupted),
            ("Shell · waiting for approval", waiting),
            ("Shell · finished with no output", item(
                call("shell", ["command": "git diff --quiet"]),
                result: shellResult(output: "", exit: 0)
            )),
            ("Shell · long output", longOutput),
            ("Goal · done", item(
                call("update_goal", ["status": "complete"]),
                result: """
                {"goal":{"status":"complete","objective":"Confirm the Plan handoff",
                "reason":"The plan matched the draft."}}
                """
            )),
            (
                "Browser",
                item(call("browser", ["action": "navigate", "url": "https://example.com"]), result: "Page loaded.")
            ),
            (
                "Skill",
                item(
                    call("skill", ["location": "skill://example/REVIEW", "resource": "checklist.md"]),
                    result: "Loaded checklist."
                )
            ),
            (
                "Program",
                item(
                    call("codemode", ["source": "return await tools.sessions.list({})"]),
                    result: "Returned three sessions."
                )
            ),
        ]

        static let missingDirectory: ToolItem = {
            let path = "/home/developer/.local/state/ev/volumes/live/7c6a2d55261f4d1eb25fb0b275efc92d/data"
            return item(
                call("glob_files", ["path": path, "pattern": "**/*.swift"]),
                result: "error: \(path): No such file or directory (os error 2)", failed: true
            )
        }()

        static let longOutput = item(
            call("shell", ["command": "swift test --filter SessionTests"]),
            result: shellResult(
                output: (1 ... 30).map { "Session test \($0) passed" }.joined(separator: "\n"), exit: 0
            )
        )
        static let interrupted: ToolItem = {
            var tool = shell(done: false)
            tool.interrupted = true
            return tool
        }()

        static func shell(done: Bool) -> ToolItem {
            item(
                call("shell", ["command": "git status -sb"]),
                result: done ? shellResult(output: "On main", exit: 0) : nil
            )
        }

        /// A finished shell call's result, as the server records it.
        static func shellResult(output: String, exit: Int) -> String {
            let object: [String: Any] = ["id": "p1", "output": output, "exit_code": exit]
            return (try? JSONSerialization.data(withJSONObject: object))
                .flatMap { String(bytes: $0, encoding: .utf8) } ?? ""
        }

        static func plan(_ states: [Checklist.Step.Status]) -> ToolItem {
            let texts = ["Read the issue and its comments", "Write the failing test", "Fix the cause", "Run the checks"]
            let steps = zip(texts, states).map { ["text": $0, "status": $1.rawValue] }
            return item(call("plan", ["title": "Fix the archive race", "steps": steps]), result: "ok")
        }

        static let patch = """
        @@ -172,6 +172,8 @@ struct JobPage: View {
             @State private var log = GitHub.LogModel()
             @State private var attempt: Int
        -    @State private var annotations: [GitHub.Annotation] = []
        +    /// Whether the lines above the first error are shown.
        +    @State private var whole = false
        +    @State private var annotations: [GitHub.Annotation] = []
             init(client: EvClient, route: JobRoute) {
        """
        static let file = GitHub.PullFile(
            path: "apps/ios/EvMobile/GitHub/CheckPages.swift", status: "modified", additions: 3, deletions: 1,
            patch: patch
        )
        static let renamed = GitHub.PullFile(
            path: "apps/ios/EvMobile/GitHub/PullChanges.swift", status: "renamed", additions: 12, deletions: 4,
            previousPath: "apps/ios/EvMobile/GitHub/Diff.swift", patch: ""
        )
        static let binary = GitHub.PullFile(path: "docs/shot.png", status: "added", additions: 0, deletions: 0)
        static var thread: GitHub.Thread {
            let comment = #"{"id":1,"author":{"login":"dot"},"body":"Should this default to the error line instead?"}"#
            let path = "apps/ios/EvMobile/GitHub/CheckPages.swift"
            let anchor = #""path":"\#(path)","side":"RIGHT","line":174,"outdated":false,"resolved":false"#
            let json = #"{"id":7,\#(anchor),"comments":[\#(comment)]}"#
            guard let thread = try? JSONDecoder().decode(GitHub.Thread.self, from: Data(json.utf8)) else {
                fatalError("a gallery thread that does not decode")
            }
            return thread
        }

        static let child = "c1a37f2f52e07d4f24cbf745b2b6fd43"
        static func agent(scheduled _: Bool, machine: String = "") -> ToolItem {
            var args: [String: Any] = ["task": "Run a shell command to report the working directory"]
            if !machine.isEmpty {
                args["machine"] = machine
            }
            var tool = item(call("subagent", args), result: "subagent \(child): scheduled; status running")
            tool.child = child
            return tool
        }

        static func wait(done: Bool) -> ToolItem {
            var tool = item(
                call("subagent", ["session": child]),
                result: done ? "subagent \(child): result: /home/ev/work" : nil
            )
            tool.child = done ? child : ""
            return tool
        }
    }
#endif
