import AssistantKit
import SwiftUI

/// The conversation stays mounted behind this view at its original width.
/// Both window presentations use the same chapter and reading places.
struct WorkspaceScreen: View {
    @Bindable var browser: WorkspaceBrowser

    var body: some View {
        HStack(spacing: 0) {
            if browser.navigator, !browser.compact {
                WorkspaceNavigator(browser: browser)
                    .frame(width: 224)
                    .glassEffect(.regular, in: .rect(cornerRadius: 20))
                    .padding([.leading, .bottom], 8)
            }
            VStack(spacing: 0) {
                if let document = browser.document {
                    DocumentPane(request: document, browser: browser)
                        .id(ObjectIdentifier(browser))
                } else {
                    placeholder
                }
            }
            .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(Color(nsColor: .textBackgroundColor))
        .onGeometryChange(for: Bool.self) { $0.size.width < 670 } action: { compact in
            browser.compact = compact
            if !compact {
                browser.popover = false
            } else if browser.navigator, browser.document == nil, !browser.searching {
                browser.popover = true
            }
        }
        .sheet(isPresented: $browser.searching) { OpenQuickly(browser: browser) }
        .task(id: browser.pane == .changes ? browser.revision : nil) {
            if browser.pane == .changes {
                await browser.review()
            }
        }
        .onChange(of: browser.page.view?.turn) { old, new in
            if old != nil, new == nil {
                browser.refresh()
            }
        }
    }

    @ViewBuilder private var placeholder: some View {
        if browser.pane == .changes {
            if let problem = browser.problem {
                ReloadWorkspace(problem: problem, retry: browser.refresh)
            } else if browser.changes == nil {
                ProgressView("Looking for edits…").controlSize(.small)
            } else {
                ContentUnavailableView(
                    "No recorded changes here", systemImage: "arrow.triangle.branch",
                    description: Text(
                        "Changes shows edits recorded in this chapter. Shell commands may also change files.",
                    ),
                )
            }
        } else {
            ContentUnavailableView {
                Label("Choose a file", systemImage: "folder")
            } description: {
                Text("Browse the workspace or press ⌘P to open a file by name.")
            } actions: {
                if browser.compact || !browser.navigator {
                    Button("Browse Files") { browser.toggleNavigator() }
                }
                Button("Open Quickly…") { browser.searching = true }
            }
        }
    }
}

struct QuickLookCard: View {
    let browser: WorkspaceBrowser
    let document: WorkspaceDocument

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                FileLabel(path: document.id.path).fontWeight(.semibold)
                    .layoutPriority(1)
                let folder = (document.id.path as NSString).deletingLastPathComponent
                Text(verbatim: folder.replacingOccurrences(of: "/", with: " › "))
                    .font(.callout).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 0)
                CopyReference(document: document)
                Button("Close Preview", systemImage: "xmark") { browser.showChat() }
                    .keyboardShortcut(.cancelAction).labelStyle(.iconOnly)
                    .buttonStyle(.bordered).buttonBorderShape(.capsule).help("Close Preview (Esc)")
            }
            .padding(.horizontal, 14).frame(height: 46)
            Divider()
            DocumentPane(request: document, browser: browser, quick: true)
        }
        .background(Color(nsColor: .textBackgroundColor))
        .clipShape(.rect(cornerRadius: 18))
        .overlay { RoundedRectangle(cornerRadius: 18).strokeBorder(.quaternary) }
        .shadow(color: .black.opacity(0.14), radius: 12, y: 5)
    }
}

private struct PathBar: View {
    let browser: WorkspaceBrowser
    let document: WorkspaceDocument

    var body: some View {
        let path = document.id.path
        let parents = path.split(separator: "/").dropLast().suffix(3)
        HStack(spacing: 8) {
            ForEach(Array(parents.enumerated()), id: \.offset) { _, folder in
                Button {
                    browser.filter = ""
                    browser.switchTo(.files)
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "folder.fill").foregroundStyle(.blue)
                        Text(verbatim: String(folder)).lineLimit(1).truncationMode(.middle)
                    }
                }
                .buttonStyle(.plain).foregroundStyle(.secondary).help("Reveal in Files")
                Image(systemName: "chevron.right").font(.caption2).foregroundStyle(.tertiary)
            }
            FileLabel(path: path).fontWeight(.semibold).layoutPriority(1)
            Spacer(minLength: 0)
            if document.id.diff, let item = browser.changes?.file(path),
               let added = item.change.added, let removed = item.change.removed
            {
                Text("+\(added)").foregroundStyle(.green).monospacedDigit()
                Text("−\(removed)").foregroundStyle(.red).monospacedDigit()
            }
        }
        .font(.callout)
        .padding(.horizontal, 15).frame(height: 36)
        .help(path)
    }
}

private struct DocumentPane: View {
    let request: WorkspaceDocument
    let browser: WorkspaceBrowser
    var quick = false
    @Environment(\.scenePhase) private var scene
    @State private var displayed: WorkspaceDocument?

