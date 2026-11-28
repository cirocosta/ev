import CoreGraphics
@testable import ev
import Testing

/// A feed 2000 tall in a scroll view 874 tall, with the composer's 90
/// below it and, when up, a keyboard that brings the bottom inset to 412.
private let content: CGFloat = 2000
private let composer: CGFloat = 90
private let keyboard: CGFloat = 412

/// The scroll view's visible rect with the feed `off` short of showing
/// its end above an inset `under` tall: it runs on under the inset.
private func reach(off: CGFloat, under: CGFloat) -> EndReach {
    let maxY = content - off + under
    return EndReach(visible: CGRect(x: 0, y: maxY - 874, width: 402, height: 874), content: content, under: under)
}

@Test
func theEndShownAboveTheComposerIsNear() {
    #expect(reach(off: 0, under: composer).near)
    #expect(reach(off: 0, under: keyboard).near)
}

/// The QA case: 340 off with the keyboard up, whose rect still reached
/// past the end, and 84 off with it down, inside the composer.
@Test
func theEndHiddenBehindTheKeyboardIsNotNear() {
    #expect(!reach(off: 340, under: keyboard).near)
    #expect(!reach(off: 100, under: keyboard).near)
    #expect(!reach(off: 84, under: composer).near)
    #expect(!reach(off: 100, under: composer).near)
}

/// Stopping within the slack still follows along, keyboard up or down.
@Test
func withinTheSlackIsNear() {
    #expect(reach(off: 30, under: keyboard).near)
    #expect(reach(off: EndReach.slack, under: composer).near)
    #expect(reach(off: EndReach.slack, under: keyboard).near)
    #expect(!reach(off: EndReach.slack + 1, under: composer).near)
    #expect(!reach(off: EndReach.slack + 1, under: keyboard).near)
}

/// A rubber band past the end, and a feed shorter than the screen, are
/// both at the end.
@Test
func pastTheEndAndAShortFeedAreNear() {
    #expect(reach(off: -40, under: keyboard).near)
    #expect(EndReach(visible: CGRect(x: 0, y: -100, width: 402, height: 874), content: 300, under: composer).near)
}
