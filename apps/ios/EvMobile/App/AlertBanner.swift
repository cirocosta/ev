import EvKit
import SwiftUI

/// A question or approval of another session, over the top of
/// whatever is on screen, as the system shows a notification: glass, a
/// tap opens it, a flick up puts it away, and it leaves by itself.
struct AlertBanner: View {
    let alert: Alerts.Alert
    /// The machine's name, when there is more than one to tell apart.
    let machine: String?
    let open: () -> Void
    let dismiss: () -> Void
    @State private var drag: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver

    /// How long it stays untouched: about as long as the system's own.
    private static let stay = Duration.seconds(6)

    var body: some View {
        Button(action: open) {
            HStack(spacing: Space.block) {
                Image(systemName: symbol)
                    .font(.title3)
                    .foregroundStyle(Theme.waiting)
                    .symbolEffect(.bounce, value: reduceMotion ? "" : alert.id)
                    .frame(width: 32)
                VStack(alignment: .leading, spacing: Space.hair) {
                    HStack(alignment: .firstTextBaseline) {
                        Text(alert.notice.title.isEmpty ? fallbackTitle : alert.notice.title)
                            .font(.subheadline.weight(.semibold))
                        Spacer(minLength: Space.close)
                        if let machine {
                            Text(machine)
                                .font(.meta)
                                .foregroundStyle(Theme.inkDim)
                        }
                    }
                    if !alert.notice.detail.isEmpty {
                        Text(alert.notice.detail)
                            .font(.subheadline)
                            .foregroundStyle(Theme.inkDim)
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .foregroundStyle(Theme.ink)
            .dynamicTypeSize(...DynamicTypeSize.accessibility2)
            .padding(.horizontal, Space.card)
            .padding(.vertical, Space.block)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        // the page's own paper under the glass: clear glass let the list's
        // text read through the banner's words. the system's banners are
        // as solid.
        .background(Theme.raised.opacity(0.82), in: .rect(cornerRadius: Radius.panel))
        .glassEffect(.regular.interactive(), in: .rect(cornerRadius: Radius.panel))
        .padding(.horizontal, Space.close)
        .offset(y: min(drag, 0) + max(drag, 0) / 6)
        .simultaneousGesture(
            DragGesture(minimumDistance: 8)
                .onChanged { drag = $0.translation.height }
                .onEnded { value in
                    if value.predictedEndTranslation.height < -40 {
                        dismiss()
                    } else {
                        withAnimation(Motion.toggle(reduceMotion)) { drag = 0 }
                    }
                }
        )
        .accessibilityElement(children: .combine)
        .accessibilityHint("Opens the session")
        .accessibilityAction(named: "Dismiss", dismiss)
        .task(id: alert.id) {
            drag = 0
            // read aloud for those who cannot glance up; kept until it is
            // acted on, as a timer would take it from under a finger.
            if voiceOver {
                AccessibilityNotification.Announcement(announcement).post()
                return
            }
            try? await Task.sleep(for: Self.stay)
            if !Task.isCancelled, drag == 0 {
                dismiss()
            }
        }
    }

    private var symbol: String {
        alert.notice.kind == "approval" ? "hand.raised.fill" : "questionmark.bubble.fill"
    }

    private var fallbackTitle: String {
        alert.notice.kind == "approval" ? "Approval needed" : "Question"
    }

    private var announcement: String {
        [alert.notice.title.isEmpty ? fallbackTitle : alert.notice.title, alert.notice.detail]
            .filter { !$0.isEmpty }.joined(separator: ": ")
    }
}

extension View {
    /// Shows `alerts`' banner over this view, and opens what it is about
    /// on a tap.
    func alertBanner(_ alerts: Alerts, machines: [Machine], open: @escaping (SessionLink) -> Void) -> some View {
        modifier(AlertOverlay(alerts: alerts, machines: machines, open: open))
    }
}

private struct AlertOverlay: ViewModifier {
    let alerts: Alerts
    let machines: [Machine]
    let open: (SessionLink) -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .overlay(alignment: .top) {
                if let alert = alerts.shown {
                    AlertBanner(
                        alert: alert,
                        machine: machines.count > 1 ? machines.first { $0.id == alert.server }?.name : nil,
                        open: {
                            // only the banner still shown navigates: a late
                            // tap on a replaced one must not pull the person away.
                            if let link = alerts.activate(alert.id) {
                                open(link)
                            }
                        },
                        dismiss: { alerts.dismiss(alert.id) }
                    )
                    .id(alert.id)
                    .transition(reduceMotion ? .opacity : .move(edge: .top).combined(with: .opacity))
                }
            }
            .animation(Motion.toggle(reduceMotion), value: alerts.shown?.id)
            .sensoryFeedback(trigger: alerts.shown?.id) { _, new in new == nil ? nil : .impact(weight: .light) }
    }
}