    private struct Read: Equatable {
        let id: ObjectIdentifier
        let revision: Int
        let active: Bool
    }

    var body: some View {
        let read = Read(id: ObjectIdentifier(request), revision: browser.revision, active: scene == .active)
        // Switch the path, body and actions together. Keep the last reader
        // mounted during short reads, including a version check on re-open.
        let visible = quick || request.loaded || request.error != nil ? request : displayed ?? request
        VStack(spacing: 0) {
            if !quick {
                PathBar(browser: browser, document: visible)
                Divider()
            }
            content(visible)
            Divider()
            DocumentActions(browser: browser, document: visible, quick: quick)
        }
        .allowsHitTesting(visible === request)
        .accessibilityHidden(visible !== request)
        .task(id: read.id) {
            guard displayed != nil, displayed !== request else { return }
            do { try await Task.sleep(for: .milliseconds(120)) } catch { return }
            if !request.loaded {
                displayed = nil
            }
        }
        .task(id: read) {
            guard read.active || !request.loaded else { return }
            await request.read(from: browser.files)
            guard !Task.isCancelled, browser.current, browser.document === request else { return }
            if !quick {
                displayed = request
            }
            while read.active, request.canPoll {
                do { try await Task.sleep(for: .seconds(3)) } catch { return }
                guard browser.current, browser.document === request else { return }
                await request.read(from: browser.files)
            }
        }
    }

    private func content(_ document: WorkspaceDocument) -> some View {
        VStack(spacing: 0) {
            if document.loaded, let error = document.error {
                Banner(message: error, retry: browser.refresh)
            }
            if document.unavailableLines, document.place.selection == nil {
                Text("Those lines are unavailable in the current file.")
                    .font(.callout).foregroundStyle(.secondary).padding(8)
            }
            if let image = document.image {
                Image(decorative: image, scale: 1).resizable().scaledToFit().padding()
                    .accessibilityLabel(document.id.path)
            } else if let source = document.source {
                if let notice = source.notice {
                    Text(notice).font(.callout).foregroundStyle(.secondary).padding(10)
                }
                if !source.text.isEmpty {
                    SourceReader(source: source, place: document.place, wrap: browser.wrap)
                        .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
                }
            } else if let error = document.error {
                ReloadWorkspace(problem: error, retry: browser.refresh)
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct CopyReference: View {
    let document: WorkspaceDocument
    var body: some View {
        Button("Copy Reference", systemImage: "doc.on.doc") {
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(document.reference.location, forType: .string)
        }
        .labelStyle(.iconOnly).buttonStyle(.borderless).tint(.secondary)
        .help("Copy \(document.reference.location)")
    }
}

private struct DocumentActions: View {
    @Bindable var browser: WorkspaceBrowser
    let document: WorkspaceDocument
    var quick = false
    @Environment(\.openWindow) private var openWindow

    private var lines: String? {
        guard let selection = document.place.selection else { return nil }
        if selection.lowerBound == selection.upperBound {
            return "Line \(selection.lowerBound)"
        }
        return "Lines \(selection.lowerBound)–\(selection.upperBound)"
    }

    var body: some View {
        HStack(spacing: 12) {
            if quick {
                Button("Show in Files", systemImage: "folder") { browser.browse() }
                    .buttonStyle(.link)
            } else {
                CopyReference(document: document)
                if document.source != nil {
                    Toggle("Wrap Lines", systemImage: "text.word.spacing", isOn: $browser.wrap)
                        .toggleStyle(.button).labelStyle(.iconOnly).buttonStyle(.borderless)
                        .tint(browser.wrap ? .accentColor : .secondary)
                        .help(browser.wrap ? "Turn off line wrapping" : "Wrap lines")
                }
                if browser.pane == .changes {
                    Picker("View", selection: Binding(get: { document.id.diff }, set: {
                        browser.open(FileReference(document.id.path), diff: $0)
                    })) {
                        Text("Diff").tag(true)
                        Text("Source").tag(false)
                    }
                    .labelsHidden().pickerStyle(.segmented).frame(width: 112)
                } else if let lines {
                    Divider().frame(height: 15)
                    Text(lines).foregroundStyle(.secondary).font(.callout).lineLimit(1)
                }
            }
            Spacer(minLength: 0)
            Button("Ask About \(lines ?? "File")", systemImage: "bubble.left") {
                guard browser.document === document else { return }
                browser.ask()
                if browser.mode == .detached {
                    openWindow(id: "assistant")
                }
            }
            .lineLimit(1).buttonStyle(.borderedProminent).buttonBorderShape(.capsule)
            .disabled(!browser.canAsk || !document.loaded)
            .help(browser.canAsk ? "Add a reference to the draft in chat" : "An editable draft is required.")
        }
        .padding(.horizontal, 14).frame(height: 46)
    }
}
