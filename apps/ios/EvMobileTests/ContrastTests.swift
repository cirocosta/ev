import Testing
import UIKit

/// An opaque sRGB color, each channel 0...1.
private struct RGB {
    var r, g, b: Double
}

/// The palette's colors as the app resolves them, in one appearance.
@MainActor
private func rgb(_ name: String, dark: Bool, high: Bool, over surface: RGB? = nil) throws -> RGB {
    let traits = UITraitCollection { t in
        t.userInterfaceStyle = dark ? .dark : .light
        t.accessibilityContrast = high ? .high : .normal
    }
    let color = try #require(UIColor(named: name, in: .main, compatibleWith: traits))
    var (r, g, b, a) = (CGFloat(0), CGFloat(0), CGFloat(0), CGFloat(0))
    try #require(color.resolvedColor(with: traits).getRed(&r, green: &g, blue: &b, alpha: &a))
    let resolved = RGB(r: r, g: g, b: b)
    return surface.map { over(resolved, a, $0) } ?? resolved
}

/// WCAG relative luminance: each sRGB channel, 0...1, linearized first.
private func luminance(_ c: RGB) -> Double {
    func linear(_ v: Double) -> Double {
        v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
    }
    return 0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

private func ratio(_ a: RGB, _ b: RGB) -> Double {
    let (x, y) = (luminance(a), luminance(b))
    return (max(x, y) + 0.05) / (min(x, y) + 0.05)
}

/// `top` at `opacity` over `under`, as a tinted row is drawn.
private func over(_ top: RGB, _ opacity: Double, _ under: RGB) -> RGB {
    func mix(_ t: Double, _ u: Double) -> Double {
        t * opacity + u * (1 - opacity)
    }
    return RGB(r: mix(top.r, under.r), g: mix(top.g, under.g), b: mix(top.b, under.b))
}

/// The surfaces small metadata is read on (#1552): the page, a session
/// row, and the added and removed rows of a diff, tinted at 12%.
@MainActor
private func surfaces(dark: Bool, high: Bool) throws -> [String: RGB] {
    let page = try rgb("Background", dark: dark, high: high)
    return try [
        "Background": page,
        "Raised": rgb("Raised", dark: dark, high: high),
        "added row": over(rgb("Running", dark: dark, high: high), 0.12, page),
        "removed row": over(rgb("Failed", dark: dark, high: high), 0.12, page),
    ]
}

/// The text a person reads to act on, a diff's line numbers and a
/// session's time and place, is `inkDim`: at least 4.5:1, before
/// rounding, on each surface it sits on, in light and dark, with Increase
/// Contrast off and on. `faint` is for decoration, and this says why: it
/// does not reach that on any of them.
@MainActor
@Test(arguments: [(false, false), (true, false), (false, true), (true, true)])
func metadataInkIsReadableOnItsSurfaces(dark: Bool, high: Bool) throws {
    let ink = try rgb("InkDim", dark: dark, high: high)
    let faint = try rgb("Faint", dark: dark, high: high)
    for (name, surface) in try surfaces(dark: dark, high: high) {
        let readable = ratio(ink, surface)
        #expect(readable >= 4.5, "InkDim on \(name), dark \(dark), high \(high): \(readable)")
        #expect(ratio(faint, surface) < 4.5, "Faint on \(name) reads well enough to be text")
    }
}

@MainActor
@Test(arguments: [(false, false), (true, false), (false, true), (true, true)])
func toolAndGitHubLabelsKeepContrastOverTint(dark: Bool, high: Bool) throws {
    let page = try rgb("Background", dark: dark, high: high)
    let raised = try rgb("Raised", dark: dark, high: high)
    let ink = try rgb("Ink", dark: dark, high: high)
    let dim = try rgb("InkDim", dark: dark, high: high)
    for backdrop in [page, raised] {
        for name in ["Running", "Failed", "PlanMode", "InkDim"] {
            let tint = try rgb(name, dark: dark, high: high)
            let contrast = ratio(ink, over(tint, 0.14, backdrop))
            #expect(contrast >= 4.5, "GitHub \(name) chip: \(contrast)")
        }
        let fill = try rgb("Fill", dark: dark, high: high, over: backdrop)
        #expect(ratio(dim, fill) >= 4.5, "tool detail metadata")
    }
    let picker = try rgb("FillStrong", dark: dark, high: high, over: page)
    #expect(ratio(dim, picker) >= 3, "New Session picker chevron")
}

@MainActor
@Test(arguments: [(false, false), (true, false), (false, true), (true, true)])
func modeAndAttentionTextHaveReadablePalettePairs(dark: Bool, high: Bool) throws {
    let page = try rgb("Background", dark: dark, high: high)
    let onAccent = try rgb("OnAccent", dark: dark, high: high)
    for name in ["PlanMode", "GoalMode", "AccentColor", "Failed"] {
        let tint = try rgb(name, dark: dark, high: high)
        #expect(ratio(tint, page) >= 4.5, "\(name) label on paper")
        #expect(ratio(onAccent, tint) >= 4.5, "label on solid \(name)")
    }
    let waiting = try rgb("Waiting", dark: dark, high: high)
    #expect(ratio(waiting, page) >= 4.5, "Waiting text on paper")
}
