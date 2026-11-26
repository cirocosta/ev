import SwiftUI
import UIKit

struct NewSessionHeading: View {
    let mode: Draft.Mode?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Text(title)
            .font(.title3.weight(.semibold))
            .padding(.horizontal, 32)
            .accessibilityAddTraits(.isHeader)
            .contentTransition(.opacity)
            .animation(Motion.mode(reduceMotion), value: mode)
    }

    private var title: LocalizedStringKey {
        switch mode {
        case .plan: "What are we planning for?"
        case .goal: "What are we achieving?"
        case nil: "What would you like to do?"
        }
    }
}

struct NewSessionModeMenu: View {
    let mode: Draft.Mode
    let color: Color
    let select: (Draft.Mode?) -> Void

    var body: some View {
        Menu {
            Picker("Mode", selection: Binding(get: { Optional(mode) }, set: select)) {
                Label("Message", systemImage: "text.bubble").tag(Draft.Mode?.none)
                Label("Plan Mode", systemImage: "list.clipboard").tag(Draft.Mode?.some(.plan))
                Label("Goal Mode", systemImage: "flag").tag(Draft.Mode?.some(.goal))
            }
        } label: {
            Image(systemName: mode == .plan ? "list.clipboard" : "flag")
                .font(.system(size: 17, weight: .medium))
                .foregroundStyle(color)
                .frame(width: 44, height: 44)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(mode == .plan ? "Plan mode" : "Goal mode")
    }
}

/// A completed start stays reachable in the toolbar while editing.
struct WaitingSessionButton: View {
    let started: Started
    let model: SessionsModel
    let open: (Started?) -> Void

    var body: some View {
        Button("Open Session") {
            let current = model.client(for: started.ref.server)?.endpoint
            open(started.reopened(current: current))
        }
        .accessibilityLabel("Open the session that started")
    }
}

/// SwiftUI can stop its visible viewport at the keys, below the top of
/// the suggestion bar. Use just the part of the docked keyboard that
/// overlaps the viewport, so normal safe-area avoidance is counted once.
struct NewSessionViewport<Content: View>: View {
    @ViewBuilder let content: (CGFloat) -> Content
    @State private var keyboardTop: CGFloat?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        GeometryReader { proxy in
            let bottom = proxy.frame(in: .global).maxY
            let extra = min(proxy.size.height, max(0, bottom - (keyboardTop ?? bottom)))
            content(proxy.size.height - extra)
                .padding(.bottom, extra)
                .animation(Motion.mode(reduceMotion), value: extra)
        }
        .background(alignment: .topLeading) {
            KeyboardBoundary(top: $keyboardTop).frame(width: 0, height: 0)
        }
    }
}

private struct KeyboardBoundary: UIViewRepresentable {
    @Binding var top: CGFloat?

    func makeUIView(context _: Context) -> Probe {
        let probe = Probe()
        probe.changed = { top = $0 }
        return probe
    }

    func updateUIView(_ probe: Probe, context _: Context) {
        probe.changed = { top = $0 }
    }

    final class Probe: UIView {
        var changed: (CGFloat?) -> Void = { _ in }

        init() {
            super.init(frame: .zero)
            NotificationCenter.default.addObserver(
                self, selector: #selector(update(_:)), name: UIResponder.keyboardWillChangeFrameNotification,
                object: nil
            )
        }

        @available(*, unavailable) required init?(coder _: NSCoder) {
            fatalError("not from a coder")
        }

        @objc private func update(_ event: Notification) {
            guard let window, let screen = event.object as? UIScreen, screen === window.screen,
                  let frame = event.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect
            else { return }
            let overlap = window.bounds.intersection(window.convert(frame, from: screen.coordinateSpace))
            // A floating keyboard or one on its way off screen does not
            // reduce the height of the whole scroll view.
            let docked = !overlap.isEmpty && overlap.width >= window.bounds.width / 2
                && overlap.maxY >= window.bounds.maxY - window.safeAreaInsets.bottom - 1
            changed(docked ? overlap.minY : nil)
        }
    }
}
