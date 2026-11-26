import EvKit
import SwiftUI

/// Answers a link's request for a live voice room on the page that starts
/// a session, once: whatever becomes of it, it is over. `request` is nil
/// when there is none, or the page is not the one in view to answer it
/// (see `LiveRoom.request`).
struct LiveEntry: ViewModifier {
    let request: LiveRoom.Request?
    /// The machine the session would run on, by name; nil with none.
    let machine: String?
    var pendingSession = false
    @Binding var opening: Launch.Opening
    @Binding var error: String?
    let start: () async -> Void

    func body(content: Content) -> some View {
        content
            .task(id: request) { await answer() }
            .onDisappear {
                // a request this page had in front of it and leaves is
                // over: coming back later starts no room.
                if request != nil {
                    opening = .typing
                }
            }
    }

    private func answer() async {
        switch request {
        case nil:
            return
        case .starts:
            opening = .typing
            guard !pendingSession else {
                error = "Open the session that already started before starting Live Voice."
                return
            }
            // a task of its own: this one ends with the request, and
            // would take the start with it.
            Task { await start() }
        case .refused:
            opening = .typing
            error = machine.map { "Live Voice is not available on \($0)." } ?? Self.unreached
        case .waits:
            // a cold start has not heard from its machines yet. it waits
            // for their first answer, but not long: a room that started
            // well after the tap would open a microphone on nobody.
            try? await Task.sleep(for: .seconds(8))
            guard !Task.isCancelled else { return }
            opening = .typing
            error = Self.unreached
        }
    }

    private static let unreached = "Live Voice could not reach a machine."
}

extension Binding where Value == Launch.Opening {
    /// A link's request to dictate, which the microphone takes once.
    var dictates: Binding<Bool> {
        Binding<Bool> {
            wrappedValue == .dictation
        } set: { on in
            if !on {
                wrappedValue = .typing
            }
        }
    }
}
