import AssistantKit
import SwiftUI

@MainActor
private final class AppDelegate: NSObject, NSApplicationDelegate {
    let book = Notebook()
    private var quitting = false

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard !quitting else { return .terminateLater }
        quitting = true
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

    var body: some Scene {
        Window("ev Assistant", id: "assistant") {
            Home(book: book, editor: $editor, tasks: $tasks)
                .frame(minWidth: 510, minHeight: 480)
        }
        .defaultSize(width: 780, height: 820)
        .windowResizability(.contentMinSize)
        .windowToolbarStyle(.unified(showsTitle: false))
        .commands {
            SidebarCommands()
            CommandGroup(replacing: .newItem) {
                Button("New Assistant…") { editor = .create }
                    .keyboardShortcut("n")
                    .disabled(book.catalog == nil || book.suspended)
            }
            TurnCommands()
            CommandGroup(after: .sidebar) {
                Button(tasks ? "Hide Tasks" : "Show Tasks") { tasks.toggle() }
                    .keyboardShortcut("t", modifiers: [.option, .command])
                Button("Refresh Assistants") {
                    Task { await book.refresh() }
                }
                .keyboardShortcut("r")
            }
        }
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

    var body: some Commands {
        CommandGroup(after: .newItem) {
            Button("Stop Turn") { stop?.run() }
                .keyboardShortcut(".")
                .disabled(stop == nil)
        }
    }
}

struct Home: View {
    let book: Notebook
    @Binding var editor: ProfileEdit?
    @Binding var tasks: Bool
    @State private var columns: NavigationSplitViewVisibility = .detailOnly
    @State private var width: CGFloat = 780
    @State private var details = false
    @State private var drafts = false
    @Environment(\.scenePhase) private var scene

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

    var body: some View {
        NavigationSplitView(columnVisibility: $columns) {
            AssistantList(book: book, editor: $editor)
                .navigationSplitViewColumnWidth(min: 190, ideal: 228, max: 300)
        } detail: {
            HStack(spacing: 0) {
                content.frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
                if tasks, !narrow {
                    Divider()
                    TaskPanel(book: book, presented: $tasks)
                        .frame(width: min(340, width * 0.42))
                        .background(.bar)
                }
            }
            .navigationSplitViewColumnWidth(min: 260, ideal: 530)
            .background(Color(nsColor: .textBackgroundColor))
            .navigationTitle("")
            .toolbar {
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
                ToolbarItem(placement: .primaryAction) {
                    Button("Tasks", systemImage: "checklist") { tasks.toggle() }
                        .help("Show or hide tasks")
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
        }
        .navigationSplitViewStyle(.balanced)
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
        .task(id: scene) {
            guard scene == .active else { return }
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
            if value < 1020, tasks, columns != .detailOnly {
                tasks = false
            }
        }
        .onChange(of: columns) { _, value in
            if value != .detailOnly, width < 1020 {
                tasks = false
            }
        }
        .onChange(of: tasks) { _, showing in
            if showing, !narrow, width < 1020 {
                columns = .detailOnly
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
                    ThreadView(book: book, page: page)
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

/// Two ink strokes form the e and the v inside the assistant's mark.
struct Mark: View {
    var size: CGFloat

    var body: some View {
        Canvas { context, canvas in
            context.scaleBy(x: canvas.width / 40, y: canvas.height / 40)
            let disk = Path(ellipseIn: CGRect(x: 3, y: 3, width: 34, height: 34))
            context.fill(disk, with: .color(Color(red: 0.99, green: 0.48, blue: 0.28)))
            var ink = Path()
            ink.move(to: CGPoint(x: 2, y: 22))
            ink.addCurve(to: CGPoint(x: 17, y: 16), control1: CGPoint(x: 10, y: 25), control2: CGPoint(x: 17, y: 20))
            ink.addCurve(to: CGPoint(x: 10, y: 22), control1: CGPoint(x: 17, y: 11), control2: CGPoint(x: 8, y: 15))
            ink.addCurve(to: CGPoint(x: 21, y: 17), control1: CGPoint(x: 12, y: 29), control2: CGPoint(x: 19, y: 23))
            ink.addCurve(to: CGPoint(x: 31, y: 16), control1: CGPoint(x: 23, y: 29), control2: CGPoint(x: 26, y: 27))
            ink.addCurve(to: CGPoint(x: 38, y: 17), control1: CGPoint(x: 32, y: 19), control2: CGPoint(x: 35, y: 20))
            context.stroke(
                ink,
                with: .color(.black),
                style: StrokeStyle(lineWidth: 3.2, lineCap: .round, lineJoin: .round),
            )
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}
