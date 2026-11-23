@testable import ev
import Testing

/// A create held while the page that asked for it leaves and comes back:
/// on its release, the page is in view again, but not the showing that
/// asked, so the session it made is offered and does not open a room.
/// Held on a page that never left, it opens as it did.
@Test func aResultBelongsToTheShowingThatAskedForIt() {
    var page = Showing()
    page.appear()
    let asked = page.current
    // the create is held here.
    page.disappear()
    page.appear()
    #expect(page.visible)
    #expect(!page.isOn(asked))

    // the control: held on a showing that stayed.
    let again = page.current
    #expect(page.isOn(again))
    // and one that left, and has not come back, is not on either.
    page.disappear()
    #expect(!page.isOn(again))
}
