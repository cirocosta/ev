#if DEBUG
    import SwiftUI
    import UIKit

    /// The top of the keyboard as drawn, in window points, for a test to
    /// read as the value of `keyboard-top`: the frame the system sends
    /// with its notifications, suggestions included. The keyboard element
    /// a UI test finds stops under the suggestions, about 44 points lower
    /// held sideways (#1688). A hidden keyboard has no frame sample.
    struct KeyboardTop: UIViewRepresentable {
        final class Probe: UIView {
            override init(frame: CGRect) {
                super.init(frame: frame)
                isAccessibilityElement = true
                accessibilityIdentifier = "keyboard-top"
                accessibilityValue = "hidden"
                NotificationCenter.default.addObserver(
                    self, selector: #selector(changed(_:)),
                    name: UIResponder.keyboardWillChangeFrameNotification, object: nil
                )
            }

            @available(*, unavailable) required init?(coder _: NSCoder) {
                fatalError("not from a coder")
            }

            @objc private func changed(_ note: Notification) {
                guard let frame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect,
                      let screen = window?.screen.bounds
                else { return }
                if !frame.isEmpty, frame.minY < screen.height, frame.maxY > 0 {
                    accessibilityValue = "\(frame.minY)"
                } else {
                    accessibilityValue = "hidden"
                }
            }
        }

        func makeUIView(context _: Context) -> Probe {
            Probe()
        }

        func updateUIView(_: Probe, context _: Context) {}
    }
#endif
