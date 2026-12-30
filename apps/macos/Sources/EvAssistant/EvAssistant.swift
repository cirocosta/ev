import AssistantKit
import SwiftUI

@MainActor
private final class AppDelegate: NSObject, NSApplicationDelegate {
    let book = Notebook()
    lazy var voice = VoiceController(daemon: book.daemon)
    private var quitting = false

    func applicationDidFinishLaunching(_: Notification) {
        let workspace = NSWorkspace.shared.notificationCenter
        for name in [
            NSWorkspace.willSleepNotification, NSWorkspace.screensDidSleepNotification,
            NSWorkspace.sessionDidResignActiveNotification,
        ] {
            workspace.addObserver(self, selector: #selector(suspendVoice), name: name, object: nil)
        }
        // Locking the screen need not change users or put a display to sleep.
        DistributedNotificationCenter.default().addObserver(
            self, selector: #selector(suspendVoice), name: .init("com.apple.screenIsLocked"),
            object: nil, suspensionBehavior: .deliverImmediately,
        )
    }

    @objc private func suspendVoice(_: Notification) {
        voice.suspend()
    }

    func applicationWillResignActive(_: Notification) {
        voice.deactivate()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard !quitting else { return .terminateLater }
        quitting = true
        voice.leave()
        let release = Task {
            await book.daemon.releaseControls()
            finish(sender)
        }
        // A stopped or unresponsive daemon must not prevent Quit.
        Task {
            try? await Task.sleep(for: .seconds(1))
            release.cancel()
            finish(sender)
        }
        return .terminateLater
    }

    private func finish(_ app: NSApplication) {
        guard quitting else { return }
        quitting = false
        app.reply(toApplicationShouldTerminate: true)
    }
}

@main
struct EvAssistant: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    private var book: Notebook {
        delegate.book
    }

    @State private var editor: ProfileEdit?
    @State private var tasks = false
    @State private var sidebar = false
    @State private var workspace = Workspace()

    var body: some Scene {
        Window("ev Assistant", id: "assistant") {
            Home(book: book, editor: $editor, sidebar: $sidebar, tasks: $tasks, workspace: workspace)
                .environment(delegate.voice)
                .frame(minWidth: 510, minHeight: 480)
        }
        .defaultSize(width: 780, height: 820)
        .windowResizability(.contentMinSize)
        .windowToolbarStyle(.unified(showsTitle: false))
        .commands {
            CommandGroup(replacing: .sidebar) {
                Button(sidebar ? "Hide Sidebar" : "Show Sidebar") {
                    workspace.returnToChat()
                    sidebar.toggle()
                }.keyboardShortcut("b")
            }
            CommandGroup(replacing: .newItem) {
                Button("New Assistant…") { editor = .create }
                    .keyboardShortcut("n")
                    .disabled(book.catalog == nil || book.suspended)
            }
            TurnCommands(voice: delegate.voice)
            VoiceCommands(voice: delegate.voice)
            WorkspaceCommands(workspace: workspace)
            CommandGroup(after: .sidebar) {
                Button(tasks ? "Hide Tasks" : "Show Tasks") {
                    workspace.returnToChat()
                    tasks.toggle()
                }.keyboardShortcut("r")
                Button("Refresh Assistants") {
                    Task { await book.refresh() }
                }
                .keyboardShortcut("r", modifiers: [.shift, .command])
            }
        }
        Window("Workspace", id: "workspace") {
            WorkspaceWindow(workspace: workspace)
        }
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .defaultSize(width: 860, height: 820)
        .windowResizability(.contentMinSize)
        .windowToolbarStyle(.unified(showsTitle: false))
        VoiceMenuBar(voice: delegate.voice)
    }
}

struct StopTurn: Equatable {
    let page: UUID
    let turn: String
    let run: @MainActor () -> Void

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.page == rhs.page && lhs.turn == rhs.turn
    }
}

extension FocusedValues {
    @Entry var stopTurn: StopTurn?
}

private struct TurnCommands: Commands {
    @FocusedValue(\.stopTurn) private var stop
    let voice: VoiceController

    var body: some Commands {
        CommandGroup(after: .newItem) {
            // During a call Command-period cuts off speech. Stopping the
            // work itself stays available as a separate command.
            Button("Stop Turn") { stop?.run() }
                .keyboardShortcut(".", modifiers: voice.live ? [.command, .option] : .command)
                .disabled(stop == nil)
        }
    }
}

