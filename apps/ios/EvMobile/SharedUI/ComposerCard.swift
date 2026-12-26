import SwiftUI
import UIKit

/// The composer, as one card on both the home page and a session. The
/// words are on top, where they have the card's whole width; under them is
/// a row of what else can be done: attach on the left, speak and send on
/// the right. While the person types, the ways to speak step aside, so the
/// card is about the words and the one button that sends them.
struct ComposerCard<Leading: View, Speaking: View, Action: View>: View {
    let placeholder: String
    @Binding var text: String
    var focused: FocusState<Bool>.Binding?
    var native: (focus: Binding<Bool>, rewrite: (String, Int) -> (String, Int)?)?
    var lines: ClosedRange<Int> = 1 ... 8
    /// At rest the card is one line: the controls with the field between
    /// them. It opens into the field over a row of controls when it is
    /// tapped or holds something. False keeps it open always.
    var compact = false
    var singleRow = false
    var glow: Color?
    @ViewBuilder let leading: Leading
    /// Dictation, which stays beside typed text: a message can be typed,
    /// then spoken, then typed some more. And whatever a page adds to it.
    @ViewBuilder let speaking: Speaking
    @ViewBuilder let action: Action
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var heightClass

    private var shape: RoundedRectangle {
        .rect(cornerRadius: compact ? ComposerLayout.row / 2 + Space.item : Radius.panel)
    }

    var body: some View {
        ComposerLayout(compact: compact, singleRow: singleRow) {
            if let native {
                ShortcutField(
                    text: $text,
                    focused: native.focus,
                    placeholder: placeholder,
                    lines: compact ? 1 : shownLines.upperBound,
                    rewrite: native.rewrite
                )
                .overlay(alignment: .topLeading) {
                    if text.isEmpty {
                        Text(placeholder)
                            .font(.body)
                            .foregroundStyle(Color(uiColor: .placeholderText))
                            .lineLimit(1)
                            .allowsHitTesting(false)
                            .accessibilityHidden(true)
                    }
                }
            } else if let focused {
                TextField(placeholder, text: $text, axis: .vertical)
                    .lineLimit(compact ? 1 ... 1 : shownLines)
                    .focused(focused)
                    .accessibilityIdentifier("composer")
            }
            HStack(spacing: 0) { leading }
            HStack(spacing: 0) {
                speaking
                action
            }
        }
        // a tap anywhere on the card is a tap on the field.
        .contentShape(.rect)
        .onTapGesture {
            if let native {
                native.focus.wrappedValue = true
            } else {
                focused?.wrappedValue = true
            }
        }
        .glassEffect(.regular, in: shape)
        .overlay {
            Group {
                if let glow {
                    let edge = LinearGradient(
                        colors: [glow.opacity(0.85), glow.opacity(0.40), glow.opacity(0.68)],
                        startPoint: .topLeading, endPoint: .bottomTrailing
                    )
                    ZStack {
                        shape.strokeBorder(glow.opacity(0.28), lineWidth: 2).blur(radius: 5)
                        shape.strokeBorder(edge, lineWidth: 0.75)
                    }
                    .transition(.opacity)
                }
            }
            .allowsHitTesting(false)
            .accessibilityHidden(true)
            .animation(Motion.mode(reduceMotion), value: glow)
        }
        .animation(Motion.toggle(reduceMotion), value: text.isEmpty)
        // one spring for the whole card: the field rises, the controls
        // part, and the corners follow, as one movement.
        .animation(Motion.toggle(reduceMotion), value: compact)
    }

    /// At accessibility sizes two lines, and fewer on a phone held
    /// sideways, where a keyboard leaves little height; the rest scroll
    /// inside the field. Eight lines of large type, over a keyboard, push
    /// the card's own Send off the screen (#1542).
    private var shownLines: ClosedRange<Int> {
        let most = switch (typeSize.isAccessibilitySize, heightClass == .compact) {
        case (true, true): 1
        case (true, false): 2
        case (false, true): 2
        case (false, false): lines.upperBound
        }
        return lines.lowerBound ... min(lines.upperBound, max(lines.lowerBound, most))
    }
}

