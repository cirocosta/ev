import EvKit
import SwiftUI

/// A refresh failed for a reason that may pass: what was read before stays
/// below, and this row says when that was and offers to try again.
struct GitHubStaleStatus: View {
    let checked: Date
    let reason: ErrorText
    let retry: () async -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        // at the largest sizes the button goes under the words, which
        // would otherwise wrap a word to a line.
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Space.close))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: Space.close))
        layout {
            HStack(alignment: .firstTextBaseline, spacing: Space.close) {
                Image(systemName: "exclamationmark.triangle")
                    .foregroundStyle(Theme.waiting)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: Space.tight) {
                    // a fixed time, not a ticking one: VoiceOver reads it once.
                    Text("Couldn't refresh · Last checked \(checked.formatted(date: .omitted, time: .shortened))")
                        .font(.footnote.weight(.semibold))
                        .foregroundStyle(Theme.ink)
                    Text(reason.summary)
                        .font(.footnote)
                        .foregroundStyle(Theme.inkDim)
                }
            }
            .accessibilityElement(children: .combine)
            .errorDetail(reason)
            if !typeSize.isAccessibilitySize {
                Spacer(minLength: Space.close)
            }
            Button("Retry") { Task { await retry() } }
                .font(.footnote.weight(.semibold))
                .buttonStyle(.borderless)
                .accessibilityIdentifier("refresh-retry")
        }
        .listRowBackground(Color.clear)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("refresh-stale")
    }
}

/// The item or its checks are no longer there for the server's account:
/// nothing read before is shown, and nothing it allowed is offered.
struct GitHubGone: View {
    let reason: ErrorText
    /// The page on GitHub itself, still a way to read it.
    var web: URL?
    let retry: () async -> Void

    var body: some View {
        ContentUnavailableView {
            Label("Not Available", systemImage: "lock")
        } description: {
            Text(reason.summary).errorDetail(reason)
        } actions: {
            Button("Try Again") { Task { await retry() } }
            if let web {
                Link("Open on GitHub", destination: web)
            }
        }
        .listRowBackground(Color.clear)
        .accessibilityIdentifier("refresh-gone")
    }
}

extension GitHub.ReadFreshness {
    /// Says a change of state once, as it happens, without moving focus:
    /// a refresh that fails again says nothing new.
    static func announce(from old: Self, to new: Self) {
        let message: String? = switch (old, new) {
        case (.stale, .stale), (.gone, .gone): nil
        case (_, .stale): "Couldn't refresh. Showing the last result."
        case (_, .gone): "No longer available."
        default: nil
        }
        if let message {
            AccessibilityNotification.Announcement(message).post()
        }
    }

    var isStale: Bool {
        if case .stale = self {
            return true
        }
        return false
    }
}
