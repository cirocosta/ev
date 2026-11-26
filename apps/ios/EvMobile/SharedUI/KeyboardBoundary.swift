import SwiftUI
import UIKit

/// Lift a bottom bar only by the part of the keyboard that SwiftUI's
/// safe area leaves overlapping it. Measure the outside edge of the
/// padding so moving the bar does not change that reference point.
struct KeyboardClearance: ViewModifier {
    @Environment(\.verticalSizeClass) private var heightClass
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var keyboardTop: CGFloat?
    @State private var bottom: CGFloat = 0

    func body(content: Content) -> some View {
        let extra = heightClass == .compact ? max(0, bottom - (keyboardTop ?? bottom)) : 0
        content
            .padding(.bottom, extra)
            .animation(Motion.mode(reduceMotion), value: extra)
            .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).maxY } action: { bottom = $0 }
            .background(alignment: .topLeading) {
                KeyboardBoundary(top: $keyboardTop).frame(width: 0, height: 0)
            }
    }
}

struct KeyboardBoundary: UIViewRepresentable {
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
