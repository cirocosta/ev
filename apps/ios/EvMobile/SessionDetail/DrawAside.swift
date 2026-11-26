import SwiftUI
import UIKit

/// A leftward pull shows the times beside the feed and springs back on release.
struct DrawAside: ViewModifier {
    private static let reach: CGFloat = 112
    @State private var pull: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .offset(x: -pull)
            .animation(reduceMotion ? nil : .interactiveSpring(duration: 0.3), value: pull)
            .gesture(TimestampPan { distance in
                let across = max(0, distance)
                // gives way less and less past its reach.
                pull = min(across, Self.reach) + max(0, across - Self.reach) * 0.15
            })
    }
}

private struct TimestampPan: UIGestureRecognizerRepresentable {
    let moved: (CGFloat) -> Void

    func makeCoordinator(converter _: CoordinateSpaceConverter) -> Coordinator {
        Coordinator()
    }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let pan = UIPanGestureRecognizer(target: nil, action: nil)
        pan.maximumNumberOfTouches = 1
        pan.delegate = context.coordinator
        return pan
    }

    func handleUIGestureRecognizerAction(_ pan: UIPanGestureRecognizer, context _: Context) {
        switch pan.state {
        case .began, .changed: moved(-pan.translation(in: pan.view).x)
        case .ended, .cancelled, .failed: moved(0)
        default: break
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        func gestureRecognizerShouldBegin(_ recognizer: UIGestureRecognizer) -> Bool {
            guard let pan = recognizer as? UIPanGestureRecognizer else { return false }
            let movement = pan.translation(in: pan.view)
            // reject vertical pans before recognition so the feed can scroll.
            return movement.x < 0 && -movement.x > abs(movement.y) * 1.5
        }
    }
}
