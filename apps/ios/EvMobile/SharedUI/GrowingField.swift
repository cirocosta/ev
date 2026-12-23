import SwiftUI

extension View {
    /// Keeps the field a person writes in above a button fixed to the
    /// bottom of its form. The form makes room for the keyboard, and not
    /// for the button on it, nor when the field grows with its text.
    func staysInView(as id: String, in form: ScrollViewProxy) -> some View {
        modifier(StaysInView(id: id, form: form))
    }
}

private struct StaysInView: ViewModifier {
    let id: String
    let form: ScrollViewProxy
    @FocusState private var writing: Bool

    func body(content: Content) -> some View {
        content
            .focused($writing)
            .onGeometryChange(for: CGFloat.self, of: \.size.height) { old, new in
                if new > old {
                    show()
                }
            }
            .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardDidShowNotification)) { _ in
                show()
            }
            .id(id)
    }

    /// On the next pass: the form has the field's new height by then.
    private func show() {
        guard writing else { return }
        Task { withAnimation(.snappy) { form.scrollTo(id, anchor: .bottom) } }
    }
}
