#if DEBUG
    import SwiftUI

    /// For the audit's own test only, with `EV_AUDIT_BROKEN` set: controls
    /// that are plainly wrong, which the audit has to report. One on the
    /// page, away from the bar; one in the bar, a button of the app's beside
    /// the system's title.
    struct BrokenControls: ViewModifier {
        func body(content: Content) -> some View {
            if ProcessInfo.processInfo.environment["EV_AUDIT_BROKEN"] != nil {
                content
                    .overlay(alignment: .top) {
                        Button {} label: { Image(systemName: "circle").frame(width: 12, height: 12) }
                            .padding(.top, 120)
                    }
                    .toolbar {
                        ToolbarItem(placement: .topBarLeading) {
                            Button {} label: { Color.clear.frame(width: 12, height: 12) }
                                .accessibilityLabel("")
                        }
                    }
            } else {
                content
            }
        }
    }
#endif
