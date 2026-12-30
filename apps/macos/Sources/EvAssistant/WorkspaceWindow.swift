import AssistantKit
import SwiftUI

/// One owner for both windows. Timeline rows can outlive the page that
/// measured them, so check the scope again when someone clicks a link.
@MainActor @Observable
final class Workspace {
    struct Scope: Equatable {
        let id: UUID
        let key: WorkspaceKey

        @MainActor init?(_ book: Notebook) {
            guard let page = book.page, let view = page.view, !book.suspended, book.item?.archived == false,
                  book.catalog?.host.owner == view.target.domain, !view.cwd.isEmpty else { return nil }
            id = page.id
            key = WorkspaceKey(view)
        }
    }

    private(set) var browser: WorkspaceBrowser?
    private(set) var raise = 0
    var browsing: Bool {
        browser?.mode == .browser
    }

    func attach(_ book: Notebook) {
        if let browser, browser.current {
            return
        }
        browser?.showChat()
        if let scope = Scope(book), let page = book.page {
            browser = WorkspaceBrowser(book, page: page, key: scope.key)
        } else {
            browser = nil
        }
    }

    func open(_ link: URL, for key: WorkspaceKey) -> Bool {
        guard let browser, browser.current, browser.files.key == key,
              let file = FileReference.link(link, root: key.root)
        else { return false }
        preview(file, for: key)
        return true
    }

    func preview(_ file: FileReference, for key: WorkspaceKey) {
        guard let browser, browser.current, browser.files.key == key else { return }
        browser.peek(file)
        if browser.mode == .detached {
            raise += 1
        }
    }

    func review(_ key: WorkspaceKey) {
        guard let browser, browser.current, browser.files.key == key else { return }
        browser.switchTo(.changes)
        if browser.mode == .detached {
            raise += 1
        }
    }

    func returnToChat() {
        if browsing {
            browser?.showChat()
        }
    }
}

struct WorkspaceWindow: View {
    let workspace: Workspace

    var body: some View {
        Group {
            if let browser = workspace.browser, browser.mode == .detached {
                WorkspaceScreen(browser: browser)
                    .navigationTitle("\(browser.book.title) – Workspace")
                    .toolbar { WorkspaceToolbar(browser: browser, detached: true) }
                    .onDisappear {
                        if browser.mode == .detached {
                            browser.showChat()
                        }
                    }
            } else {
                ContentUnavailableView("Open a workspace from chat", systemImage: "folder")
            }
        }
        .frame(minWidth: 490, minHeight: 380)
    }
}

struct WorkspaceButton: View {
    let browser: WorkspaceBrowser
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        let detached = browser.mode == .detached
        Button("Show Workspace", systemImage: detached ? "folder.fill" : "folder") {
            if detached {
                openWindow(id: "workspace")
            } else {
                browser.browse()
            }
        }
        .help(detached ? "Bring Workspace to Front" : "Browse Workspace (⌘1)")
    }
}

struct WorkspaceToolbar: ToolbarContent {
    @Bindable var browser: WorkspaceBrowser
    var detached = false
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismissWindow) private var dismissWindow

    var body: some ToolbarContent {
        ToolbarItem(placement: .navigation) {
            Button("Toggle Navigator", systemImage: "sidebar.left") { browser.toggleNavigator() }
                .help("Toggle Navigator (⌘0)")
                .popover(isPresented: $browser.popover) {
                    WorkspaceNavigator(browser: browser).frame(width: 275, height: 385)
                }
        }
        ToolbarItem(placement: .navigation) {
            Button("Chat", systemImage: "chevron.left") {
                if detached {
                    openWindow(id: "assistant")
                } else {
                    browser.showChat()
                }
            }
            .labelStyle(.titleAndIcon)
            .help("Back to Chat")
        }
        ToolbarItem(placement: .principal) {
            HStack(spacing: 5) {
                Mark(size: 26)
                VStack(alignment: .leading, spacing: 0) {
                    Text(browser.book.title).fontWeight(.semibold).lineLimit(1)
                    if let number = browser.page.chapter.number {
                        Text("Chapter \(number)").font(.caption).foregroundStyle(.secondary)
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
            }
            .help(browser.files.key.root)
        }
        ToolbarItemGroup(placement: .primaryAction) {
            Button("Open Quickly…", systemImage: "magnifyingglass") { browser.searching = true }
                .help("Open Quickly (⌘P)")
            Button("Reload Workspace", systemImage: "arrow.clockwise") { browser.refresh() }
                .help("Reload Workspace")
            if detached {
                Button("Move to Main Window", systemImage: "rectangle.inset.filled") {
                    browser.mode = .browser
                    openWindow(id: "assistant")
                    dismissWindow(id: "workspace")
                }
                .help("Move to Main Window")
            } else {
                Button("Open in Separate Window", systemImage: "arrow.up.right.square") {
                    browser.popover = false
                    browser.mode = .detached
                    openWindow(id: "workspace")
                }
                .help("Open in Separate Window")
            }
        }
    }
}

struct WorkspaceCommands: Commands {
    let workspace: Workspace
    let book: Notebook
    let navigation: SidebarNavigation
    @Environment(\.openWindow) private var openWindow

    var body: some Commands {
        CommandMenu("Workspace") {
            Group {
                Button("Open Quickly…") {
                    guard let browser = workspace.browser else { return }
                    if browser.mode == .detached {
                        openWindow(id: "workspace")
                    } else if browser.mode != .browser {
                        browser.browse()
                    }
                    browser.popover = false
                    browser.searching = true
                }.keyboardShortcut("p")
                Button("Show Files") { show(.files) }.keyboardShortcut("1")
                Button("Show Changes") { show(.changes) }.keyboardShortcut("2")
                Button("Toggle Navigator") {
                    if let browser = workspace.browser, browser.mode == .detached || browser.mode == .browser {
                        if browser.mode == .detached {
                            openWindow(id: "workspace")
                        }
                        browser.toggleNavigator()
                    } else {
                        show(.files)
                    }
                }.keyboardShortcut("0")
            }
            .disabled(workspace.browser == nil || workspace.browser?.searching == true)
            Divider()
            let inChat = workspace.browser == nil || workspace.browser?.mode == .chat
            Button(inChat ? "Back to Assistant" : "Back to Chat") {
                if inChat {
                    navigation.back(in: book)
                } else if workspace.browser?.mode == .detached {
                    openWindow(id: "assistant")
                } else {
                    workspace.browser?.showChat()
                }
            }.keyboardShortcut("[", modifiers: .command)
                .disabled(book.suspended || workspace.browser?
                    .searching == true || (inChat && !book.selection.isSession))
        }
    }

    private func show(_ pane: WorkspaceBrowser.Pane) {
        guard let browser = workspace.browser else { return }
        if browser.mode == .detached {
            openWindow(id: "workspace")
        }
        browser.switchTo(pane)
    }
}
