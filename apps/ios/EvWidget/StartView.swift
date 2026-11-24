import SwiftUI
import WidgetKit

/// The app's warm paper and ink, written out: a widget has its own
/// bundle, and these few values are not worth a shared catalog.
enum Paper {
    static let background = Color(light: (0.969, 0.961, 0.945), dark: (0.11, 0.106, 0.102))
    static let raised = Color(light: (1, 0.996, 0.988), dark: (0.165, 0.157, 0.149))
    static let ink = Color(light: (0.11, 0.106, 0.098), dark: (0.96, 0.95, 0.93))
    static let inkDim = Color(light: (0.42, 0.40, 0.37), dark: (0.66, 0.64, 0.60))
    static let accent = Color(light: (0.60, 0.37, 0.09), dark: (0.90, 0.68, 0.32))
}

extension Color {
    init(light: (Double, Double, Double), dark: (Double, Double, Double)) {
        self.init(uiColor: UIColor { traits in
            let c = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: c.0, green: c.1, blue: c.2, alpha: 1)
        })
    }
}

struct StartView: View {
    /// The small widget: one target.
    let small: Bool

    var body: some View {
        if small {
            // a small widget is one target: the whole of it starts a session.
            VStack(alignment: .leading, spacing: 6) {
                Text("ev").font(.title.bold()).foregroundStyle(Paper.ink)
                Spacer(minLength: 0)
                Text("What would you like to do?")
                    .font(.subheadline)
                    .foregroundStyle(Paper.inkDim)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
            .widgetURL(URL(string: "ev://new"))
        } else {
            VStack(spacing: 10) {
                Link(destination: URL(string: "ev://new")!) {
                    HStack(spacing: 10) {
                        Text("ev").font(.headline.bold()).foregroundStyle(Paper.accent)
                        Text("What would you like to do?")
                            .font(.subheadline)
                            .foregroundStyle(Paper.inkDim)
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 16)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Paper.raised, in: .capsule)
                }
                // four equal parts: the two ways to speak side by side,
                // then the two that open a page.
                HStack(spacing: 10) {
                    shortcut("mic", "Dictate a task", to: "ev://new?speak=1")
                    shortcut("waveform", "Live Voice", to: "ev://new?live=1")
                    shortcut("square.and.pencil", "New session", to: "ev://new")
                    shortcut("tray.full", "Sessions", to: "ev://sessions")
                }
            }
        }
    }

    private func shortcut(_ symbol: String, _ title: String, to link: String) -> some View {
        Link(destination: URL(string: link)!) {
            Image(systemName: symbol)
                .font(.system(size: 17, weight: .medium))
                .foregroundStyle(Paper.ink)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Paper.raised, in: .capsule)
        }
        .accessibilityLabel(title)
    }
}
