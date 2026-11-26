import SwiftUI

/// The desktop viewer's palette (crates/ev-desk/src/theme.rs), as color
/// assets with its light and dark values, so both apps read as one.
enum Theme {
    /// The page: warm paper, or ink at night.
    static let background = Color("Background")
    /// Cards and rows that sit above the page.
    static let raised = Color("Raised")
    /// Body text.
    static let ink = Color("Ink")
    /// Quiet text: asides, captions, what stands beside the main thing.
    /// The palette's own, not the system's secondary, which on this paper
    /// falls just short of the contrast small text needs.
    static let inkDim = Color("InkDim")
    /// The faintest text and marks: a timer, a placeholder glyph. For
    /// decoration only: it falls short of 4.5:1, so text a person reads to
    /// act on, such as a line number or a session's time and place, is
    /// `inkDim` (see `ContrastTests`).
    static let faint = Color("Faint")
    static let border = Color("Border")
    /// A faint wash for user messages and code, as the desktop uses.
    static let fill = Color("Fill")
    static let fillStrong = Color("FillStrong")
    static let running = Color("Running")
    /// An approval or question that waits for a person.
    static let waiting = Color("Waiting")
    static let failed = Color("Failed")
    static let onAccent = Color("OnAccent")
    static let planMode = Color("PlanMode")
    static let goalMode = Color("GoalMode")
}