private struct ShortcutField: UIViewRepresentable {
    @Binding var text: String
    @Binding var focused: Bool
    let placeholder: String
    let lines: Int
    let rewrite: (String, Int) -> (String, Int)?

    func makeCoordinator() -> Coordinator {
        Coordinator(self)
    }

    func makeUIView(context: Context) -> UITextView {
        let view = ShortcutTextView()
        let coordinator = context.coordinator
        view.delegate = coordinator
        view.pasteShortcut = { [weak coordinator] view, text in
            coordinator?.replaceShortcut(in: view, range: view.selectedRange, with: text) == true
        }
        view.backgroundColor = .clear
        view.textContainerInset = .zero
        view.textContainer.lineFragmentPadding = 0
        view.adjustsFontForContentSizeCategory = true
        view.accessibilityIdentifier = "composer"
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        let coordinator = context.coordinator
        coordinator.field = self
        let font = UIFont.preferredFont(forTextStyle: .body)
        if view.font != font {
            view.font = font
        }
        if view.accessibilityLabel != placeholder {
            view.accessibilityLabel = placeholder
        }
        if view.markedTextRange == nil, view.text != text {
            view.text = text
        }
        if focused != view.isFirstResponder {
            // changing UIKit's responder calls its delegate synchronously.
            // let the SwiftUI update finish before that callback mutates state.
            Task { @MainActor [weak view, weak coordinator] in
                guard let view, view.window != nil, let coordinator else { return }
                let wanted = coordinator.field.focused
                guard wanted != view.isFirstResponder else { return }
                if wanted {
                    view.becomeFirstResponder()
                } else {
                    view.resignFirstResponder()
                }
            }
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UITextView, context _: Context) -> CGSize? {
        guard let width = proposal.width else { return nil }
        let line = UIFont.preferredFont(forTextStyle: .body).lineHeight.rounded(.up)
        let measured = uiView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        return CGSize(width: width, height: min(line * CGFloat(lines), max(line, measured)))
    }

    final class ShortcutTextView: UITextView {
        var pasteShortcut: ((UITextView, String) -> Bool)?

        override func paste(_ sender: Any?) {
            // apply a mode shortcut in one edit, including the caret.
            if let text = UIPasteboard.general.string, text.hasPrefix("/"), pasteShortcut?(self, text) == true {
                return
            }
            super.paste(sender)
        }
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var field: ShortcutField
        init(_ field: ShortcutField) {
            self.field = field
        }

        func textViewDidBeginEditing(_: UITextView) {
            if !field.focused {
                field.focused = true
            }
        }

        func textViewDidEndEditing(_: UITextView) {
            if field.focused {
                field.focused = false
            }
        }

        func textViewDidChange(_ textView: UITextView) {
            if field.text != textView.text {
                field.text = textView.text
            }
        }

        func textView(
            _ view: UITextView,
            shouldChangeTextIn range: NSRange,
            replacementText replacement: String
        ) -> Bool {
            !replaceShortcut(in: view, range: range, with: replacement)
        }

        func replaceShortcut(in view: UITextView, range: NSRange, with replacement: String) -> Bool {
            guard view.markedTextRange == nil, let edit = Range(range, in: view.text) else { return false }
            let raw = view.text.replacingCharacters(in: edit, with: replacement)
            guard let (text, caret) = field.rewrite(raw, range.location + replacement.utf16.count) else { return false }
            view.text = text
            view.selectedRange = NSRange(location: caret, length: 0)
            field.text = text
            return true
        }
    }
}

/// Places a composer's field and its two groups of controls. Open: the
/// field across the top, the controls in a row under it, one group at
/// each end. Compact: one row, the field between the groups. The same
/// three views either way, so a change of one into the other moves them
/// rather than replacing them, and the field keeps its focus.
struct ComposerLayout: Layout {
    var compact: Bool
    var singleRow: Bool
    /// The height of a row of controls: what a finger needs.
    static let row: CGFloat = 44

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache _: inout ()) -> CGSize {
        let width = proposal.width ?? 320
        guard subviews.count == 3 else { return CGSize(width: width, height: Self.row) }
        if compact {
            return CGSize(width: width, height: Self.row + Space.item * 2)
        }
        if singleRow {
            let leading = subviews[1].sizeThatFits(.unspecified)
            let trailing = subviews[2].sizeThatFits(.unspecified)
            let available = width - Space.item * 2 - Space.tight * 2 - leading.width - trailing.width
            let field = subviews[0].sizeThatFits(ProposedViewSize(width: max(0, available), height: nil))
            let height = max(Self.row, field.height, leading.height, trailing.height)
            return CGSize(width: width, height: height + Space.item * 2)
        }
        let field = subviews[0].sizeThatFits(ProposedViewSize(width: width - Space.card * 2, height: nil))
        return CGSize(width: width, height: Space.block + field.height + Space.tight + Self.row + Space.item)
    }

