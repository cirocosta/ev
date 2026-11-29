import EvKit
import SwiftUI

/// Jumps to a landmark of a long session (#1423): a message sent, a plan
/// accepted, a part of the goal finished. Read only, from the rows on
/// screen, and only when the person asks: the bar reads nothing of the
/// feed as it grows.
struct LandmarksMenu: View {
    let model: SessionModel
    let show: (String) -> Void
    @State private var marks: [Landmark]?

    var body: some View {
        Button {
            marks = Landmark.of(model.lines.compactMap { line in
                if case let .item(item) = line.content {
                    item
                } else {
                    nil
                }
            })
        } label: {
            Image(systemName: "list.bullet.indent")
        }
        .accessibilityLabel("Landmarks")
        .accessibilityHint("Lists the messages, plans and finished goal parts to jump to")
        .accessibilityIdentifier("landmarks")
        .sheet(isPresented: Binding { marks != nil } set: {
            if !$0 {
                marks = nil
            }
        }) {
            NavigationStack {
                List {
                    if marks?.isEmpty == true {
                        Text("No landmarks yet").foregroundStyle(Theme.inkDim)
                    }
                    ForEach((marks ?? []).reversed()) { mark in
                        Button {
                            marks = nil
                            show(mark.id)
                        } label: {
                            Label(mark.title, systemImage: Self.symbol(mark.kind)).lineLimit(2)
                        }
                        .accessibilityIdentifier("landmark-\(mark.id)")
                    }
                }
                .navigationTitle("Landmarks")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Close") { marks = nil }
                    }
                }
            }
            .presentationDetents([.medium, .large])
        }
    }

    private static func symbol(_ kind: Landmark.Kind) -> String {
        switch kind {
        case .message: "text.bubble"
        case .plan: "list.bullet.clipboard"
        case .milestone: "flag.checkered"
        }
    }
}