struct Home: View {
    let book: Notebook
    @Environment(VoiceController.self) private var voice
    @Binding var editor: ProfileEdit?
    @Binding var sidebar: Bool
    @Binding var tasks: Bool
    var workspace = Workspace()
    @State private var width: CGFloat = 780
    @State private var openedSidebar = false
    @State private var filter = ""
    @State private var details = false
    @State private var drafts = false
    @Environment(\.scenePhase) private var scene
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismissWindow) private var dismissWindow

    private var narrow: Bool {
        width < 670
    }

    private var taskPopover: Binding<Bool> {
        Binding(get: { tasks && narrow }, set: {
            if narrow {
                tasks = $0
            }
        })
    }

    private var conversation: some View {
        HStack(spacing: 0) {
            // Create the list only after the first open.
            if sidebar || openedSidebar {
                AssistantSidebar(
                    list: AssistantList(
                        book: book, editor: $editor, filter: $filter,
                        named: sidebar && !book.suspended ? book.catalog?.named : nil,
                        selected: book.selection, loading: sidebar && book.loading,
                        suspended: book.suspended,
                    ),
                    visible: sidebar,
                )
                .frame(width: min(228, width * 0.38))
                .glassEffect(.regular, in: .rect(cornerRadius: 22))
                .padding(.leading, 8)
                .padding(.bottom, 8)
                .frame(width: sidebar ? nil : 0, alignment: .trailing)
                .opacity(sidebar ? 1 : 0)
                .accessibilityHidden(!sidebar)
                .allowsHitTesting(sidebar)
            }
            content.frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
            if tasks, !narrow {
                Divider()
                TaskPanel(book: book, presented: $tasks)
                    .frame(width: min(340, width * 0.42))
                    .background(.bar)
            }
        }
        .background(Color(nsColor: .textBackgroundColor))
        .allowsHitTesting(!workspace.browsing)
        .accessibilityHidden(workspace.browsing)
        // A finishing dictation inserts through the mounted text view.
        .disabled(workspace.browsing && !voice.dictating)
        .overlay {
            if let browser = workspace.browser, workspace.browsing {
                VStack(spacing: 0) {
                    WorkspaceScreen(browser: browser)
                    if voice.dictating {
                        Divider()
                        DictationBar(voice: voice)
                            .padding(.horizontal, 14).padding(.vertical, 8)
                            .background(.bar)
                    }
                }
            }
        }
        .onChange(of: Workspace.Scope(book), initial: true) {
            if workspace.browser?.mode == .detached, workspace.browser?.current != true {
                dismissWindow(id: "workspace")
            }
            workspace.attach(book)
        }
        .onChange(of: workspace.raise) { openWindow(id: "workspace") }
        .onDisappear {
            if workspace.browser?.mode == .detached {
                dismissWindow(id: "workspace")
            }
            workspace.browser?.showChat()
        }
        .navigationTitle("")
        .toolbar {
            if let browser = workspace.browser, workspace.browsing {
                WorkspaceToolbar(browser: browser)
            } else {
                conversationToolbar
            }
        }
    }

    @ToolbarContentBuilder private var conversationToolbar: some ToolbarContent {
        ToolbarItem(placement: .navigation) {
            Button(sidebar ? "Hide Sidebar" : "Show Sidebar", systemImage: "sidebar.left") {
                sidebar.toggle()
            }
            .keyboardShortcut("s", modifiers: [.control, .command])
            .help(sidebar ? "Hide Sidebar (⌘B)" : "Show Sidebar (⌘B)")
        }
        ToolbarItem(placement: .principal) {
            Button { details.toggle() } label: {
                HStack(spacing: 6) {
                    Mark(size: 26)
                    if case .named = book.selection {
                        Text(book.title).fontWeight(.medium).lineLimit(1).frame(maxWidth: 150)
                    }
                }
                .contentShape(Rectangle())
            }
            .help("Assistant details")
            .accessibilityLabel("Assistant details")
            .popover(isPresented: $details) {
                AssistantDetails(book: book, editor: $editor)
            }
        }
        if !book.suspended,
           book.outboxNotice != nil || !book.savedDrafts.isEmpty || !book.savedQuestions.isEmpty
        {
            ToolbarItem(placement: .primaryAction) {
                Button("Drafts", systemImage: "tray.full") { drafts = true }
                    .help("Other drafts and unconfirmed messages")
            }
        }
        if let browser = workspace.browser {
            ToolbarItem(placement: .primaryAction) {
                WorkspaceButton(browser: browser)
            }
        }
        ToolbarItem(placement: .primaryAction) {
            Button("Tasks", systemImage: "checklist") { tasks.toggle() }
                .keyboardShortcut("t", modifiers: [.option, .command])
                .help(tasks ? "Hide Tasks (⌘R)" : "Show Tasks (⌘R)")
                .popover(isPresented: taskPopover, arrowEdge: .bottom) {
                    TaskPanel(book: book, presented: $tasks).frame(width: 320, height: 390)
                }
                .overlay(alignment: .topTrailing) {
                    if book.page?.view?.children.contains(where: { !$0.finished }) == true {
                        Circle().fill(.blue).frame(width: 7, height: 7)
                    }
                }
        }
    }

    var body: some View {
        conversation
            .sheet(isPresented: $drafts) {
                if !book.suspended {
                    SavedMessages(book: book)
                }
            }
            .sheet(item: $editor) { change in
                if let owner = book.catalog?.host.owner, !book.suspended {
                    ProfileForm(change: change, owner: owner, book: book)
                }
            }
            .task(id: scene == .active || voice.live) {
                guard scene == .active || voice.live else { return }
                while !Task.isCancelled {
                    await book.refresh()
                    do { try await Task.sleep(for: .seconds(20)) } catch { return }
                }
            }
            .task(id: book.page?.id) {
                guard let page = book.page else { return }
                await page.read(from: book.daemon)
                if page === book.page, page.view?.closed == true, !Task.isCancelled {
                    await book.refresh()
                }
            }
            .task(id: book.page?.connected == true ? book.page?.id : nil) {
                await book.checkSavedQuestions()
            }
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { value in
                width = value
                if value < 1020, tasks, sidebar {
                    tasks = false
                }
            }
            .onChange(of: sidebar) { _, showing in
                guard showing else {
                    filter = ""
                    return
                }
                openedSidebar = true
                if width < 1020 {
                    tasks = false
                }
            }
            .onChange(of: tasks) { _, showing in
                if showing, !narrow, width < 1020 {
                    sidebar = false
                }
            }
            .onChange(of: book.suspended) { _, suspended in
                if suspended {
                    drafts = false
                    editor = nil
                    details = false
                }
            }
            .onChange(of: editor) { _, value in
                if value != nil {
                    details = false
                }
            }
            .onChange(of: book.selection) { details = false }
            .onChange(of: book.page?.id) { _, current in
                if voice.owner != current {
                    voice.leave()
                }
            }
            .onChange(of: book.writable && book.page?.view?.closed == false) { _, ready in
                if !ready, voice.busy {
                    voice.stop()
                    voice.notice = "Voice stopped. The chapter is no longer connected."
                }
            }
            .onChange(of: book.page?.view?.lineage) { old, new in
                if old != nil, old != new {
                    voice.leave()
                }
            }
            .onDisappear { voice.leave() }
    }

    @ViewBuilder private var content: some View {
        if book.suspended || book.catalog == nil {
            if book.loading || book.notice == nil {
                ProgressView("Connecting to ev…")
            } else {
                ContentUnavailableView {
                    Label(book.suspended ? "Server changed" : "Connect to ev", systemImage: "desktopcomputer")
                } description: {
                    Text(book.notice ?? "")
                    if !book.suspended {
                        Text("Start `ev serve` on this Mac, then try again.")
                        Text(book.daemon.socket).font(.caption.monospaced()).textSelection(.enabled)
                    }
                } actions: {
                    Button(book.suspended ? "Reconnect" : "Try Again") {
                        Task { await book.refresh(acceptChange: true) }
                    }.buttonStyle(.borderedProminent)
                }
            }
        } else {
            VStack(spacing: 0) {
                if let message = book.notice {
                    Banner(message: message) { Task { await book.refresh() } }
                }
                if let page = book.page {
                    ThreadView(book: book, page: page, workspace: workspace)
                        .id(page.id)
                } else if book.unavailable {
                    ContentUnavailableView(
                        "Assistant unavailable",
                        systemImage: "person.crop.circle.badge.questionmark",
                    )
                } else {
                    VStack(spacing: 16) {
                        Mark(size: 58)
                        Text(book.title == "ev" && book.profile == nil ? "Meet your assistant" : book.title)
                            .font(.system(size: 24, weight: .medium, design: .serif))
                            .lineLimit(2).multilineTextAlignment(.center)
                        Text("Start a conversation on this Mac. You can return to it from any ev client.")
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.center).frame(maxWidth: 290)
                        Button("Start Conversation") { Task { await book.open() } }
                            .buttonStyle(.borderedProminent).controlSize(.large)
                            .disabled(book.opening)
                    }
                    .padding().frame(maxHeight: .infinity)
                }
            }
        }
    }
}

struct Banner: View {
    let message: String
    let retry: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.circle")
            Text(message).lineLimit(3).textSelection(.enabled)
            Spacer()
            Button("Reload", action: retry)
        }.padding(12).background(.bar)
    }
}

struct Mark: View {
    private static let waves: NSImage = {
        if let url = Bundle.main.url(forResource: "ev", withExtension: "icns"), let icon = NSImage(contentsOf: url) {
            return icon
        }
        // Xcode and swift run can launch the executable outside the bundle.
        let source = URL(filePath: #filePath).deletingLastPathComponent()
        let file = source.appending(path: "../../../../packaging/macos/ev.icns").standardizedFileURL
        return NSImage(contentsOf: file) ?? NSApplication.shared.applicationIconImage
    }()

    var size: CGFloat

    var body: some View {
        Image(nsImage: Self.waves)
            .renderingMode(.original)
            .resizable()
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}
