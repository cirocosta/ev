/// Which time a page is on screen. What a tap started belongs to the
/// showing it was made in: a page that left and came back is in view
/// again, but a result that arrives then answers a tap from before.
struct Showing {
    private(set) var visible = false
    /// Names the showing on screen now, for work that starts in it.
    private(set) var current = 0

    mutating func appear() {
        current += 1
        visible = true
    }

    mutating func disappear() {
        visible = false
    }

    /// Whether the showing `id` is still the one on screen.
    func isOn(_ id: Int) -> Bool {
        visible && id == current
    }
}