    func placeSubviews(in bounds: CGRect, proposal _: ProposedViewSize, subviews: Subviews, cache _: inout ()) {
        guard subviews.count == 3 else { return }
        let leading = subviews[1].sizeThatFits(.unspecified)
        let trailing = subviews[2].sizeThatFits(.unspecified)
        let inline = compact || singleRow
        let rowY = inline ? bounds.midY : bounds.maxY - Space.item - Self.row / 2
        subviews[1].place(
            at: CGPoint(x: bounds.minX + Space.item, y: rowY), anchor: .leading, proposal: ProposedViewSize(leading)
        )
        subviews[2].place(
            at: CGPoint(x: bounds.maxX - Space.item, y: rowY), anchor: .trailing, proposal: ProposedViewSize(trailing)
        )
        if inline {
            let x = bounds.minX + Space.item + leading.width + Space.tight
            let width = max(0, bounds.maxX - Space.item - trailing.width - Space.tight - x)
            subviews[0].place(
                at: CGPoint(x: x, y: rowY), anchor: .leading, proposal: ProposedViewSize(width: width, height: nil)
            )
        } else {
            let width = bounds.width - Space.card * 2
            subviews[0].place(
                at: CGPoint(x: bounds.minX + Space.card, y: bounds.minY + Space.block), anchor: .topLeading,
                proposal: ProposedViewSize(width: width, height: nil)
            )
        }
    }
}

/// The way into a conversation by voice, where a card has it beside the
/// microphone: the waveform is live voice's sign across the app. Neutral
/// like the microphone, since the accent is the filled button's.
struct LiveVoiceButton: View {
    /// False dims it: another microphone listens, or a start is under way.
    let enabled: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: "waveform")
                .font(.system(size: 17, weight: .medium))
                .foregroundStyle(Theme.inkDim)
                .frame(width: 44, height: 44)
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .accessibilityLabel("Live Voice")
        .accessibilityHint("Starts a session to talk to")
        .accessibilityIdentifier("live-voice")
    }
}

/// The card's one filled button: send, start, stop. A circle inside the
/// 44 points a finger needs, since it sits in a row with other controls.
struct ComposerAction: View {
    enum Look {
        /// Nothing to send yet: present, and plainly not ready.
        case idle
        case ready
        case stop
        case busy
    }

    let title: String
    let symbol: String
    let look: Look
    var accent: Color?
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            ZStack {
                if look != .idle || accent == nil {
                    Circle().fill(fill).frame(width: 34, height: 34)
                }
                if look == .busy {
                    ProgressView().tint(Theme.onAccent)
                } else {
                    Image(systemName: symbol)
                        .font(.system(size: 15, weight: .bold))
                        .foregroundStyle(look == .idle ? accent?.opacity(0.48) ?? Theme.faint : Theme.onAccent)
                }
            }
            .frame(width: 44, height: 44)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .disabled(look == .idle || look == .busy)
        .accessibilityLabel(title)
    }

    private var fill: Color {
        switch look {
        case .idle: Theme.fill
        case .ready, .busy: accent ?? .accentColor
        case .stop: Theme.failed
        }
    }
}
