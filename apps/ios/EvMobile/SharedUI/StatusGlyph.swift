import SwiftUI

/// A session's state by shape as well as color: running pulses, a
/// raised hand waits for approval, a question mark for an answer.
struct StatusGlyph: View {
    let status: String
    @ScaledMetric(relativeTo: .body) private var width = 14.0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            switch status {
            case "running", "provisioning":
                Image(systemName: "circle.fill")
                    .font(.system(size: width * 0.55))
                    .foregroundStyle(Theme.running)
                    .symbolEffect(.pulse, options: .repeating, isActive: !reduceMotion)
            case "approval":
                Image(systemName: "hand.raised.fill").foregroundStyle(Theme.waiting)
            case "question":
                Image(systemName: "questionmark.circle.fill").foregroundStyle(Theme.waiting)
            case "plan":
                Image(systemName: "list.bullet.clipboard.fill").foregroundStyle(Theme.waiting)
            case "failed", "setup-failed":
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.failed)
            case "blocked":
                Image(systemName: "pause.circle.fill").foregroundStyle(Theme.waiting)
            default:
                Color.clear.frame(height: 1)
            }
        }
        .font(.footnote)
        .frame(width: width)
        .accessibilityLabel(label)
    }

    private var label: String {
        Self.label(status)
    }

    static func label(_ status: String) -> String {
        switch status {
        case "running", "provisioning": "Running"
        case "approval": "Waiting for approval"
        case "question": "Has a question"
        case "plan": "Plan ready for review"
        case "failed": "Last turn failed"
        case "setup-failed": "Last setup attempt failed"
        case "blocked": "Blocked"
        default: ""
        }
    }
}
