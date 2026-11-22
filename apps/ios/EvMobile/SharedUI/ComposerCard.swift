import SwiftUI

/// The composer, as one card on both the home page and a session. The
/// words are on top, where they have the card's whole width; under them is
/// a row of what else can be done: attach on the left, speak and send on
/// the right. While the person types, the ways to speak step aside, so the
/// card is about the words and the one button that sends them.
struct ComposerCard<Leading: View, Speaking: View, Action: View>: View {
    let placeholder: String
    @Binding var text: String
    let focused: FocusState<Bool>.Binding
    var lines: ClosedRange<Int> = 1 ... 8
    @ViewBuilder let leading: Leading
    /// Dictation and live voice: shown while nothing is typed.
    @ViewBuilder let speaking: Speaking
    @ViewBuilder let action: Action
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private let dictation = Dictation.shared

    /// Typed, not spoken: while a capture writes the words, the
    /// microphone that hears them stays.
    private var typing: Bool {
        !text.isEmpty && dictation.owner == nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            TextField(placeholder, text: $text, axis: .vertical)
                .lineLimit(lines)
                .focused(focused)
                .accessibilityIdentifier("composer")
                .padding(.horizontal, Space.card)
                .padding(.top, Space.block)
                .padding(.bottom, Space.tight)
            HStack(spacing: 0) {
                leading
                Spacer(minLength: 0)
                if !typing {
                    speaking
                        .transition(.opacity.combined(with: .scale(scale: 0.8)))
                }
                action
            }
            .padding(.horizontal, Space.item)
            .padding(.bottom, Space.item)
        }
        // a tap anywhere on the card is a tap on the field.
        .contentShape(.rect)
        .onTapGesture { focused.wrappedValue = true }
        .glassEffect(.regular, in: .rect(cornerRadius: Radius.panel))
        .animation(Motion.toggle(reduceMotion), value: typing)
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
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            ZStack {
                Circle().fill(fill).frame(width: 34, height: 34)
                if look == .busy {
                    ProgressView().tint(Theme.onAccent)
                } else {
                    Image(systemName: symbol)
                        .font(.system(size: 15, weight: .bold))
                        .foregroundStyle(look == .idle ? Theme.faint : Theme.onAccent)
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
        case .ready, .busy: .accentColor
        case .stop: Theme.failed
        }
    }
}
