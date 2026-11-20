//! Platform-neutral commands for a native, ephemeral browser pane.

/// Viewer-local address of the bundled, network-free review notebook.
pub const BROWSER_REVIEW_URL: &str = "ev-browser://review";

/// Names one browser within a window. A closed identity must not be reused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BrowserId(pub u64);

/// Window-space geometry of one visible part of a browser viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrowserPlacement {
    pub id: BrowserId,
    /// The full page viewport. Clipping does not change this size.
    pub rect: crate::Rect,
    /// App chrome's effective clipping bounds.
    pub clip: crate::Rect,
}

/// Commands directed at one browser, independent of its current placement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrowserCommand {
    /// Open the bundled review notebook. Its address is the only allowed URL.
    Open { url: String },
    /// Close the view and retire its data store.
    Close,
    /// Move native keyboard focus to the visible browser.
    Focus,
}

/// Why a command could not be dispatched.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserError {
    Unsupported,
    InvalidId,
    OriginDenied,
    Limit,
    Missing,
    Hidden,
    OpenFailed,
}

/// A browser event, delivered even when the view is hidden.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserEvent {
    pub id: BrowserId,
    pub kind: BrowserEventKind,
}

/// Changes from the native browser.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrowserEventKind {
    Ready,
    Failed,
    ContentTerminated,
}
