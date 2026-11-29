import EvKit
import Observation
import SwiftUI

/// What the landmarks sheet shows (#1423): the rows on screen are handed,
/// as they are, to a worker that reads them once, when the person asks.
/// Only the open request that asked adopts the result: one closed, or
/// replaced by another session's, adopts nothing.
@MainActor @Observable
final class LandmarkSheet {
    private(set) var shown = false
    /// Nil while they are read.
    private(set) var marks: [Landmark]?
    @ObservationIgnored private var request = 0
    @ObservationIgnored private var job: Task<Void, Never>?
    @ObservationIgnored private let prepare: @Sendable ([FeedLine]) async -> [Landmark]

    init(prepare: @escaping @Sendable ([FeedLine]) async -> [Landmark] = LandmarkSheet.prepared) {
        self.prepare = prepare
    }

    func open(_ lines: [FeedLine]) {
        request += 1
        let mine = request
        job?.cancel()
        (shown, marks) = (true, nil)
        job = Task { [prepare] in
            let found = await prepare(lines)
            guard mine == request, !Task.isCancelled else { return }
            marks = found
        }
    }

    func close() {
        request += 1
        job?.cancel()
        (shown, marks) = (false, nil)
    }

    /// One pass over the rows, off the main actor, skipping all but items.
    nonisolated static func prepared(_ lines: [FeedLine]) async -> [Landmark] {
        await Task.detached(priority: .userInitiated) {
            Landmark.of(lines.lazy.compactMap { line in
                if case let .item(item) = line.content {
                    item
                } else {
                    nil
                }
            })
        }.value
    }
}

/// Jumps to a landmark of a long session (#1423): a message sent, a plan
/// accepted, a part of the goal finished. The bar reads nothing of the
/// feed as it grows; the list is read when the button is tapped.
struct LandmarksMenu: View {
    let model: SessionModel
    let show: (String) -> Void
    @State private var sheet = LandmarkSheet()

    var body: some View {
        Button {
            sheet.open(model.lines)
        } label: {
            Image(systemName: "list.bullet.indent")
        }
        .accessibilityLabel("Landmarks")
        .accessibilityHint("Lists the messages, plans and finished goal parts to jump to")
        .accessibilityIdentifier("landmarks")
        .sheet(isPresented: Binding { sheet.shown } set: {
            if !$0 {
                sheet.close()
            }
        }) {
            NavigationStack {
                List {
                    if let marks = sheet.marks {
                        if marks.isEmpty {
                            Text("No landmarks yet").foregroundStyle(Theme.inkDim)
                        }
                        ForEach(marks.reversed()) { mark in
                            Button {
                                sheet.close()
                                show(mark.id)
                            } label: {
                                Label(mark.title, systemImage: Self.symbol(mark.kind)).lineLimit(2)
                            }
                            .accessibilityIdentifier("landmark-\(mark.id)")
                        }
                    } else {
                        ProgressView()
                    }
                }
                .navigationTitle("Landmarks")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Close") { sheet.close() }
                    }
                }
            }
            .presentationDetents([.medium, .large])
        }
        .onDisappear { sheet.close() }
    }

    private static func symbol(_ kind: Landmark.Kind) -> String {
        switch kind {
        case .message: "text.bubble"
        case .plan: "list.bullet.clipboard"
        case .milestone: "flag.checkered"
        }
    }
}
