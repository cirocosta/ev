import SwiftUI

/// The desktop viewer's palette (crates/ev-desk/src/theme.rs), as color
/// assets with its light and dark values, so both apps read as one.
enum Theme {
    /// The page: warm paper, or ink at night.
    static let background = Color("Background")
    static let surface = Color("Surface")
    /// Cards and rows that sit above the page.
    static let raised = Color("Raised")
    /// Body text.
    static let ink = Color("Ink")
    /// Quiet text: asides, captions, what stands beside the main thing.
    /// The palette's own, not the system's secondary, which on this paper
    /// falls just short of the contrast small text needs.
    static let inkDim = Color("InkDim")
    /// The faintest text and marks: a timer, a placeholder glyph.
    static let faint = Color("Faint")
    static let border = Color("Border")
    /// A faint wash for user messages and code, as the desktop uses.
    static let fill = Color("Fill")
    static let fillStrong = Color("FillStrong")
    static let running = Color("Running")
    /// An approval or question that waits for a person.
    static let waiting = Color("Waiting")
    static let failed = Color("Failed")
    static let link = Color("Link")
    static let onAccent = Color("OnAccent")

    /// The glyph in a round 44-point button. A fixed size: the circle does
    /// not grow with the text size, so a glyph that did would fill it.
    static let circleGlyph = Font.system(size: 17, weight: .bold)
}
