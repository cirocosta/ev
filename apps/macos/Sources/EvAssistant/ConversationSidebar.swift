import AssistantKit
import SwiftUI

struct AssistantList: View {
    let book: Notebook
    @Binding var editor: ProfileEdit?
    @Bindable var navigation: SidebarNavigation
    // Keep the detached table independent of live notebook changes. Home
    // supplies the current snapshot when it reattaches the sidebar.
    let catalog: Catalog?
    let selected: ConversationID
    let drafts: Set<ConversationID>
    let suspended: Bool

    private var filter: SidebarFilter {
        navigation.filter
    }

    var body: some View {
        VStack(spacing: 0) {
            SidebarSearch(text: $navigation.filter.text)
                .overlay(alignment: .trailing) {
                    if filter.text.isEmpty {
                        Button("⌘K") { navigation.sheet = .quickSwitch }
                            .font(.caption).buttonStyle(.plain).foregroundStyle(.secondary)
                            .accessibilityLabel("Quick Switch").help("Quick Switch (⌘K)")
                            .padding(.trailing, 7).disabled(catalog == nil)
                    }
                }
                .padding(.horizontal, 12).padding(.top, 9).padding(.bottom, 5)
            grouping.frame(height: ConversationTable.groupBarHeight).padding(.horizontal, 11)
            AssistantTable(
                catalog: catalog, selected: selected, filter: filter, drafts: drafts,
                revealRequest: navigation.revealRequest,
                select: book.navigate, action: perform,
            )
            footer.padding(.horizontal, 15).frame(height: 44)
        }
        .disabled(suspended)
    }

    @ViewBuilder private var grouping: some View {
        let key = filter.key
        if navigation.drag != nil {
            Label("New \(key)…", systemImage: "plus")
                .foregroundStyle(.tint).lineLimit(1)
                .font(.callout.weight(.medium)).frame(maxWidth: .infinity, maxHeight: .infinity)
                .overlay(RoundedRectangle(cornerRadius: 7).stroke(.tint, style: StrokeStyle(dash: [3, 2])))
        } else {
            HStack(spacing: 4) {
                Text("Group by").foregroundStyle(.secondary)
                Menu {
                    ForEach(filter.keys(in: catalog), id: \.self) { option in
                        Button {
                            navigation.group(by: option)
                        } label: {
                            if option == key {
                                Label(option, systemImage: "checkmark")
                            } else {
                                Text(option)
                            }
                        }
                    }
                    Divider()
                    Button("Other Key…") { navigation.sheet = .key }
                } label: {
                    HStack(spacing: 4) {
                        Text(key == "project" && catalog?.values["Project"] == nil ? "Project" : key)
                            .fontWeight(.semibold).lineLimit(1)
                        Image(systemName: "chevron.down").font(.system(size: 9)).foregroundStyle(.secondary)
                    }.contentShape(Rectangle())
                }
                .menuIndicator(.hidden).menuStyle(.button).buttonStyle(.plain)
                .accessibilityLabel("Group by \(key)").help("Group by a label key")
                Spacer(minLength: 0)
                if !filter.archived {
                    Button("New \(key)…", systemImage: "plus") { navigation.sheet = .value(key, moving: nil) }
                        .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(.secondary)
                        .frame(width: 22, height: 22).contentShape(Rectangle())
                        .help("New \(key)…")
                }
            }
            .font(.system(size: 12)).padding(.horizontal, 4).disabled(catalog == nil)
        }
    }

    private var footer: some View {
        HStack {
            Menu {
                Button("New Session…", systemImage: "apple.terminal") { navigation.sheet = .session(nil) }
                Button("New Assistant…", systemImage: "bubble.left") { editor = .create(nil) }
                Divider()
                Button("New \(filter.key)…", systemImage: "tag") {
                    navigation.sheet = .value(filter.key, moving: nil)
                }
                Button("Refresh", systemImage: "arrow.clockwise") { Task { await book.refresh() } }
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "plus")
                    Text("New")
                    Image(systemName: "chevron.down").font(.system(size: 9))
                }.contentShape(Rectangle())
            }
            .menuIndicator(.hidden).menuStyle(.button).buttonStyle(.plain).fixedSize()
            .disabled(catalog == nil)
            Spacer(minLength: 4)
            Button {
                navigation.filter.archived.toggle()
                navigation.filter.text = ""
            } label: {
                Label(
                    filter.archived ? "Back to Active" : "Archived",
                    systemImage: filter.archived ? "chevron.backward" : "archivebox",
                )
                .font(.callout).lineLimit(1)
            }.buttonStyle(.plain).foregroundStyle(.secondary).help("Show or hide archived sessions")
        }
    }

    private func perform(_ action: SidebarAction) {
        switch action {
        case let .toggle(group): navigation.toggle(group)
        case let .organize(organizer): navigation.sheet = organizer
        case let .edit(change): editor = change
        case let .move(item, group): navigation.move(item, to: group, in: book)
        case let .drag(item): navigation.drag = item
        }
    }
}

private struct SidebarSearch: NSViewRepresentable {
    @Binding var text: String

    func makeNSView(context: Context) -> NSSearchField {
        let field = NSSearchField()
        field.placeholderString = "Search"
        field.setAccessibilityLabel("Search conversations")
        field.toolTip = "Search by name, folder or label, such as project=ev"
        field.sendsSearchStringImmediately = true
        field.target = context.coordinator
        field.action = #selector(Coordinator.search)
        return field
    }

    func updateNSView(_ field: NSSearchField, context: Context) {
        context.coordinator.text = $text
        if !field.stringValue.utf8.elementsEqual(text.utf8) {
            field.stringValue = text
        }
    }

    func makeCoordinator() -> Coordinator {
        Coordinator($text)
    }

    @MainActor final class Coordinator: NSObject {
        var text: Binding<String>
        init(_ text: Binding<String>) {
            self.text = text
        }

        @objc func search(_ field: NSSearchField) {
            text.wrappedValue = field.stringValue
        }
    }
}
