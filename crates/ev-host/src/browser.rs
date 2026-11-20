//! Platform-neutral commands for a native, ephemeral browser pane.

/// Viewer-local address of the bundled, network-free review notebook.
pub const BROWSER_REVIEW_URL: &str = "ev-browser://review";

/// Whether the platform has a supported system `WebKit` implementation.
pub fn native_browser_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::mac::native_browser_available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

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
    /// Revoke the local lease before restoring human input.
    TakeControl,
    /// Enable typed actions after the viewer grants a specific session access.
    ReturnToAgent,
    /// Observe rendered fixture text and issue current element references.
    Snapshot { request: u64 },
    /// Fill an observed text field.
    Fill {
        request: u64,
        target: BrowserElementRef,
        text: String,
    },
    /// Activate an observed button semantically.
    Click {
        request: u64,
        target: BrowserElementRef,
    },
    /// Capture the visible viewport in the current lease.
    Screenshot { request: u64, document: u64 },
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
    Loading,
    Denied,
    Busy,
    Stale,
    InvalidInput,
    ExecutionFailed,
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
    Reply {
        request: u64,
        result: Result<BrowserReply, BrowserError>,
    },
}

/// An element from an observation of one browser document and lease.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrowserElementRef {
    pub document: u64,
    pub element: u32,
}

/// What action a browser observation supports for an element.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserControlKind {
    Fill,
    Click,
}

/// An observed labeled control. Field values are excluded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserControl {
    pub target: BrowserElementRef,
    pub kind: BrowserControlKind,
    pub name: &'static str,
}

/// Bounded, user-visible fixture content.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserSnapshot {
    pub document: u64,
    pub url: &'static str,
    pub title: String,
    pub text: String,
    pub controls: [BrowserControl; 2],
}

/// Result of a typed operation in the lease that dispatched it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrowserReply {
    Snapshot(BrowserSnapshot),
    Changed,
    Screenshot {
        png: std::sync::Arc<[u8]>,
        width: u32,
        height: u32,
    },
}
